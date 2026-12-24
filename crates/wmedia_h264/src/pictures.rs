//! Decoded pictures that a stream still needs: numbering, reference lists,
//! marking and display order (clauses 8.2.1, 8.2.4, 8.2.5 and C.4) for
//! progressive frames. Software and hardware decoders share it.
use crate::{
    Error, Feature, ListChange, Marking, MarkingOperation, PictureOrder, SliceHeader, SliceKind,
    Sps,
};

/// One entry of a reference list.
#[derive(Clone, Debug)]
pub struct Reference<T> {
    /// The picture that the decoder stored.
    pub picture: T,
    /// Different for all pictures in the buffer.
    pub id: u32,
    /// Picture order count.
    pub order: i32,
    /// Long-term reference, which has no meaningful distance in time.
    pub long_term: bool,
    /// The stream refers to a picture that was never received. `picture` is
    /// a neighbour that can replace it.
    pub missing: bool,
}

/// What [Pictures::start] found out about a new picture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Started {
    /// Picture order count.
    pub order: i32,
    /// Reference pictures before this one were not received.
    pub lost: bool,
}

struct Entry<T> {
    reference: Reference<T>,
    frame_num: i32,
    // None for pictures that are only waiting for their output.
    kept: Option<Kept>,
    waiting: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kept {
    Short,
    Long(u32),
}

#[derive(Default)]
struct Order {
    high: i32,
    low: i32,
    previous_num: i32,
    offset: i32,
}

/// Decoded picture buffer. `T` is the decoder's handle of a picture.
///
/// For each picture call [start](Self::start), then [lists](Self::lists) for
/// every slice, then [finish](Self::finish).
pub struct Pictures<T> {
    entries: Vec<Entry<T>>,
    size: usize,
    reordered: usize,
    limit: usize,
    max_frame_num: i32,
    previous_reference_num: i32,
    order: Order,
    next_id: u32,
}

impl<T> Default for Pictures<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            size: 1,
            reordered: 0,
            limit: 1,
            max_frame_num: 16,
            previous_reference_num: 0,
            order: Order::default(),
            next_id: 0,
        }
    }
}

impl<T: Clone> Pictures<T> {
    /// Begin a picture with the header of any of its slices. After a gap in
    /// frame_num, placeholders take the slots of the missing pictures.
    pub fn start(&mut self, header: &SliceHeader, sps: &Sps) -> Result<Started, Error> {
        if header.field.is_some() || !sps.frame_only {
            return Err(Error::Unsupported(Feature::Interlaced));
        }
        self.max_frame_num = 1 << sps.frame_num_bits;
        self.limit = usize::from(sps.reference_frames).max(1);
        self.size = sps.buffered_frames().max(1);
        self.reordered = sps.reordered_frames();
        let number = i32::from(header.frame_num);
        let mut lost = false;
        if header.idr.is_some() {
            self.previous_reference_num = 0;
            self.order = Order::default();
        } else {
            let next = (self.previous_reference_num + 1) % self.max_frame_num;
            if number != self.previous_reference_num && number != next {
                let gap = (number - next).rem_euclid(self.max_frame_num);
                self.fill(sps, number, gap);
                lost = !sps.frame_num_gaps;
            }
        }
        Ok(Started {
            order: self.picture_order(header, sps),
            lost,
        })
    }

    // Clause 8.2.5.2. Only the last placeholders survive the sliding window.
    fn fill(&mut self, sps: &Sps, number: i32, gap: i32) {
        // Any picture is a better replacement than none.
        let recent = self.recent().cloned();
        for back in (1..=gap.min(self.limit as i32)).rev() {
            let frame_num = (number - back).rem_euclid(self.max_frame_num);
            let header = SliceHeader {
                reference: true,
                frame_num: frame_num as u16,
                ..SliceHeader::default()
            };
            let order = match sps.order {
                PictureOrder::Explicit { .. } => i32::MIN,
                _ => self.picture_order(&header, sps),
            };
            self.previous_reference_num = frame_num;
            let Some(recent) = recent.clone() else {
                continue;
            };
            self.slide(frame_num);
            let id = self.id();
            self.entries.push(Entry {
                reference: Reference {
                    order,
                    id,
                    long_term: false,
                    missing: true,
                    ..recent
                },
                frame_num,
                kept: Some(Kept::Short),
                waiting: false,
            });
        }
    }

    fn recent(&self) -> Option<&Reference<T>> {
        let newest = self.entries.iter().filter(|e| e.kept.is_some());
        newest.max_by_key(|e| e.reference.id).map(|e| &e.reference)
    }

    fn id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1);
        self.next_id
    }

    // Clause 8.2.1. Damaged streams can contain any values.
    fn picture_order(&mut self, header: &SliceHeader, sps: &Sps) -> i32 {
        let state = &mut self.order;
        let number = i32::from(header.frame_num);
        if !matches!(sps.order, PictureOrder::Explicit { .. }) {
            if state.previous_num > number {
                state.offset = state.offset.wrapping_add(self.max_frame_num);
            }
            state.previous_num = number;
        }
        let count = state.offset.wrapping_add(number);
        match &sps.order {
            PictureOrder::Explicit { bits } => {
                let range = 1i32 << bits;
                let low = i32::from(header.order.low_bits);
                let mut high = state.high;
                if low < state.low && state.low - low >= range / 2 {
                    high = high.wrapping_add(range);
                } else if low > state.low && low - state.low > range / 2 {
                    high = high.wrapping_sub(range);
                }
                if header.reference {
                    (state.high, state.low) = (high, low);
                }
                let top = high.wrapping_add(low);
                top.min(top.wrapping_add(header.order.bottom))
            }
            PictureOrder::Pattern {
                non_reference,
                bottom,
                cycle,
                ..
            } => {
                let length = cycle.len() as i32;
                let mut position = if length == 0 { 0 } else { count };
                if !header.reference && position > 0 {
                    position -= 1;
                }
                let mut expected = 0i32;
                if position > 0 {
                    let sum = cycle.iter().fold(0i32, |a, &b| a.wrapping_add(b));
                    let (cycles, last) = ((position - 1) / length, (position - 1) % length);
                    expected = cycles.wrapping_mul(sum);
                    for &offset in &cycle[..=last as usize] {
                        expected = expected.wrapping_add(offset);
                    }
                }
                if !header.reference {
                    expected = expected.wrapping_add(*non_reference);
                }
                let [first, second] = header.order.corrections;
                let top = expected.wrapping_add(first);
                top.min(top.wrapping_add(*bottom).wrapping_add(second))
            }
            PictureOrder::Decoding => count
                .wrapping_mul(2)
                .wrapping_sub(i32::from(!header.reference)),
        }
    }

    // FrameNumWrap, which equals PicNum for frames.
    fn wrapped(&self, entry: &Entry<T>, current: i32) -> i32 {
        entry.frame_num
            - if entry.frame_num > current {
                self.max_frame_num
            } else {
                0
            }
    }

    /// Reference lists of a slice (clause 8.2.4), with the modifications of
    /// its header. `order` is the count from [start](Self::start). Entries
    /// that the stream does not define are marked as missing. The lists are
    /// empty when there is no picture at all to predict from.
    pub fn lists(&self, header: &SliceHeader, order: i32) -> [Vec<Reference<T>>; 2] {
        let current = i32::from(header.frame_num);
        let mut short: Vec<_> = self.kept(|k| k == Kept::Short).collect();
        let mut long: Vec<_> = self.kept(|k| k != Kept::Short).collect();
        long.sort_by_key(|e| e.kept.and_then(Kept::index));
        let mut lists = [Vec::new(), Vec::new()];
        match header.kind {
            SliceKind::I => return [Vec::new(), Vec::new()],
            SliceKind::P => {
                short.sort_by_key(|e| std::cmp::Reverse(self.wrapped(e, current)));
                lists[0].extend(short.into_iter().chain(long));
            }
            SliceKind::B => {
                // Placeholders without an order cannot be sorted.
                short.retain(|e| e.reference.order != i32::MIN);
                short.sort_by_key(|e| e.reference.order);
                let past = short.partition_point(|e| e.reference.order < order);
                let (past, future) = short.split_at(past);
                let long = long.iter();
                lists[0].extend(past.iter().rev().chain(future).chain(long.clone()));
                lists[1].extend(future.iter().chain(past.iter().rev()).chain(long));
                let same = |[a, b]: &[Vec<&Entry<T>>; 2]| {
                    a.iter()
                        .map(|e| e.reference.id)
                        .eq(b.iter().map(|e| e.reference.id))
                };
                if lists[1].len() > 1 && same(&lists) {
                    lists[1].swap(0, 1);
                }
            }
        }
        let substitute = self.recent();
        let mut result = [Vec::new(), Vec::new()];
        for (i, list) in lists.into_iter().enumerate().take(header.lists()) {
            let active = usize::from(header.active[i]);
            let mut list: Vec<_> = list.into_iter().map(Some).collect();
            list.resize(active, None);
            self.modify(&mut list, &header.reorder[i], current);
            result[i] = list
                .into_iter()
                .map_while(|entry| match entry {
                    Some(entry) => Some(entry.reference.clone()),
                    None => substitute.map(|r| Reference {
                        missing: true,
                        ..r.clone()
                    }),
                })
                .collect();
        }
        result
    }

    fn kept(&self, matches: impl Fn(Kept) -> bool) -> impl Iterator<Item = &Entry<T>> {
        let matches = move |e: &&Entry<T>| e.kept.is_some_and(&matches);
        self.entries.iter().filter(matches)
    }

    // Clause 8.2.4.3.
    fn modify<'a>(
        &'a self,
        list: &mut Vec<Option<&'a Entry<T>>>,
        changes: &[ListChange],
        current: i32,
    ) {
        let active = list.len();
        let mut predicted = i64::from(current);
        let range = i64::from(self.max_frame_num);
        for (slot, change) in changes.iter().enumerate().take(active) {
            let found = match *change {
                ListChange::Back(n) | ListChange::Forward(n) => {
                    let n = i64::from(n);
                    let step = if matches!(change, ListChange::Back(_)) {
                        -n
                    } else {
                        n
                    };
                    predicted = (predicted + step).rem_euclid(range);
                    let number = if predicted > i64::from(current) {
                        predicted - range
                    } else {
                        predicted
                    };
                    self.kept(|k| k == Kept::Short)
                        .find(|e| i64::from(self.wrapped(e, current)) == number)
                }
                ListChange::LongTerm(n) => self.kept(|k| k == Kept::Long(n)).next(),
            };
            // The rest keeps its order, without the entry that moved.
            list.insert(slot, found);
            if let Some(found) = found {
                let mut place = 0;
                list.retain(|e| {
                    place += 1;
                    place <= slot + 1 || e.is_none_or(|e| e.reference.id != found.reference.id)
                });
            }
            list.resize(active, None);
        }
    }

    // Clause 8.2.5.3, before a picture with this number is added.
    fn slide(&mut self, current: i32) {
        while self.kept(|_| true).count() >= self.limit {
            let oldest = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.kept == Some(Kept::Short))
                .min_by_key(|(_, e)| self.wrapped(e, current))
                .map(|(i, _)| i);
            // Long-term references alone fill the buffer of a damaged stream.
            let Some(i) = oldest.or_else(|| self.entries.iter().position(|e| e.kept.is_some()))
            else {
                break;
            };
            self.entries[i].kept = None;
        }
        self.entries.retain(|e| e.waiting || e.kept.is_some());
    }

    fn drop_kept(&mut self, matches: impl Fn(&Entry<T>, Kept) -> bool) {
        for entry in &mut self.entries {
            if entry.kept.is_some_and(|k| matches(entry, k)) {
                entry.kept = None;
            }
        }
    }

    /// End the picture. Applies its marking, stores it and passes the
    /// pictures that come next in display order to `output`.
    pub fn finish(
        &mut self,
        header: &SliceHeader,
        started: Started,
        picture: T,
        mut output: impl FnMut(T),
    ) {
        let number = i32::from(header.frame_num);
        let mut current = Entry {
            reference: Reference {
                picture,
                id: self.id(),
                order: started.order,
                long_term: false,
                missing: false,
            },
            frame_num: number,
            kept: header.reference.then_some(Kept::Short),
            waiting: true,
        };
        if header.idr.is_some() {
            self.flush(&mut output);
        }
        if header.reference {
            self.previous_reference_num = number;
            match &header.marking {
                Marking::SlidingWindow => self.slide(number),
                Marking::Idr { long_term, .. } => {
                    if *long_term {
                        current.kept = Some(Kept::Long(0));
                    }
                }
                Marking::Operations(operations) => {
                    for &operation in operations {
                        self.operate(operation, &mut current, &mut output);
                        if operation == MarkingOperation::DropAll {
                            // The top field can come after the bottom one.
                            self.order.low = header.order.bottom.saturating_neg().max(0);
                        }
                    }
                    if self.kept(|_| true).count() >= self.limit {
                        self.slide(number);
                    }
                }
            }
        }
        current.reference.long_term = matches!(current.kept, Some(Kept::Long(_)));
        self.store(current, &mut output);
    }

    fn operate(
        &mut self,
        operation: MarkingOperation,
        current: &mut Entry<T>,
        output: &mut impl FnMut(T),
    ) {
        let number = current.frame_num;
        let short = |back: u32| i64::from(number) - i64::from(back);
        match operation {
            MarkingOperation::DropShortTerm(back) => {
                self.drop_short(short(back), number);
            }
            MarkingOperation::DropLongTerm(n) => self.drop_kept(|_, k| k == Kept::Long(n)),
            MarkingOperation::Convert { back, index } => {
                self.drop_kept(|_, k| k == Kept::Long(index));
                if let Some(i) = self.find_short(short(back), number) {
                    self.entries[i].kept = Some(Kept::Long(index));
                    self.entries[i].reference.long_term = true;
                }
            }
            MarkingOperation::LimitLongTerm(count) => {
                self.drop_kept(|_, k| k.index().is_some_and(|i| i >= count));
            }
            MarkingOperation::DropAll => {
                self.flush(output);
                // The picture now counts as the first one after the reset.
                current.frame_num = 0;
                current.reference.order = 0;
                self.previous_reference_num = 0;
                self.order = Order::default();
            }
            MarkingOperation::KeepLongTerm(index) => {
                self.drop_kept(|_, k| k == Kept::Long(index));
                current.kept = Some(Kept::Long(index));
            }
        }
    }

    fn find_short(&self, number: i64, current: i32) -> Option<usize> {
        self.entries.iter().position(|e| {
            e.kept == Some(Kept::Short) && i64::from(self.wrapped(e, current)) == number
        })
    }

    fn drop_short(&mut self, number: i64, current: i32) {
        if let Some(i) = self.find_short(number, current) {
            self.entries[i].kept = None;
        }
    }

    // Clause C.4.5. The limit on reordering often releases pictures before
    // the buffer is full.
    fn store(&mut self, current: Entry<T>, output: &mut impl FnMut(T)) {
        loop {
            self.entries.retain(|e| e.waiting || e.kept.is_some());
            if self.entries.len() < self.size {
                break;
            }
            let order = current.reference.order;
            let mut waiting = self.entries.iter().filter(|e| e.waiting);
            if current.kept.is_none() && waiting.all(|e| e.reference.order > order) {
                output(current.reference.picture);
                return;
            }
            if !self.bump(output) {
                break;
            }
        }
        self.entries.push(current);
        while self.entries.iter().filter(|e| e.waiting).count() > self.reordered {
            self.bump(output);
        }
    }

    // Output the first waiting picture in display order.
    fn bump(&mut self, output: &mut impl FnMut(T)) -> bool {
        let waiting = self.entries.iter_mut().filter(|e| e.waiting);
        let Some(first) = waiting.min_by_key(|e| e.reference.order) else {
            return false;
        };
        first.waiting = false;
        output(first.reference.picture.clone());
        true
    }

    /// Pass all waiting pictures to `output` in display order and drop all
    /// references.
    pub fn flush(&mut self, mut output: impl FnMut(T)) {
        while self.bump(&mut output) {}
        self.entries.clear();
    }

    /// Drop everything without output.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

impl Kept {
    fn index(self) -> Option<u32> {
        match self {
            Self::Short => None,
            Self::Long(index) => Some(index),
        }
    }
}

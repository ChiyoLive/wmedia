//! Reference pictures and the order of display (clauses 8.3.1, 8.3.2 and C.5.2).
use crate::{Error, SliceHeader, SliceKind, Sps, nal};

/// A picture that the current one or later ones refer to.
#[derive(Clone, Debug)]
pub struct Kept<T> {
    /// The picture. None if it was never received.
    pub picture: Option<T>,
    /// Unique number of the picture.
    pub id: u32,
    /// Picture order count.
    pub order: i32,
    /// Long-term reference.
    pub long_term: bool,
}

/// Position of a picture in [Current::pictures].
pub type Reference = u8;

/// The reference pictures of one picture.
#[derive(Clone, Debug)]
pub struct Current<T> {
    /// All of them, also those that only later pictures use.
    pub pictures: Vec<Kept<T>>,
    /// Short-term references that are displayed earlier than the picture.
    pub before: Vec<Reference>,
    /// Short-term references that are displayed later than the picture.
    pub after: Vec<Reference>,
    /// Long-term references.
    pub long_term: Vec<Reference>,
}

impl<T> Default for Current<T> {
    fn default() -> Self {
        Self {
            pictures: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            long_term: Vec::new(),
        }
    }
}

impl<T> Current<T> {
    /// The reference lists of a slice (clause 8.3.4). They are empty if the
    /// slice needs references and there are none.
    pub fn lists(&self, header: &SliceHeader) -> [Vec<Reference>; 2] {
        let [mut first, mut second] = [Vec::new(), Vec::new()];
        if header.kind != SliceKind::I {
            first = self.list(header, 0, [&self.before, &self.after]);
        }
        if header.kind == SliceKind::B {
            second = self.list(header, 1, [&self.after, &self.before]);
        }
        [first, second]
    }

    fn list(&self, header: &SliceHeader, at: usize, short: [&[Reference]; 2]) -> Vec<Reference> {
        let all = [short[0], short[1], &self.long_term].concat();
        let active = usize::from(header.active[at]);
        match &header.entries[at] {
            Some(entries) => {
                let entry = |&i: &u8| all.get(usize::from(i)).copied();
                entries.iter().filter_map(entry).collect()
            }
            None => all.iter().copied().cycle().take(active).collect(),
        }
    }
}

/// What the header tells about a picture that begins.
#[derive(Clone, Debug)]
pub struct Started<T> {
    /// Picture order count.
    pub order: i32,
    /// Reference pictures.
    pub references: Current<T>,
}

struct Entry<T> {
    picture: T,
    id: u32,
    order: i32,
    reference: bool,
    // Pictures that were decoded since, while this one waits for display.
    waiting: Option<u32>,
}

/// The decoded picture buffer.
pub struct Pictures<T> {
    entries: Vec<Entry<T>>,
    // Order count that the next one builds on.
    anchor: Option<i32>,
    next_id: u32,
}

impl<T> Default for Pictures<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            anchor: None,
            next_id: 0,
        }
    }
}

impl<T: Clone> Pictures<T> {
    /// Begin a sequence at a random access picture. The pictures that wait for
    /// display are passed on in order, or dropped if the stream wants that.
    pub fn restart(&mut self, discard: bool, output: impl FnMut(T)) {
        if !discard {
            self.flush(output);
        }
        self.clear();
    }

    /// Find out the order count and the references of a picture. Pictures that
    /// have to be displayed before it is decoded are passed on.
    pub fn start(
        &mut self,
        nal: nal::Header,
        header: &SliceHeader,
        sps: &Sps,
        mut output: impl FnMut(T),
    ) -> Result<Started<T>, Error> {
        let modulus = 1i64 << sps.order_bits;
        let lsb = i64::from(header.order_lsb);
        let order = match self.anchor.map(i64::from) {
            // The first picture of a sequence.
            None => lsb,
            // The nearest value to the anchor.
            Some(anchor) => {
                let low = anchor.rem_euclid(modulus);
                let whole = anchor - low + lsb;
                match lsb - low {
                    difference if difference <= -modulus / 2 => whole + modulus,
                    difference if difference > modulus / 2 => whole - modulus,
                    _ => whole,
                }
            }
        };
        let order = i32::try_from(order).map_err(|_| Error::Range)?;
        let references = self.references(header, order, modulus);
        if nal.anchors_order() {
            self.anchor = Some(order);
        }
        self.remove_unused();
        while self.is_late(sps) || self.entries.len() >= sps.buffering.pictures.into() {
            if !self.bump(&mut output) {
                break;
            }
            self.remove_unused();
        }
        Ok(Started { order, references })
    }

    // Find all references and forget the others.
    fn references(&mut self, header: &SliceHeader, order: i32, modulus: i64) -> Current<T> {
        let mut current = Current::default();
        let mut kept = Vec::new();
        let long = header.long_term.iter().map(|reference| {
            let lsb = i64::from(reference.order_lsb);
            let order = i64::from(order);
            let whole = reference.cycles.map(|cycles| {
                order - order.rem_euclid(modulus) - i64::from(cycles) * modulus + lsb
            });
            (whole.unwrap_or(lsb), whole.is_none(), true, reference.used)
        });
        let short = header.short_term.before.iter();
        let short = short.chain(&header.short_term.after).map(|reference| {
            let whole = i64::from(order) + i64::from(reference.distance);
            (whole, false, false, reference.used)
        });
        for (wanted, only_low, long_term, used) in long.chain(short) {
            let is_wanted = |entry: &&Entry<T>| {
                let order = i64::from(entry.order);
                let order = if only_low {
                    order.rem_euclid(modulus)
                } else {
                    order
                };
                entry.reference && order == wanted
            };
            let found = self.entries.iter().find(is_wanted);
            if let Some(found) = found {
                kept.push(found.id);
            } else if !used {
                // Whoever needs it will notice.
                continue;
            }
            let position = current.pictures.len() as u8;
            let reference = Kept {
                picture: found.map(|entry| entry.picture.clone()),
                id: found.map_or(self.next_id, |entry| entry.id),
                order: found.map_or(wanted as i32, |entry| entry.order),
                long_term,
            };
            if found.is_none() {
                self.next_id = self.next_id.wrapping_add(1);
            }
            if used {
                let list = if long_term {
                    &mut current.long_term
                } else if reference.order < order {
                    &mut current.before
                } else {
                    &mut current.after
                };
                list.push(position);
            }
            current.pictures.push(reference);
        }
        for entry in &mut self.entries {
            entry.reference &= kept.contains(&entry.id);
        }
        current
    }

    /// Add the decoded picture. `visible` is false if it is not for display.
    /// Pictures that are due are passed on. Returns the ID of this one.
    pub fn finish(
        &mut self,
        order: i32,
        visible: bool,
        sps: &Sps,
        picture: T,
        mut output: impl FnMut(T),
    ) -> u32 {
        if visible {
            for entry in &mut self.entries {
                if let Some(waiting) = &mut entry.waiting {
                    *waiting += 1;
                }
            }
        }
        let id = self.next_id;
        self.next_id = id.wrapping_add(1);
        self.entries.push(Entry {
            picture,
            id,
            order,
            reference: true,
            waiting: visible.then_some(0),
        });
        while self.is_late(sps) && self.bump(&mut output) {}
        id
    }

    /// Pass on all pictures that wait for display.
    pub fn flush(&mut self, mut output: impl FnMut(T)) {
        while self.bump(&mut output) {}
    }

    /// Forget all pictures.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.anchor = None;
    }

    fn is_late(&self, sps: &Sps) -> bool {
        let waiting = || self.entries.iter().filter_map(|entry| entry.waiting);
        waiting().count() > sps.buffering.reorder.into()
            || sps
                .buffering
                .latency
                .is_some_and(|most| waiting().any(|passed| passed >= most))
    }

    // Pass on the next picture in display order.
    fn bump(&mut self, output: &mut impl FnMut(T)) -> bool {
        let waiting = self.entries.iter_mut().filter(|e| e.waiting.is_some());
        let Some(next) = waiting.min_by_key(|entry| entry.order) else {
            return false;
        };
        next.waiting = None;
        output(next.picture.clone());
        true
    }

    fn remove_unused(&mut self) {
        self.entries
            .retain(|entry| entry.reference || entry.waiting.is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LongTerm, ReferenceSet, ShortTerm};

    const IDR: nal::Header = nal::Header {
        kind: 19,
        layer: 0,
        temporal: 0,
    };
    const TRAILING: nal::Header = nal::Header { kind: 1, ..IDR };

    fn sps() -> Sps {
        // Order counts have 8 bits, and 2 of 5 pictures can wait.
        Sps::read(&crate::sps::tests::unit(176, 8, false)).unwrap()
    }

    fn header(order_lsb: u32, before: &[i32], after: &[i32]) -> SliceHeader {
        let side = |distances: &[i32]| {
            let short = distances.iter().map(|&distance| ShortTerm {
                distance,
                used: true,
            });
            short.collect()
        };
        SliceHeader {
            order_lsb,
            kind: SliceKind::B,
            short_term: ReferenceSet {
                before: side(before),
                after: side(after),
            },
            active: [3, 1],
            output: true,
            ..SliceHeader::default()
        }
    }

    struct Player {
        pictures: Pictures<i32>,
        sps: Sps,
        shown: Vec<i32>,
    }

    impl Player {
        fn play(&mut self, nal: nal::Header, header: &SliceHeader) -> Started<i32> {
            let (pictures, shown) = (&mut self.pictures, &mut self.shown);
            let started = pictures
                .start(nal, header, &self.sps, |p| shown.push(p))
                .unwrap();
            let order = started.order;
            pictures.finish(order, header.output, &self.sps, order, |p| shown.push(p));
            started
        }
    }

    fn player() -> Player {
        Player {
            pictures: Pictures::default(),
            sps: sps(),
            shown: Vec::new(),
        }
    }

    #[test]
    fn pictures_are_shown_in_order_and_found_again() {
        let mut p = player();
        p.play(IDR, &header(0, &[], &[]));
        p.play(TRAILING, &header(8, &[-8], &[]));
        p.play(TRAILING, &header(4, &[-4], &[4]));
        assert_eq!(p.shown, [0]);
        let started = p.play(TRAILING, &header(2, &[-2], &[2, 6]));
        assert_eq!(p.shown, [0, 2]);
        let references = &started.references;
        let orders = |list: &[u8]| -> Vec<_> {
            let order = |&i: &u8| references.pictures[usize::from(i)].order;
            list.iter().map(order).collect()
        };
        let mut b = header(2, &[], &[]);
        let lists = references.lists(&b);
        assert_eq!(lists.map(|l| orders(&l)), [vec![0, 4, 8], vec![4]]);
        b.active = [4, 1];
        b.entries[1] = Some(vec![2]);
        let lists = references.lists(&b);
        assert_eq!(lists.map(|l| orders(&l)), [vec![0, 4, 8, 0], vec![0]]);
        p.pictures.flush(|picture| p.shown.push(picture));
        assert_eq!(p.shown, [0, 2, 4, 8]);
    }

    #[test]
    fn order_counts_continue_after_an_overflow() {
        let mut p = player();
        p.play(IDR, &header(0, &[], &[]));
        for order in (100..1000).step_by(100) {
            let started = p.play(TRAILING, &header(order % 256, &[-100], &[]));
            assert_eq!(started.order, order as i32);
            assert_eq!(
                started.references.pictures[0].picture,
                Some(order as i32 - 100)
            );
        }
        // One that others can do without does not count.
        let single = nal::Header {
            temporal: 1,
            ..TRAILING
        };
        assert_eq!(
            p.play(single, &header(1000 % 256, &[-100], &[])).order,
            1000
        );
        assert_eq!(
            p.play(TRAILING, &header(1020 % 256, &[-120], &[])).order,
            1020
        );
        assert_eq!(
            p.play(TRAILING, &header(1030 % 256, &[-10], &[])).order,
            1030
        );
    }

    #[test]
    fn long_term_references_are_found_by_few_bits() {
        let mut p = player();
        p.play(IDR, &header(0, &[], &[]));
        p.play(TRAILING, &header(3, &[-3], &[]));
        let mut last = header(120, &[-117], &[]);
        for (cycles, expected) in [(None, Some(0)), (Some(0), Some(0)), (Some(1), None)] {
            last.long_term = vec![LongTerm {
                order_lsb: 0,
                cycles,
                used: true,
            }];
            let sps = p.sps.clone();
            let started = p.pictures.start(TRAILING, &last, &sps, |_| {}).unwrap();
            let references = started.references;
            assert_eq!(references.long_term, [0]);
            assert_eq!(references.before, [1]);
            assert_eq!(references.pictures[0].picture, expected);
            assert_eq!(references.pictures[1].picture, Some(3));
        }
    }

    #[test]
    fn hidden_and_discarded_pictures_are_not_shown() {
        let mut p = player();
        let hidden = SliceHeader {
            output: false,
            ..header(0, &[], &[])
        };
        p.play(IDR, &hidden);
        p.play(TRAILING, &header(1, &[-1], &[]));
        p.play(TRAILING, &header(2, &[-1], &[]));
        p.pictures.restart(true, |picture| p.shown.push(picture));
        p.play(IDR, &header(0, &[], &[]));
        p.pictures.restart(false, |picture| p.shown.push(picture));
        assert_eq!(p.shown, [0]);
    }
}

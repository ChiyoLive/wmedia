//! Lets [MediaReader](super::MediaReader) use a demuxer that takes successive
//! chunks. It keeps the events of a chunk until they are wanted.
use super::{
    Event, Result, Sample,
    media::{CHUNK, Input, Reads, Stop, ns_of},
};
use std::collections::{BTreeMap, VecDeque};
use wmedia_core::{AnyPacket, Bytes, Timestamp};

/// Bytes to hand to a demuxer at once.
const PART: u64 = 4 * CHUNK;
/// How far to look for the first packet of each track.
const OPENING: u64 = 4 << 20;

pub(super) trait Chunks {
    fn push(&mut self, data: Bytes, emit: impl FnMut(Event)) -> Result<()>;
    /// Can be called again. It can emit what is left.
    fn finish(&mut self, emit: impl FnMut(Event)) -> Result<()>;
}

/// Leaves out what comes before the target of a seek. Times are in
/// nanoseconds.
#[derive(Clone, Copy, Debug)]
pub(super) enum Skip {
    /// Everything before the picture at this time, which the index names, or
    /// else before the next random access picture.
    Picture(i64),
    /// Packets that start at or before this time.
    Sound(i64),
}

/// Time of a packet in nanoseconds, and whether decoding can start there.
pub(super) fn time_of(packet: &AnyPacket) -> (Option<i64>, bool) {
    let (timing, base, key) = match packet {
        AnyPacket::Video(p) => (p.timing, p.stream.time_base, p.flags.random_access),
        AnyPacket::Audio(p) => (p.timing, p.stream.time_base, true),
    };
    let time = timing.pts.or(timing.dts).and_then(|ticks| {
        ns_of(Timestamp {
            ticks,
            time_base: base,
        })
    });
    (time, key)
}

impl Skip {
    /// Whether to deliver the packet. Then nothing is left out any more.
    fn passes(self, packet: &AnyPacket) -> bool {
        match (self, time_of(packet)) {
            (Self::Picture(from), (Some(t), key)) => t == from || key && t > from,
            (Self::Sound(after), (Some(t), _)) => t > after,
            (_, (None, _)) => false,
        }
    }
}

#[derive(Default)]
pub(super) struct Feed {
    /// Next byte for the demuxer.
    pub at: u64,
    queue: VecDeque<Event>,
    skip: BTreeMap<u32, Skip>,
    /// Of the demuxer, after what is in the queue.
    pub end: Option<Result<()>>,
    /// Time of the first packet of each track, or of the first picture to
    /// start with. Only collected at the start of the file.
    pub first: BTreeMap<u32, i64>,
}

impl Feed {
    /// Continue at a byte. These events come before the others.
    pub fn go(&mut self, at: u64, skip: BTreeMap<u32, Skip>, events: impl Iterator<Item = Event>) {
        self.queue = events.collect();
        (self.at, self.skip, self.end) = (at, skip, None);
    }

    /// What is waiting to be delivered.
    pub fn events(&self) -> impl Iterator<Item = &Event> {
        self.queue.iter()
    }

    /// Push the next part.
    fn fill(&mut self, input: Input<'_>, demuxer: &mut impl Chunks) -> Reads<()> {
        let queue = &mut self.queue;
        if self.at >= input.size {
            self.end = Some(demuxer.finish(|e| queue.push_back(e)));
            return Ok(());
        }
        let data = match input.ahead(self.at, 1) {
            Err(Stop::Read(range)) => {
                let end = range.start.saturating_add(PART).min(input.size);
                return Err(Stop::Read(range.start..end));
            }
            data => data?,
        };
        let data = data.slice(..data.len().min(PART as usize));
        self.at += data.len() as u64;
        if let Err(e) = demuxer.push(data, |e| queue.push_back(e)) {
            self.end = Some(Err(e));
        }
        Ok(())
    }

    /// Look at the start of the file until there is a packet of each track.
    pub fn open<D: Chunks>(
        &mut self,
        input: Input<'_>,
        demuxer: &mut D,
        all_found: impl Fn(&D, &BTreeMap<u32, i64>) -> bool,
    ) -> Reads<()> {
        while self.end.is_none() && self.at < OPENING && !all_found(demuxer, &self.first) {
            let known = self.queue.len();
            self.fill(input, demuxer)?;
            for event in self.queue.iter().skip(known) {
                if let Event::Packet(sample) = event
                    && let (Some(time), true) = time_of(&sample.packet)
                {
                    self.first.entry(sample.track).or_insert(time);
                }
            }
        }
        Ok(())
    }

    pub fn next(&mut self, input: Input<'_>, demuxer: &mut impl Chunks) -> Reads<Option<Event>> {
        self.next_with(input, demuxer, |_, _, _| Ok(()))
    }

    /// Also lets `read` see and change each packet once and in order,
    /// including those that are left out. It gets the time of the first
    /// packet of the track, too.
    pub fn next_with<D: Chunks>(
        &mut self,
        input: Input<'_>,
        demuxer: &mut D,
        mut read: impl FnMut(&D, Option<i64>, &mut Sample) -> Result<()>,
    ) -> Reads<Option<Event>> {
        loop {
            while let Some(mut event) = self.queue.pop_front() {
                if let Event::Packet(sample) = &mut event {
                    let skip = self.skip.get(&sample.track);
                    let wanted = skip.is_none_or(|skip| skip.passes(&sample.packet));
                    let first = self.first.get(&sample.track).copied();
                    read(demuxer, first, sample)?;
                    if !wanted {
                        continue;
                    }
                    self.skip.remove(&sample.track);
                }
                return Ok(Some(event));
            }
            match self.end {
                Some(Ok(())) => return Ok(None),
                Some(Err(e)) => return Err(e.into()),
                None => self.fill(input, demuxer)?,
            }
        }
    }
}

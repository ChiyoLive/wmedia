//! What [MediaReader](super::super::MediaReader) needs of an FLV file. FFmpeg
//! and others can put a table of the key pictures into `onMetaData`. Without
//! one the header of each tag tells where they are.
use super::{
    super::{
        clock::{Clock, Frames, Timelines},
        feed::{Chunks, Feed, Skip},
        media::{
            Container, Description, Format, Input, MediaInfo, Precision, Reads, SeekState, Span,
            TrackInfo, TrackKind, nanoseconds, ns_of, sound_before,
        },
    },
    Channel, Error, Event, FlvCodec, FlvDemuxer, MAX_CONFIG, Result, State, base, config,
    reader::{Reader, Tag},
    script::Script,
    tag::{Header, Kind},
};
use std::collections::BTreeMap;
use wmedia_core::{AnyPacket, AnyStream, Bytes, Timestamp};

/// Bytes at the end that are searched for the last times.
const TAIL: u64 = 256 << 10;
/// A tag header, and the longest header of a packet.
const HEAD: u64 = 11 + 8;
const TABLE: Error = Error::Invalid("FLV keyframe table");
const MS: i64 = 1_000_000;

#[derive(Default)]
pub(in super::super) struct FlvFile {
    pub demuxer: FlvDemuxer,
    feed: Feed,
    audio: Timelines,
    stage: Stage,
    script: Script,
    /// Of both channels at the start of the file.
    states: Option<[State; 2]>,
    /// Decoding times in milliseconds and places of key pictures, or of
    /// sound in a file without pictures.
    entries: Vec<(i64, u64)>,
    /// Ends of the tracks 1 and 2 in milliseconds.
    ends: [Option<i64>; 2],
    precision: Option<Precision>,
    scan: Option<Scan>,
    target: Option<Target>,
}

#[derive(Clone, Copy, Default)]
enum Stage {
    #[default]
    Start,
    Script(u64),
    Table,
    Tail,
    Done,
}

struct Target {
    /// Nanoseconds.
    at: i64,
    /// Entry to look at for the picture.
    entry: Option<usize>,
}

impl Chunks for FlvDemuxer {
    fn push(&mut self, data: Bytes, emit: impl FnMut(Event)) -> Result<()> {
        self.push(data, emit)
    }

    fn finish(&mut self, emit: impl FnMut(Event)) -> Result<()> {
        self.finish(emit)
    }
}

/// The start of a tag.
struct Head {
    kind: u8,
    /// Of the body.
    len: u64,
    timestamp: u32,
    /// If it is a media tag that can be read.
    packet: Option<Header>,
    /// The first bytes of the body.
    body: Bytes,
}

impl Head {
    /// None if there is no tag.
    fn parse(data: &Bytes) -> Option<Self> {
        let &[kind, a, b, c, d, e, f, g, 0, 0, 0] = data.first_chunk::<11>()? else {
            return None;
        };
        if !matches!(kind & 0xdf, 8 | 9 | 18) {
            return None;
        }
        let len = u32::from_be_bytes([0, a, b, c]);
        let timestamp = u32::from_be_bytes([g, d, e, f]);
        let end = data.len().min(11 + len as usize);
        let tag = Tag {
            place: 0,
            video: kind == 9,
            timestamp,
            filtered: kind & 0x20 != 0,
            body: data.slice(11..end),
        };
        let packet = (kind & 0x1f != 18).then(|| Header::read(&tag).ok().flatten());
        Some(Self {
            kind,
            len: len.into(),
            timestamp,
            packet: packet.flatten(),
            body: tag.body,
        })
    }

    fn at(input: Input<'_>, place: u64) -> Reads<Option<Self>> {
        let left = input.size.saturating_sub(place);
        if left < 11 {
            return Ok(None);
        }
        Ok(Self::parse(&input.ahead(place, left.min(HEAD))?))
    }

    /// The header of coded data.
    fn frame(&self) -> Option<&Header> {
        let coded = |h: &&Header| matches!(h.kind, Kind::Frame | Kind::Unframed);
        self.packet.as_ref().filter(coded)
    }
}

/// Continue the clock of 32 bits.
fn unwrap(timestamp: u32, last: i64) -> i64 {
    last.saturating_add(i64::from(timestamp.wrapping_sub(last as u32) as i32))
}

/// Last times of one track in milliseconds.
#[derive(Clone, Copy, Default)]
struct Last {
    dts: Option<i64>,
    /// To the packet before.
    gap: i64,
    end: Option<i64>,
}

impl Last {
    /// FLV has no durations, so the last packet lasts like the one before.
    fn add(&mut self, dts: i64, cts: i64) {
        if let Some(gap) = self.dts.map(|last| dts - last)
            && gap > 0
        {
            self.gap = gap;
        }
        self.dts = Some(dts);
        self.end = self.end.max(Some(dts.saturating_add(cts)));
    }

    fn end(&self) -> Option<i64> {
        Some(self.end?.saturating_add(self.gap))
    }
}

#[derive(Default)]
struct Scan {
    /// At a PreviousTagSize, which must have this value.
    at: u64,
    expected: u32,
    clock: Option<i64>,
    /// Of the sound, with its codec.
    sound_clock: Option<(FlvCodec, Clock)>,
    audio: Timelines,
    last: [Last; 2],
    pictures: Vec<(i64, u64)>,
    sound: Vec<(i64, u64)>,
}

impl Scan {
    /// The samples of a tag with coded sound.
    fn frames(&self, tag: &Head) -> Option<Frames> {
        let header = tag.frame()?;
        let (codec, clock) = self.sound_clock?;
        let data = tag.body.get(header.offset..)?;
        (codec == header.codec).then(|| clock.frames(data))?
    }
}

impl FlvFile {
    /// How sound is counted after a sequence header.
    fn sound_clock(&self, codec: FlvCodec, init: &[u8]) -> Clock {
        if self.demuxer.audio.mappings.contains_key(&codec) {
            return Clock::Unknown;
        }
        match config::sequence(false, codec, init) {
            Ok(Some(AnyStream::Audio(stream))) => Clock::of(&stream),
            // The number of channels follows.
            Ok(None) if codec == config::OPUS => Clock::Opus,
            _ => Clock::Unknown,
        }
    }

    /// Find the keyframe table and the end.
    fn look_up(&mut self, input: Input<'_>) -> Reads<()> {
        loop {
            self.stage = match self.stage {
                Stage::Start => Stage::Script(self.demuxer.reader.first),
                Stage::Script(at) => match Head::at(input, at)? {
                    Some(tag) if tag.kind == 18 && at + 11 + tag.len <= input.size => {
                        let body = input.get(at + 11..at + 11 + tag.len)?;
                        self.script = Script::read(&body);
                        self.use_table(input.size);
                        Stage::Table
                    }
                    _ => Stage::Tail,
                },
                Stage::Table => {
                    // It can be from before the file was changed.
                    if let Some(&(time, place)) = self.entries.last() {
                        let tag = Head::at(input, place)?;
                        let key = tag.filter(|t| t.frame().is_some_and(|h| h.key));
                        let near = |t: Head| (unwrap(t.timestamp, time) - time).abs() <= 1000;
                        if !key.is_some_and(near) {
                            self.entries.clear();
                        }
                    }
                    Stage::Tail
                }
                Stage::Tail => {
                    let from = input.size.saturating_sub(TAIL);
                    self.tail(&input.get(from..input.size)?);
                    Stage::Done
                }
                Stage::Done => return Ok(()),
            }
        }
    }

    fn use_table(&mut self, size: u64) {
        let Script { times, places, .. } = &mut self.script;
        let (times, places) = (std::mem::take(times), std::mem::take(places));
        if times.len() != places.len() || self.state(1).is_empty() {
            return;
        }
        let entries = times.iter().zip(places);
        let mut entries: Vec<_> = entries
            .map(|(time, place)| ((time * 1000.0).round() as i64, place as u64))
            .collect();
        // Some writers begin with the place of the sequence header.
        if entries.len() > 1 && entries[0].0 == entries[1].0 {
            entries.remove(0);
        }
        let first = self.demuxer.reader.first;
        let good = entries.is_sorted_by(|a, b| a.0 <= b.0 && a.1 < b.1)
            && entries.iter().all(|e| (first..size).contains(&e.1));
        if good {
            self.entries = entries;
        }
    }

    /// Walk back over the last tags.
    fn tail(&mut self, whole: &Bytes) {
        let mut data = &whole[..];
        let mut tags = Vec::new();
        while let Some((rest, size)) = data.split_last_chunk::<4>() {
            let size = u32::from_be_bytes(*size) as usize;
            let Some(start) = rest.len().checked_sub(size.max(11)) else {
                break;
            };
            match Head::parse(&whole.slice(start..rest.len())) {
                Some(tag) if tag.len + 11 == size as u64 => tags.push(tag),
                _ => break,
            }
            data = &data[..start];
        }
        let Some(start) = self.feed.first.values().min() else {
            return;
        };
        let start = start.div_euclid(MS);
        let mut last = [Last::default(); 2];
        for tag in tags.iter().rev() {
            if let Some(header) = tag.frame() {
                // The end is after the start, and the time before that is
                // only for sound that begins a moment earlier.
                let since = i64::from(tag.timestamp.wrapping_sub(start as u32));
                let early = since > (1 << 32) - 60_000;
                let dts = start + since - if early { 1 << 32 } else { 0 };
                last[usize::from(tag.kind != 9)].add(dts, header.cts);
            }
        }
        self.ends = last.map(|l| l.end());
        if self.ends.iter().any(|e| e.is_some()) {
            self.precision = Some(Precision::Estimated);
        }
    }

    /// Continue at a tag, with the descriptions that are valid there.
    fn go(&mut self, input: Input<'_>, entry: (i64, u64), skip: BTreeMap<u32, Skip>) -> Reads<()> {
        let (time, place) = entry;
        let mut tags = Vec::new();
        for video in [true, false] {
            let channel = match video {
                true => &self.demuxer.video,
                false => &self.demuxer.audio,
            };
            let starts = channel.index.as_ref().map_or(&[][..], |i| &i.starts);
            let before = starts.partition_point(|&at| at < place);
            if let Some(&at) = starts[..before].last()
                && let Some(head) = Head::at(input, at)?
            {
                let body = input.get(at + 11..at + 11 + head.len)?;
                let tag = Tag {
                    place: at,
                    video,
                    timestamp: head.timestamp,
                    filtered: false,
                    body,
                };
                tags.push(tag);
            }
        }
        let demuxer = &mut self.demuxer;
        let reader = Reader::at_tag(&demuxer.reader, place);
        demuxer.reset();
        if let Some([video, audio]) = self.states.clone() {
            (demuxer.video.state, demuxer.audio.state) = (video, audio);
        }
        for tag in tags {
            demuxer.tag(&tag, &mut |_| {})?;
        }
        demuxer.reader = reader;
        demuxer.clock = Some(time);
        let tracks = [&demuxer.video, &demuxer.audio].map(|channel| match &channel.state {
            State::Active(_, track) => Some(Event::Track(track.clone())),
            _ => None,
        });
        self.audio.restart();
        self.feed.go(place, skip, tracks.into_iter().flatten());
        Ok(())
    }

    /// Read everything from the first tag on.
    fn restart(&mut self, skip: BTreeMap<u32, Skip>) {
        let first = self.demuxer.reader.first;
        let reader = Reader::at_tag(&self.demuxer.reader, first);
        self.demuxer.reset();
        self.demuxer.reader = reader;
        self.audio.restart();
        self.feed.go(first, skip, std::iter::empty());
    }

    /// Of a track after the start of the file.
    fn state(&self, id: u32) -> &State {
        self.states
            .as_ref()
            .map_or(&State::Empty, |s| &s[id as usize - 1])
    }

    fn before(&self, ns: i64) -> Option<usize> {
        let time = ns.div_euclid(MS);
        self.entries.partition_point(|e| e.0 <= time).checked_sub(1)
    }

    /// The table has the decoding time of a picture. Find the one that is
    /// shown in time, and where the sound for it is.
    fn resolve(&mut self, input: Input<'_>) -> Reads<()> {
        let Some(Target { at, entry }) = self.target else {
            return Ok(());
        };
        let mut skip = BTreeMap::new();
        let (mut sound, mut start) = (at, None);
        if !self.state(1).is_empty() {
            let mut entry = entry.or_else(|| self.before(at)).unwrap_or(0);
            let pts = loop {
                let &(time, place) = self.entries.get(entry).ok_or(TABLE)?;
                let tag = Head::at(input, place)?.ok_or(TABLE)?;
                let header = tag.frame().filter(|h| h.key).ok_or(TABLE)?;
                let pts = unwrap(tag.timestamp, time).saturating_add(header.cts);
                let pts = pts.saturating_mul(MS);
                if pts > at && entry > 0 {
                    entry -= 1;
                    let entry = Some(entry);
                    self.target = Some(Target { at, entry });
                    continue;
                }
                break pts;
            };
            skip.insert(1, Skip::Picture(pts));
            (sound, start) = (sound.min(pts), Some(entry));
        }
        if let State::Active(_, track) = self.state(2) {
            let from = sound.saturating_sub(sound_before(track));
            skip.insert(2, Skip::Sound(from));
            start = self.before(from);
        }
        match start {
            Some(entry) => self.go(input, self.entries[entry], skip)?,
            None => self.restart(skip),
        }
        self.target = None;
        Ok(())
    }

    fn walk(&mut self, input: Input<'_>, scan: &mut Scan) -> Reads<()> {
        let first = self.feed.first.get(&2).copied();
        loop {
            let left = input.size.saturating_sub(scan.at);
            if left < 4 + 11 {
                return Ok(());
            }
            let data = input.ahead(scan.at, left.min(4 + HEAD))?;
            if data[..4] != scan.expected.to_be_bytes() {
                return Err(Error::Invalid("FLV PreviousTagSize").into());
            }
            let place = scan.at + 4;
            let Some(tag) = Head::parse(&data.slice(4..data.len().min(4 + HEAD as usize))) else {
                return Err(Error::Invalid("FLV tag header").into());
            };
            let end = place + 11 + tag.len;
            if end + 4 > input.size {
                // An interrupted recording.
                return Ok(());
            }
            let video = tag.kind == 9;
            if let Some(header) = tag.frame() {
                let dts = match scan.clock {
                    Some(last) => unwrap(tag.timestamp, last),
                    None => tag.timestamp.into(),
                };
                scan.clock = Some(dts);
                scan.last[usize::from(!video)].add(dts, header.cts);
                if !video && let Some(frames) = scan.frames(&tag) {
                    // Remember the gaps. A seek can land behind them.
                    let time = dts.checked_mul(MS).ok_or(super::TIME)?;
                    let first = first.unwrap_or(time);
                    scan.audio.align(2, frames, first, MS as u64, time)?;
                }
                // About one place for each second of sound will do.
                let far = |e: &(i64, u64)| dts - e.0 >= 1000;
                if video && header.key {
                    scan.pictures.push((dts, place));
                } else if !video && scan.sound.last().is_none_or(far) {
                    scan.sound.push((dts, place));
                }
            } else if let Some(header) = tag.packet.as_ref().filter(|h| h.kind == Kind::Start) {
                let channel = match video {
                    true => &mut self.demuxer.video,
                    false => &mut self.demuxer.audio,
                };
                let blank = channel.is_blank(header.codec, tag.len - header.offset as u64);
                if let Some(index) = &mut channel.index
                    && !blank
                {
                    index.add(place);
                }
                if !video && !blank {
                    let clock = if tag.len <= MAX_CONFIG as u64 {
                        let body = input.get(place + 11..end)?;
                        self.sound_clock(header.codec, &body[header.offset..])
                    } else {
                        Clock::Unknown
                    };
                    scan.sound_clock = Some((header.codec, clock));
                }
            }
            (scan.at, scan.expected) = (end, 11 + tag.len as u32);
        }
    }

    fn track(&self, id: u32, kind: TrackKind, channel: &Channel) -> TrackInfo {
        let description = match (self.state(id), channel.reason) {
            (State::Active(_, track), _) => Description::Known(track.clone()),
            (State::Unsupported, reason) => Description::Unsupported(reason.unwrap_or("FLV codec")),
            _ => Description::Pending,
        };
        let mut track = TrackInfo::new(id, kind, description);
        let span = self.feed.first.get(&id).map(|&start| Span {
            start: start / MS,
            end: self.ends[id as usize - 1],
        });
        track.set_span(span, base(), self.precision.unwrap_or(Precision::Estimated));
        track
    }
}

/// Writers round such rates to different numbers of digits.
fn frame_rate(rate: f64) -> Option<(u32, u32)> {
    if !(0.001..=1_000_000.0).contains(&rate) {
        return None;
    }
    let whole = rate.round();
    if (rate - whole).abs() < 0.001 {
        return Some((whole as u32, 1));
    }
    let whole = (rate * 1.001).round();
    if (rate - whole / 1.001).abs() < 0.001 {
        return Some((whole as u32 * 1000, 1001));
    }
    let n = (rate * 1000.0).round() as u32;
    let (mut a, mut b) = (n, 1000);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    Some((n / a, 1000 / a))
}

impl Container for FlvFile {
    fn open(&mut self, input: Input<'_>) -> Reads<()> {
        self.demuxer.audio.fine = true;
        for channel in [&mut self.demuxer.video, &mut self.demuxer.audio] {
            channel.index.get_or_insert_default();
        }
        self.feed.open(input, &mut self.demuxer, |demuxer, first| {
            // The file header names the tracks. Zero can be a lazy writer.
            let flags = match demuxer.reader.flags {
                0 => 5,
                flags => flags,
            };
            let found = |id, bit, channel: &Channel| {
                flags & bit == 0
                    || first.contains_key(&id)
                    || matches!(channel.state, State::Unsupported)
            };
            found(1, 1, &demuxer.video) && found(2, 4, &demuxer.audio)
        })?;
        if let Some(Err(e)) = self.feed.end
            && self.demuxer.video.state.is_empty()
            && self.demuxer.audio.state.is_empty()
        {
            return Err(e.into());
        }
        self.states.get_or_insert_with(|| {
            [&self.demuxer.video, &self.demuxer.audio].map(|c| match &c.index {
                Some(index) if !index.first.is_empty() => index.first.clone(),
                // There was no packet so far.
                _ => c.state.clone(),
            })
        });
        self.look_up(input)
    }

    fn info(&self) -> MediaInfo {
        let demuxer = &self.demuxer;
        let mut tracks = Vec::new();
        if demuxer.reader.flags & 1 != 0 || !self.state(1).is_empty() {
            let mut track = self.track(1, TrackKind::Video, &demuxer.video);
            track.frame_rate = self.script.frame_rate.and_then(frame_rate);
            tracks.push(track);
        }
        if demuxer.reader.flags & 4 != 0 || !self.state(2).is_empty() {
            tracks.push(self.track(2, TrackKind::Audio, &demuxer.audio));
        }
        let seek = if tracks.iter().all(|t| t.track().is_none()) {
            SeekState::Unsupported
        } else if self.entries.is_empty() {
            SeekState::NeedsScan
        } else {
            SeekState::Ready
        };
        let mut info = MediaInfo::new(Format::Flv, seek, tracks);
        if let Some(end) = self.script.duration.filter(|&t| t > 0.0)
            && info.duration.is_none()
        {
            let start = info.start.map_or(0, |t| t.ticks);
            let end = (end.min(1e9) * 1e9).round() as i64;
            let end = if end > start {
                end
            } else {
                end.saturating_add(start)
            };
            info.set_end(end, Precision::Declared);
        }
        info
    }

    fn next(&mut self, input: Input<'_>) -> Reads<Option<Event>> {
        self.resolve(input)?;
        let Self {
            feed,
            demuxer,
            audio,
            ..
        } = self;
        feed.next_with(input, demuxer, |_, first, sample| match &sample.packet {
            AnyPacket::Audio(packet) if packet.stream.time_base == nanoseconds() => {
                audio.place(Clock::of(&packet.stream), first, MS as u64, sample)
            }
            _ => Ok(()),
        })
    }

    fn rewind(&mut self) -> Result<()> {
        self.target = None;
        self.restart(BTreeMap::new());
        Ok(())
    }

    fn seek(&mut self, time: Timestamp) -> Result<()> {
        self.target = Some(Target {
            at: ns_of(time).ok_or(super::TIME)?,
            entry: None,
        });
        Ok(())
    }

    fn scan(&mut self, input: Input<'_>) -> Reads<()> {
        let mut scan = self.scan.take().unwrap_or_else(|| Scan {
            at: self.demuxer.reader.first - 4,
            ..Scan::default()
        });
        if let Err(stop) = self.walk(input, &mut scan) {
            self.scan = Some(scan);
            return Err(stop);
        }
        self.ends = scan.last.map(|l| l.end());
        self.precision = Some(Precision::Exact);
        self.audio = scan.audio;
        self.entries = scan.pictures;
        if self.state(1).is_empty() {
            self.entries = scan.sound;
        }
        self.rewind()?;
        Ok(())
    }
}

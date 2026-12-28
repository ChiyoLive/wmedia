//! What [MediaReader](super::super::MediaReader) needs of a transport stream.
//! It has no index, but its clock grows with the position. So a seek halves
//! the file until it is near the time, and goes back to a key picture.
use super::{
    super::{
        clock::{Clock, Timelines},
        feed::{Chunks, Feed, Skip},
        media::{
            CHUNK, Container, Description, Format, Input, MediaInfo, Precision, Reads, SeekState,
            Span, Stop, TrackInfo, TrackKind, nanoseconds, ns_of, sound_before,
        },
    },
    Codec, Error, Event, MpegTsDemuxer, Program, Result, TIME, Track, clock_base,
    transport::{Packet, find_packet, pes},
};
use std::collections::BTreeMap;
use wmedia_core::{AnyPacket, AnyStream, Bytes, Rounding, Timestamp};

const MS: i64 = 1_000_000;
/// How far the times of sound can be off. The clock is finer, but a stream
/// made from FLV or RTMP still has the rounding of these.
const ROUNDED: u64 = 1_000_000;
/// The 33 bits of the clock overflow after 26.5 hours.
const PERIOD: i64 = 1 << 33;
/// Sound can be in the file a moment before pictures of the same time.
const MARGIN: i64 = 500 * MS;
/// Bytes at the end that are searched for the last times.
const TAIL: std::ops::Range<u64> = 256 << 10..8 << 20;

#[derive(Default)]
pub(in super::super) struct MpegTsFile {
    pub demuxer: MpegTsDemuxer,
    feed: Feed,
    audio: Timelines,
    known: BTreeMap<u32, std::result::Result<Track, &'static str>>,
    /// How much of the end to look at.
    tail: u64,
    /// Ends of the tracks in nanoseconds.
    ends: BTreeMap<u32, i64>,
    seekable: bool,
    done: bool,
    target: Option<Target>,
}

impl Chunks for MpegTsDemuxer {
    fn push(&mut self, data: Bytes, emit: impl FnMut(Event)) -> Result<()> {
        self.push(&data, emit)
    }

    fn finish(&mut self, emit: impl FnMut(Event)) -> Result<()> {
        self.finish(emit)
    }
}

/// Reads a part of the file apart from the packets that are delivered.
struct Side {
    demuxer: MpegTsDemuxer,
    feed: Feed,
}

impl Side {
    fn new(demuxer: &MpegTsDemuxer, place: u64, ticks: i64) -> Self {
        let mut feed = Feed::default();
        feed.go(place, BTreeMap::new(), std::iter::empty());
        Self {
            demuxer: demuxer.branch(ticks),
            feed,
        }
    }

    /// Damage is the same as the end.
    fn next(&mut self, input: Input<'_>) -> Reads<Option<Event>> {
        match self.feed.next(input, &mut self.demuxer) {
            Err(Stop::Fail(_)) => Ok(None),
            other => other,
        }
    }
}

struct Target {
    /// Nanoseconds.
    at: i64,
    search: Search,
    look: Option<Look>,
    /// Time of the picture to start with and a place before it.
    picture: Option<(i64, u64)>,
}

/// The place is between `low`, which is early enough, and `high`.
struct Search {
    low: u64,
    high: u64,
    /// From the middle to where there is a time.
    ahead: u64,
}

/// Looks for the last key picture before a time.
struct Look {
    side: Side,
    place: u64,
    width: u64,
    /// Decoding time to end at.
    until: i64,
    /// Of the first picture.
    first: Option<i64>,
    best: Option<i64>,
}

fn to_ticks(ns: i64) -> Result<i64> {
    nanoseconds()
        .rescale(ns, clock_base(), Rounding::Floor)
        .ok_or(TIME)
}

/// Raw decoding times at the start of PES packets with their PIDs.
fn stamps(data: &[u8]) -> impl Iterator<Item = (u32, u64)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        loop {
            let (start, size) = find_packet(&data[at..])?;
            at += start + size;
            let Ok(packet) = Packet::parse(&data[at - size..at]) else {
                continue;
            };
            let Ok(field) = packet.adaptation_field() else {
                continue;
            };
            if let Some(payload) = packet.payload_after(field.as_ref())
                && packet.payload_unit_start_indicator()
                && let Some(time) = pes::time(payload)
            {
                return Some((packet.pid().into(), time));
            }
        }
    })
}

impl MpegTsFile {
    /// Continue the clock from the start of the file.
    fn since_start(&self, raw: u64) -> Option<i64> {
        let start = to_ticks(*self.feed.first.values().min()?).ok()?;
        let since = (raw as i64 - start).rem_euclid(PERIOD);
        // Up to 10 seconds before it is no overflow.
        let early = since > PERIOD - 900_000;
        Some(start + since - if early { PERIOD } else { 0 })
    }

    /// Ends of the tracks in the last bytes of the file, near this time.
    fn last_times(&self, data: &[u8], ticks: i64) -> BTreeMap<u32, i64> {
        // The latest time, and when that sample ends.
        let mut last: BTreeMap<u32, (i64, i64)> = BTreeMap::new();
        let mut add = |event| {
            let Event::Packet(sample) = event else { return };
            let (timing, time_base) = match &sample.packet {
                AnyPacket::Video(p) => (p.timing, p.stream.time_base),
                AnyPacket::Audio(p) => (p.timing, p.stream.time_base),
            };
            let ns = |ticks| ns_of(Timestamp { ticks, time_base });
            let Some(pts) = timing.pts.and_then(ns) else {
                return;
            };
            let length = timing.duration.and_then(|d| ns(i64::try_from(d).ok()?));
            let (latest, end) = last.entry(sample.track).or_insert((pts, pts));
            if pts >= *latest {
                // A picture lasts like the one before it.
                *end = pts.saturating_add(length.unwrap_or(pts - *latest));
                *latest = pts;
            }
        };
        // Damage is the same as the end.
        let mut demuxer = self.demuxer.branch(ticks);
        if demuxer.push(data, &mut add).is_ok() {
            let _ = demuxer.finish(&mut add);
        }
        last.into_iter().map(|(id, (_, end))| (id, end)).collect()
    }

    fn read_tail(&mut self, input: Input<'_>) -> Reads<()> {
        while !self.done {
            let width = self.tail.max(TAIL.start);
            let place = input.size.saturating_sub(width);
            let data = input.get(place..input.size)?;
            let readable = |id| matches!(self.known.get(&id), Some(Ok(_)));
            let mut times = stamps(&data).filter(|(id, _)| readable(*id));
            let time = times.find_map(|(_, raw)| self.since_start(raw));
            drop(times);
            self.ends = time.map_or(BTreeMap::new(), |t| self.last_times(&data, t));
            let mut known = self.known.iter().filter(|(_, track)| track.is_ok());
            let found = known.all(|(id, _)| self.ends.contains_key(id));
            self.done = found || place == 0 || width >= TAIL.end;
            self.tail = width * 4;
        }
        // A clock that jumps can make the file seem to last for hours. Less
        // than 8 kbit/s cannot be true.
        let start = self.feed.first.values().min().copied().unwrap_or(0);
        let length = self
            .ends
            .values()
            .max()
            .map(|end| end.saturating_sub(start));
        self.seekable = length.is_some_and(|ns| {
            ns > 0 && (ns < 60_000 * MS || ns / (1000 * MS) * 1000 < input.size as i64)
        });
        if !self.seekable {
            self.ends.clear();
        }
        Ok(())
    }

    /// Continue the search until the place is known. Behind it are earlier
    /// times of all these tracks.
    fn search(&self, input: Input<'_>, search: &mut Search, ids: &[u32], ticks: i64) -> Reads<u64> {
        // The windows overlap, as a packet can be cut at their ends.
        const STEP: u64 = CHUNK - 1024;
        search.high = search.high.min(input.size);
        while search.high - search.low > 2 * CHUNK {
            let middle = search.low + (search.high - search.low) / 2;
            let at = middle + search.ahead;
            if at >= search.high {
                (search.high, search.ahead) = (middle, 0);
                continue;
            }
            let data = input.get(at..input.size.min(at + CHUNK))?;
            let mut first = BTreeMap::new();
            for (id, raw) in stamps(&data).filter(|(id, _)| ids.contains(id)) {
                first.entry(id).or_insert(raw);
            }
            let latest = first
                .values()
                .filter_map(|&raw| self.since_start(raw))
                .max();
            match latest {
                None => {
                    search.ahead += STEP;
                    continue;
                }
                Some(time) if time <= ticks => search.low = middle,
                Some(_) => search.high = middle,
            }
            search.ahead = 0;
        }
        Ok(search.low)
    }

    /// The picture track that decides where a seek goes.
    fn picture(&self) -> Option<u32> {
        let video = |track: &Track| matches!(track.stream, AnyStream::Video(_));
        let known = self.known.iter();
        let mut found = known.filter(|(_, track)| track.as_ref().is_ok_and(video));
        found.next().map(|(&id, _)| id)
    }

    fn find_picture(&self, input: Input<'_>, id: u32, target: &mut Target) -> Reads<(i64, u64)> {
        let ticks = to_ticks(target.at)?;
        loop {
            let look = match &mut target.look {
                Some(look) => look,
                None => {
                    let place = self.search(input, &mut target.search, &[id], ticks)?;
                    target.look.insert(Look {
                        side: Side::new(&self.demuxer, place, ticks),
                        place,
                        width: 4 * CHUNK,
                        until: target.at,
                        first: None,
                        best: None,
                    })
                }
            };
            while let Some(event) = look.side.next(input)? {
                let Event::Packet(sample) = event else {
                    continue;
                };
                let AnyPacket::Video(p) = &sample.packet else {
                    continue;
                };
                let ns = |ticks| {
                    ns_of(Timestamp {
                        ticks,
                        time_base: p.stream.time_base,
                    })
                };
                if sample.track != id {
                    continue;
                }
                let pts = p.timing.pts.and_then(ns);
                let Some(dts) = p.timing.dts.and_then(ns).or(pts) else {
                    continue;
                };
                look.first.get_or_insert(dts);
                if dts > look.until {
                    break;
                }
                if let Some(pts) = pts.filter(|&t| t <= target.at && p.flags.random_access) {
                    look.best = Some(pts);
                }
            }
            if let Some(best) = look.best {
                return Ok((best, look.place));
            }
            if look.place == 0 {
                // Nothing is early enough, so take the first one.
                let first = self.feed.first.get(&id).copied();
                return Ok((first.unwrap_or(i64::MIN), 0));
            }
            // Go back in larger steps, up to where this one began.
            look.until = look.first.unwrap_or(look.until);
            look.first = None;
            look.place = look.place.saturating_sub(look.width);
            look.width *= 2;
            look.side = Side::new(&self.demuxer, look.place, ticks);
        }
    }

    fn find(&self, input: Input<'_>, target: &mut Target) -> Reads<(u64, BTreeMap<u32, Skip>)> {
        let mut skip = BTreeMap::new();
        let mut sound = target.at;
        let mut place = None;
        if let Some(id) = self.picture() {
            let (time, before) = match target.picture {
                Some(found) => found,
                None => {
                    let found = self.find_picture(input, id, target)?;
                    target.search = Search::default();
                    *target.picture.insert(found)
                }
            };
            sound = sound.min(time);
            place = Some(before);
            skip.insert(id, Skip::Picture(time));
        }
        let mut ids = Vec::new();
        let mut from = sound;
        for (&id, track) in &self.known {
            let Ok(track) = track else { continue };
            if let AnyStream::Video(_) = track.stream {
                // Others join where they can.
                skip.entry(id).or_insert(Skip::Picture(i64::MIN));
                continue;
            }
            let after = sound.saturating_sub(sound_before(track));
            skip.insert(id, Skip::Sound(after));
            from = from.min(after);
            ids.push(id);
        }
        if !ids.is_empty() {
            let ticks = to_ticks(from.saturating_sub(MARGIN))?;
            let before = self.search(input, &mut target.search, &ids, ticks)?;
            place = Some(place.map_or(before, |p| p.min(before)));
        }
        Ok((place.unwrap_or(0), skip))
    }

    fn resolve(&mut self, input: Input<'_>) -> Reads<()> {
        let Some(mut target) = self.target.take() else {
            return Ok(());
        };
        match self.find(input, &mut target) {
            Err(stop) => {
                self.target = Some(target);
                Err(stop)
            }
            Ok((place, skip)) => {
                self.demuxer = self.demuxer.branch(to_ticks(target.at)?);
                let tracks = self.known.values().flatten();
                let tracks = tracks.map(|track| Event::Track(track.clone()));
                self.audio.restart();
                self.feed.go(place, skip, tracks);
                Ok(())
            }
        }
    }
}

impl Default for Search {
    /// The whole file.
    fn default() -> Self {
        Self {
            low: 0,
            high: u64::MAX,
            ahead: 0,
        }
    }
}

/// ISO/IEC 13818-1, 2.6.18: the first language of the descriptor.
fn language(mut descriptors: &[u8]) -> Option<String> {
    while let Some((&[tag, size], rest)) = descriptors.split_first_chunk::<2>() {
        let (body, rest) = rest.split_at_checked(size.into())?;
        if tag == 0x0a {
            let code = str::from_utf8(body.get(..3)?).ok()?;
            let letters = code.bytes().all(|b| b.is_ascii_alphabetic());
            return (letters && code != "und").then(|| code.to_owned());
        }
        descriptors = rest;
    }
    None
}

impl Program {
    fn ready(&self, first: &BTreeMap<u32, i64>) -> bool {
        let found = |s: &super::Elementary| {
            matches!(s.codec, Codec::Unsupported) || first.contains_key(&s.info.pid.into())
        };
        self.have_map && self.streams.iter().all(found)
    }
}

impl Container for MpegTsFile {
    fn open(&mut self, input: Input<'_>) -> Reads<()> {
        self.feed.open(input, &mut self.demuxer, |demuxer, first| {
            demuxer.program.ready(first)
        })?;
        if !self.demuxer.program.have_map {
            let missing = Err(Error::Invalid("missing TS program map"));
            return Ok(self.feed.end.unwrap_or(missing).and(missing)?);
        }
        if self.known.is_empty() {
            // The first ones describe the start of the file.
            for event in self.feed.events() {
                let (id, track) = match event {
                    Event::Track(track) => (track.id, Ok(track.clone())),
                    &Event::Unsupported { track, reason } => (track, Err(reason)),
                    _ => continue,
                };
                self.known.entry(id).or_insert(track);
            }
        }
        self.read_tail(input)
    }

    fn info(&self) -> MediaInfo {
        let mut tracks = Vec::new();
        for stream in &self.demuxer.program.streams {
            let id = stream.info.pid.into();
            let description = match self.known.get(&id) {
                Some(Ok(track)) => Description::Known(track.clone()),
                Some(&Err(reason)) => Description::Unsupported(reason),
                None => Description::Pending,
            };
            let kind = match (&description, stream.info.stream_type) {
                (Description::Known(track), _) => match track.stream {
                    AnyStream::Video(_) => TrackKind::Video,
                    AnyStream::Audio(_) => TrackKind::Audio,
                },
                // MPEG-1, 2 and 4, H.264, H.265 and H.266.
                (_, 0x01 | 0x02 | 0x10 | 0x1b | 0x24 | 0x33) => TrackKind::Video,
                // MPEG-1 and 2, AAC, and AC-3 and E-AC-3 of ATSC.
                (_, 0x03 | 0x04 | 0x0f | 0x11 | 0x81 | 0x87) => TrackKind::Audio,
                _ => TrackKind::Other,
            };
            let mut track = TrackInfo::new(id, kind, description);
            track.language = language(&stream.info.descriptors);
            let span = self.feed.first.get(&id).map(|&start| Span {
                start,
                end: self.ends.get(&id).copied(),
            });
            track.set_span(span, nanoseconds(), Precision::Estimated);
            tracks.push(track);
        }
        let seek = match self.seekable {
            true => SeekState::Ready,
            false => SeekState::Unsupported,
        };
        MediaInfo::new(Format::MpegTs, seek, tracks)
    }

    fn next(&mut self, input: Input<'_>) -> Reads<Option<Event>> {
        self.resolve(input)?;
        let Self {
            feed,
            demuxer,
            audio,
            ..
        } = self;
        feed.next_with(input, demuxer, |demuxer, first, sample| {
            let mut streams = demuxer.program.streams.iter();
            let adts = |s: &super::Elementary| {
                u32::from(s.info.pid) == sample.track && matches!(s.codec, Codec::Aac(_))
            };
            let clock = match &sample.packet {
                AnyPacket::Audio(packet) if streams.any(adts) => Clock::of(&packet.stream),
                _ => return Ok(()),
            };
            audio.place(clock, first, ROUNDED, sample)
        })
    }

    fn rewind(&mut self) -> Result<()> {
        self.target = None;
        self.demuxer.reset();
        self.audio.restart();
        self.feed.go(0, BTreeMap::new(), std::iter::empty());
        Ok(())
    }

    fn seek(&mut self, time: Timestamp) -> Result<()> {
        self.target = Some(Target {
            at: ns_of(time).ok_or(TIME)?,
            search: Search::default(),
            look: None,
            picture: None,
        });
        Ok(())
    }

    fn scan(&mut self, _: Input<'_>) -> Reads<()> {
        Ok(())
    }
}

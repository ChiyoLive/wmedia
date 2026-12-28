//! What [MediaReader](super::super::MediaReader) needs of a Matroska file.
//! Its index are the Cues, mostly at the end. Without them the header of
//! each block tells where the key pictures are.
use super::{
    super::{
        feed::{Chunks, Feed, Skip},
        media::{
            Container, Description, Format, Input, MediaInfo, Precision, Reads, SeekState, Span,
            TrackInfo, TrackKind, ns_of,
        },
    },
    Error, Event, MAX_CONFIG, MAX_SAMPLE, MatroskaDemuxer, Result,
    audio::{Frames, Timeline},
    base,
    block::Block,
    ebml::{Header, children, signed, unsigned},
    reader::{BLOCK_GROUP, CLUSTER, CUE_POINT, CUES, SEEK_HEAD, SIMPLE_BLOCK, TIMESTAMP},
    track::{Clock, Entry},
};
use std::collections::BTreeMap;
use wmedia_core::{AnyPacket, AnyStream, Bytes, Timestamp};

const MAX_CUES: u64 = 64 << 20;
const SECOND: i64 = 1_000_000_000;

#[derive(Default)]
pub(in super::super) struct MatroskaFile {
    pub demuxer: MatroskaDemuxer,
    feed: Feed,
    audio: BTreeMap<u32, Timeline>,
    /// End of the last sample of each track, from a scan.
    ends: BTreeMap<u32, i64>,
    scan: Option<Scan>,
    scanned: bool,
}

impl Chunks for MatroskaDemuxer {
    fn push(&mut self, data: Bytes, emit: impl FnMut(Event)) -> Result<()> {
        self.push(data, emit)
    }

    fn finish(&mut self, emit: impl FnMut(Event)) -> Result<()> {
        self.finish(emit)
    }
}

#[derive(Default)]
struct Scan {
    at: u64,
    cluster: u64,
    timestamp: Option<u64>,
    group: Option<Group>,
    audio: BTreeMap<u32, Timeline>,
    /// Of each track: time and place of the last entry, and the last sample.
    entries: BTreeMap<u32, i64>,
    last: BTreeMap<u32, i64>,
}

#[derive(Default, Clone, Copy)]
struct Group {
    end: u64,
    head: Option<Head>,
    duration: Option<u64>,
    reference: bool,
    padding: i64,
}

/// The start of a block.
#[derive(Clone, Copy)]
struct Head {
    track: u32,
    ticks: i64,
    key: bool,
    length: Option<u64>,
    audio: Option<Frames>,
}

impl MatroskaDemuxer {
    fn scale(&self) -> u64 {
        self.scale.unwrap_or(1_000_000)
    }

    /// Time and place of the last cue at or before a time, both without
    /// CodecDelay.
    fn cue_before(&self, id: u32, entry: &Entry, at: i64) -> Option<(i64, u64)> {
        let ticks = (i128::from(at) + i128::from(entry.delay)) / i128::from(self.scale());
        let ticks = u64::try_from(ticks).ok()?;
        let cue = self.cues.range((id, 0)..=(id, ticks)).next_back()?;
        self.cue_time(entry, cue)
    }

    fn cue_time(&self, entry: &Entry, cue: (&(u32, u64), &u64)) -> Option<(i64, u64)> {
        let ns = i128::from(cue.0.1) * i128::from(self.scale()) - i128::from(entry.delay);
        Some((i64::try_from(ns).ok()?, *cue.1))
    }

    fn first_cue(&self, id: u32, entry: &Entry) -> Option<(i64, u64)> {
        let cue = self.cues.range((id, 0)..=(id, u64::MAX)).next()?;
        self.cue_time(entry, cue)
    }

    fn known(&self) -> impl Iterator<Item = (u32, &Entry)> {
        self.tracks
            .iter()
            .filter_map(|(&id, entry)| Some((id, entry.as_ref()?)))
    }
}

impl MatroskaFile {
    /// Read the Cues, if a SeekHead tells where they are.
    fn read_cues(&mut self, input: Input<'_>) -> Reads<()> {
        let demuxer = &mut self.demuxer;
        while demuxer.cues.is_empty() {
            let (at, id, max) = if let Some(at) = demuxer.places.cues {
                (at, CUES, MAX_CUES)
            } else if let Some(at) = demuxer.places.more {
                (at, SEEK_HEAD, MAX_CONFIG as u64)
            } else {
                break;
            };
            let left = input.size.saturating_sub(at);
            let mut body = None;
            if left > 0 {
                let head = input.ahead(at, left.min(12))?;
                if let Ok(header) = Header::parse(&head)
                    && let Some(size) = header.size
                    && header.id == id
                    && size <= max.min(left.saturating_sub(header.len as u64))
                {
                    let start = at + header.len as u64;
                    body = Some(input.get(start..start + size)?);
                }
            }
            let body = body.unwrap_or_default();
            if id == SEEK_HEAD {
                demuxer.places.more = None;
                demuxer.seek_head(&body, false);
                continue;
            }
            demuxer.places.cues = None;
            for child in children(&body) {
                let read = child.and_then(|(id, data)| match id {
                    CUE_POINT => demuxer.cue(data),
                    _ => Ok(()),
                });
                if read.is_err() {
                    // A damaged index is the same as none.
                    demuxer.cues.clear();
                    break;
                }
            }
        }
        demuxer.places.known = true;
        Ok(())
    }

    fn go(&mut self, place: Option<u64>, skip: BTreeMap<u32, Skip>) {
        let demuxer = &mut self.demuxer;
        for timeline in self.audio.values_mut() {
            timeline.restart();
        }
        if let Some(place) = place {
            demuxer.reader.seek(place);
            demuxer.finished = false;
        }
        let tracks = demuxer.known().map(|(_, e)| Event::Track(e.track.clone()));
        // Without a Cluster there is only the end.
        self.feed.go(place.unwrap_or(u64::MAX), skip, tracks);
    }

    fn walk(&mut self, input: Input<'_>) -> Reads<()> {
        let demuxer = &mut self.demuxer;
        let start = demuxer.reader.first_cluster;
        let scan = self.scan.get_or_insert_with(|| Scan {
            at: start.unwrap_or(u64::MAX),
            ..Scan::default()
        });
        let size = demuxer
            .reader
            .segment_end
            .unwrap_or(u64::MAX)
            .min(input.size);
        loop {
            if let Some(group) = scan.group
                && scan.at >= group.end
            {
                scan.group = None;
                if let Some(head) = group.head {
                    let length = group
                        .duration
                        .and_then(|n| n.checked_mul(demuxer.scale()))
                        .or(head.length);
                    let key = !group.reference;
                    let head = Head {
                        key,
                        length,
                        ..head
                    };
                    scan.block(head, group.padding, demuxer, &mut self.ends)?;
                }
            }
            if scan.at >= size {
                return Ok(());
            }
            let left = size - scan.at;
            let data = input.ahead(scan.at, left.min(12))?;
            let header = match Header::parse(&data) {
                // An interrupted recording.
                Err(Error::Truncated) => return Ok(()),
                header => header?,
            };
            let body = scan.at + header.len as u64;
            match (header.id, header.size) {
                (CLUSTER, _) => {
                    (scan.cluster, scan.timestamp) = (scan.at, None);
                    scan.at = body;
                    continue;
                }
                (_, None) => return Err(Error::Invalid("unknown element size").into()),
                (_, Some(n)) if n > size.saturating_sub(body) => return Ok(()),
                (BLOCK_GROUP, Some(n)) => {
                    scan.group = Some(Group {
                        end: body + n,
                        ..Group::default()
                    });
                    scan.at = body;
                    continue;
                }
                (TIMESTAMP, Some(n)) if n <= 8 => {
                    scan.timestamp = Some(unsigned(&input.get(body..body + n)?)?);
                }
                (0x9b, Some(n)) if n <= 8 => {
                    let length = unsigned(&input.get(body..body + n)?)?;
                    if let Some(group) = &mut scan.group {
                        group.duration = Some(length);
                    }
                }
                (0x75a2, Some(n)) if n <= 8 => {
                    if let Some(group) = &mut scan.group {
                        group.padding = signed(&input.get(body..body + n)?)?;
                    }
                }
                (0xfb, _) => {
                    if let Some(group) = &mut scan.group {
                        group.reference = true;
                    }
                }
                (id @ (SIMPLE_BLOCK | 0xa1), Some(n)) => {
                    // Enough for the lace count and the start of a packet.
                    let data = input.get(body..body + n.min(32))?;
                    let block = Block::read(&data, true)?;
                    let time = scan
                        .timestamp
                        .ok_or(Error::Invalid("missing Cluster Timestamp"))?;
                    if let Some(Some(entry)) = demuxer.tracks.get(&block.track) {
                        let laced = block.flags & 6 != 0;
                        let count = if laced {
                            1 + u64::from(*block.frames.first().ok_or(Error::Truncated)?)
                        } else {
                            1
                        };
                        let length = entry.duration.and_then(|n| n.checked_mul(count));
                        let audio = if laced && matches!(entry.clock, Clock::Opus) {
                            if n > MAX_SAMPLE as u64 {
                                return Err(Error::Limit("Matroska Block").into());
                            }
                            let data = input.get(body..body + n)?;
                            Block::read(&data, true)?.audio_frames(entry)?
                        } else {
                            block.audio_frames(entry)?
                        };
                        let head = Head {
                            track: block.track,
                            ticks: i64::try_from(time)
                                .ok()
                                .and_then(|t| t.checked_add(block.relative.into()))
                                .ok_or(super::TIME)?,
                            key: block.key,
                            length,
                            audio,
                        };
                        match &mut scan.group {
                            Some(group) if id != SIMPLE_BLOCK => group.head = Some(head),
                            _ => scan.block(head, 0, demuxer, &mut self.ends)?,
                        }
                    }
                }
                _ => {}
            }
            scan.at = body + header.size.unwrap_or(0);
        }
    }
}

impl Scan {
    fn block(
        &mut self,
        head: Head,
        padding: i64,
        demuxer: &mut MatroskaDemuxer,
        ends: &mut BTreeMap<u32, i64>,
    ) -> Result<()> {
        let scale = demuxer.scale();
        let Some(Some(entry)) = demuxer.tracks.get(&head.track) else {
            return Ok(());
        };
        let time = i128::from(head.ticks) * i128::from(scale) - i128::from(entry.delay);
        let time = i64::try_from(time).map_err(|_| super::TIME)?;
        let (time, duration) = if let Some(frames) = head.audio {
            let (at, len) = self
                .audio
                .entry(head.track)
                .or_default()
                .align(frames, time, scale, time)?;
            (at, Some(len))
        } else {
            (time, head.length)
        };
        let duration = duration.map(|len| len.saturating_sub(padding.max(0) as u64));
        let before = self.last.insert(head.track, time);
        // Without any other information it is as long as the one before.
        let length = (duration.and_then(|n| i64::try_from(n).ok()))
            .or_else(|| Some(time.saturating_sub(before?).max(0)))
            .unwrap_or(0);
        let end = ends.entry(head.track).or_insert(i64::MIN);
        *end = (*end).max(time.saturating_add(length));

        // About one place for each second of sound will do.
        let video = matches!(entry.track.stream, AnyStream::Video(_));
        let last = self.entries.get(&head.track);
        let near = last.is_some_and(|&t| !video && time.saturating_sub(t) < SECOND);
        if head.key && !near {
            self.entries.insert(head.track, time);
            let ticks = head.ticks.max(0) as u64;
            demuxer.add_cue(head.track, ticks, self.cluster)?;
        }
        Ok(())
    }
}

/// Pictures per second. The time of one is rounded in the file.
pub(in super::super) fn frame_rate(ns: u64) -> Option<(u32, u32)> {
    let close = |n: u64, d: u64| (SECOND as u64 * d / n).abs_diff(ns) <= 1;
    let whole = (SECOND as u64 + ns / 2).checked_div(ns)?;
    if whole > 0 && close(whole, 1) {
        return Some((u32::try_from(whole).ok()?, 1));
    }
    if whole > 0 && close(whole * 1000, 1001) {
        return Some((u32::try_from(whole * 1000).ok()?, 1001));
    }
    let (mut a, mut b) = (SECOND as u64, ns);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    Some(((SECOND as u64 / a) as u32, u32::try_from(ns / a).ok()?))
}

impl Container for MatroskaFile {
    fn open(&mut self, input: Input<'_>) -> Reads<()> {
        self.demuxer.file_audio = true;
        self.feed.open(input, &mut self.demuxer, |demuxer, first| {
            !demuxer.tracks.is_empty() && demuxer.known().all(|(id, _)| first.contains_key(&id))
        })?;
        if let Some(Err(e)) = self.feed.end
            && self.demuxer.tracks.is_empty()
        {
            return Err(e.into());
        }
        let mut padding = BTreeMap::new();
        for event in self.feed.events() {
            if let Event::Packet(sample) = event {
                padding
                    .entry(sample.track)
                    .or_insert(sample.discard_padding_ns);
            }
        }
        for (&id, entry) in &mut self.demuxer.tracks {
            if let Some(entry) = entry
                && !matches!(entry.clock, Clock::Unknown)
            {
                let pad = padding.get(&id).copied().unwrap_or_default();
                let start = self
                    .feed
                    .first
                    .get(&id)
                    .map_or(0, |&t| entry.audio_start(t, pad));
                entry.track.presentation = Some(start..i64::MAX);
            }
        }
        self.read_cues(input)
    }

    fn info(&self) -> MediaInfo {
        let demuxer = &self.demuxer;
        let mut tracks = Vec::new();
        for (&id, details) in &demuxer.details {
            let known = demuxer.tracks.get(&id).and_then(|t| t.as_ref());
            let description = match (known, details.reason) {
                (Some(entry), _) => Description::Known(entry.track.clone()),
                (None, reason) => {
                    Description::Unsupported(reason.unwrap_or("Matroska representation"))
                }
            };
            let kind = match details.kind {
                1 => TrackKind::Video,
                2 => TrackKind::Audio,
                _ => TrackKind::Other,
            };
            let mut track = TrackInfo::new(id, kind, description);
            track.name = details.name.clone();
            track.language = details.language.clone();
            track.enabled = Some(details.enabled);
            track.default = Some(details.default);
            if kind == TrackKind::Video {
                track.rotation = details.rotation;
                track.frame_rate = details.duration.and_then(frame_rate);
            }
            // What comes before zero is only for the decoder.
            let span = self.feed.first.get(&id).map(|&start| Span {
                start: known
                    .and_then(|e| e.track.presentation.as_ref())
                    .map_or(start.max(0), |range| range.start),
                end: self.ends.get(&id).copied(),
            });
            track.set_span(span, base(), Precision::Exact);
            tracks.push(track);
        }
        let mut ids = demuxer.known().map(|(id, _)| id).peekable();
        let seek = if ids.peek().is_none() {
            SeekState::Unsupported
        } else if self.scanned || ids.any(|id| demuxer.cues.keys().any(|cue| cue.0 == id)) {
            SeekState::Ready
        } else {
            SeekState::NeedsScan
        };
        let mut info = MediaInfo::new(Format::Matroska, seek, tracks);
        let length = demuxer.length.map(|t| t * demuxer.scale() as f64);
        if let Some(end) = length.filter(|_| info.duration.is_none()) {
            // It counts from zero, or in some files from the first sample.
            let start = info.start.map_or(0, |t| t.ticks);
            let end = end.min(i64::MAX as f64).round() as i64;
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
        let mut event = self.feed.next(input, &mut self.demuxer)?;
        match &mut event {
            Some(Event::Track(track)) => {
                // Announcements buffered during open predate the first packet.
                if let Some(Some(entry)) = self.demuxer.tracks.get(&track.id) {
                    track.presentation = entry.track.presentation.clone();
                }
            }
            Some(Event::Packet(sample)) => {
                if let AnyPacket::Audio(packet) = &mut sample.packet
                    && let Some(Some(entry)) = self.demuxer.tracks.get(&sample.track)
                    && let Some(pts) = packet.timing.pts
                    && let Some(frames) = entry.clock.frames(&packet.data)
                {
                    let first = *self.feed.first.get(&sample.track).unwrap_or(&pts);
                    let scale = self.demuxer.scale();
                    let (at, len) = self
                        .audio
                        .entry(sample.track)
                        .or_default()
                        .align(frames, first, scale, pts)?;
                    packet.timing.pts = Some(at);
                    packet.timing.dts = Some(at);
                    packet.timing.duration = Some(len);
                }
            }
            _ => {}
        }
        Ok(event)
    }

    fn rewind(&mut self) -> Result<()> {
        self.go(self.demuxer.reader.first_cluster, BTreeMap::new());
        Ok(())
    }

    fn seek(&mut self, time: Timestamp) -> Result<()> {
        let at = ns_of(time).ok_or(super::TIME)?;
        let demuxer = &self.demuxer;
        let first = demuxer.reader.first_cluster;
        let mut place = None;
        let mut skip = BTreeMap::new();
        // Pictures decide where the sound starts.
        let mut sound = at;
        for (id, entry) in demuxer.known() {
            if !matches!(entry.track.stream, AnyStream::Video(_)) {
                continue;
            }
            let cue = demuxer
                .cue_before(id, entry, at)
                .or_else(|| demuxer.first_cue(id, entry));
            if let Some((time, cluster)) = cue {
                sound = sound.min(time);
                place = Some(place.map_or(cluster, |p: u64| p.min(cluster)));
            }
            // Without a cue it joins where the others are.
            let from = cue.map_or(i64::MIN, |(time, _)| time);
            skip.insert(id, Skip::Picture(from));
        }
        for (id, entry) in demuxer.known() {
            if !matches!(entry.track.stream, AnyStream::Audio(_)) {
                continue;
            }
            let from = sound.saturating_sub(entry.history(demuxer.scale()));
            let cues = demuxer
                .known()
                .filter_map(|(id, entry)| demuxer.cue_before(id, entry, from));
            let cluster = cues.map(|(_, place)| place).max().or(first);
            place = match (place, cluster) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            skip.insert(id, Skip::Sound(from));
        }
        self.go(place.or(first), skip);
        Ok(())
    }

    fn scan(&mut self, input: Input<'_>) -> Reads<()> {
        self.walk(input)?;
        if let Some(scan) = self.scan.take() {
            self.audio = scan.audio;
        }
        self.scanned = true;
        self.rewind()?;
        Ok(())
    }
}

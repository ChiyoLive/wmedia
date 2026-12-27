//! What [MediaReader](super::super::MediaReader) needs of an MP4. The places
//! to seek to in a fragmented file are in an `mfra` box at its end, in a
//! `sidx` box at its start, or found by reading the header of each fragment.
use super::{
    super::media::{
        CodecTag, Container, Description, Format, Input, MediaInfo, Precision, Reads, SeekState,
        Span, Stop, TrackInfo, TrackKind, nanoseconds, ns_of, sound_before,
    },
    Error, Event, MAX_FRAGMENT, MAX_SAMPLES, Mp4Demuxer, Result, TIME,
    boxes::{Cursor, Header, atoms, find},
    fragment,
    movie::{Index, Movie, Wait},
    tables::Walk,
};
use wmedia_core::{AnyStream, Bytes, Rounding, TimeBase, Timestamp};

/// Boxes to look at for the first time of each track.
const FIRST_BOXES: usize = 256;

/// What is known about the fragments of a file.
#[derive(Default)]
pub(super) struct Fragments {
    stage: Stage,
    /// Reads fragments without disturbing those that are played.
    reader: Option<Movie>,
    at: u64,
    boxes: usize,
    /// One for each track of the movie.
    tracks: Vec<Places>,
    /// End of what a `sidx` before the first fragment describes.
    described: Option<u64>,
    /// Size of the index at the end.
    tail: u64,
    /// All fragments have been read.
    complete: bool,
    target: Option<Target>,
}

/// A seek whose pictures have not all been found.
struct Target {
    time: Timestamp,
    /// The picture of each track, as far as they are known.
    keys: Vec<Option<Key>>,
    /// Entry to look at for the next one.
    entry: Option<usize>,
}

/// A picture to start with.
struct Key {
    pts: i64,
    /// Start of its fragment. Zero is the start of the file.
    place: u64,
    /// Position in the moov, if it is there.
    walk: Option<Walk>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Stage {
    #[default]
    Tail,
    Table(u64),
    First,
    Last,
    Done,
    Scan,
}

/// Times are in ticks of the track, with its edit applied.
#[derive(Default)]
struct Places {
    /// Time of a random access sample and the start of its fragment.
    entries: Vec<(i64, u64)>,
    /// The same for the fragments that have been read.
    seen: Vec<(i64, u64)>,
    first: Option<i64>,
    end: Option<i64>,
    /// Duration of the first sample.
    step: Option<u32>,
}

impl Places {
    /// The last entry at or before a time.
    fn before(&self, time: i64) -> Option<usize> {
        self.entries.partition_point(|e| e.0 <= time).checked_sub(1)
    }
}

fn ticks(ns: i64, base: TimeBase) -> Result<i64> {
    nanoseconds().rescale(ns, base, Rounding::Floor).ok_or(TIME)
}

impl Fragments {
    /// Read boxes until the end or until `done`.
    fn walk(&mut self, input: Input<'_>, done: impl Fn(&Self) -> bool) -> Reads<()> {
        while self.at < input.size && !done(self) {
            let left = input.size - self.at;
            let head = input.ahead(self.at, left.min(16))?;
            let header = match Header::read(&head, left) {
                // An interrupted recording ends in the middle of a box.
                Err(Error::Truncated) => {
                    self.at = input.size;
                    break;
                }
                header => header?,
            };
            let body = self.at + header.width..self.at + header.size;
            match &header.kind {
                b"moof" => {
                    if body.end - body.start > MAX_FRAGMENT {
                        return Err(Error::Limit("MP4 fragment index").into());
                    }
                    let bytes = input.get(body)?;
                    self.fragment(&bytes, input.size)?;
                }
                b"sidx"
                    if self.tracks.iter().all(|t| t.first.is_none())
                        && body.end - body.start <= MAX_FRAGMENT =>
                {
                    let end = body.end;
                    let bytes = input.get(body)?;
                    // An index that cannot be used is no damage.
                    let _ = self.segment_index(&bytes, end);
                }
                _ => {}
            }
            self.at += header.size;
            self.boxes += 1;
        }
        Ok(())
    }

    fn fragment(&mut self, data: &Bytes, size: u64) -> Result<()> {
        let Some(movie) = &mut self.reader else {
            return Ok(());
        };
        fragment::read(movie, data, self.at, size.min(MAX_SAMPLES as u64) as usize)?;
        for (track, places) in movie.tracks.iter().zip(&mut self.tracks) {
            let Some(first) = track.samples.first() else {
                continue;
            };
            places.step.get_or_insert(first.duration);
            for s in &track.samples {
                let end = s.pts.checked_add(s.duration.into()).ok_or(TIME)?;
                places.first = Some(places.first.map_or(s.pts, |t| t.min(s.pts)));
                places.end = Some(places.end.map_or(end, |t| t.max(end)));
            }
            // About one place for each second of sound will do.
            let sync = track.samples.iter().find(|s| s.sync).map(|s| s.pts);
            let wanted = |t: &i64| {
                let gap = if track.video {
                    1
                } else {
                    track.base.ratio().1.into()
                };
                (places.seen.last()).is_none_or(|last| t.saturating_sub(last.0) >= gap)
            };
            if let Some(time) = sync.filter(wanted) {
                places.seen.push((time, self.at));
            }
        }
        Ok(())
    }

    /// ISO/IEC 14496-12, 8.16.3.
    fn segment_index(&mut self, data: &[u8], end: u64) -> Result<()> {
        let mut r = Cursor(data);
        let (version, _) = r.full(1)?;
        let id = r.word()?;
        let base = TimeBase::new(1, r.word()?).ok_or(Error::Invalid("sidx timescale"))?;
        let (mut time, offset) = (r.time(version)?, r.time(version)?);
        let mut place = end.checked_add(offset).ok_or(TIME)?;
        r.short()?;
        let count = r.short()?;
        let Some(movie) = &self.reader else {
            return Ok(());
        };
        let Some(i) = movie.tracks.iter().position(|t| t.id == id) else {
            return Ok(());
        };
        let track = &movie.tracks[i];
        let tick = |time: u64| {
            let time = i64::try_from(time).map_err(|_| TIME)?;
            let time = base.rescale(time, track.base, Rounding::Nearest);
            time.and_then(|t| t.checked_add(track.shift)).ok_or(TIME)
        };
        let mut entries = Vec::with_capacity(count.into());
        for _ in 0..count {
            let size = r.word()?;
            if size >> 31 != 0 {
                return Err(Error::Unsupported("sidx of further indexes"));
            }
            entries.push((tick(time)?, place));
            place = place.checked_add(size.into()).ok_or(TIME)?;
            time = time.checked_add(r.word()?.into()).ok_or(TIME)?;
            r.word()?;
        }
        if self.tracks[i].entries.is_empty() {
            self.tracks[i].entries = entries;
            self.tracks[i].end = Some(tick(time)?);
            self.described = self.described.max(Some(place));
        }
        Ok(())
    }

    /// ISO/IEC 14496-12, 8.8.9 to 8.8.11. `end` is where the index starts.
    fn random_access(&mut self, data: &[u8], end: u64) -> Result<()> {
        let mfra = find(data, b"mfra")?.ok_or(Error::Invalid("mfra"))?;
        let Some(movie) = &self.reader else {
            return Ok(());
        };
        let mut found: Vec<Vec<(i64, u64)>> = vec![Vec::new(); self.tracks.len()];
        for atom in atoms(mfra) {
            let atom = atom?;
            if &atom.kind != b"tfra" {
                continue;
            }
            let mut r = Cursor(atom.body);
            let (version, _) = r.full(1)?;
            let id = r.word()?;
            let sizes = r.word()?;
            let numbers = 3 + (sizes >> 4 & 3) + (sizes >> 2 & 3) + (sizes & 3);
            let width = numbers as usize + if version == 1 { 16 } else { 8 };
            let count = r.count(width)?;
            let Some(i) = movie.tracks.iter().position(|t| t.id == id) else {
                continue;
            };
            let entries = &mut found[i];
            for _ in 0..count {
                let (time, place) = (r.time(version)?, r.time(version)?);
                r.bytes(numbers as usize)?;
                let time = i64::try_from(time).map_err(|_| TIME)?;
                let time = time.checked_add(movie.tracks[i].shift).ok_or(TIME)?;
                let ordered = entries.last().is_none_or(|e| e.0 <= time && e.1 <= place);
                if place >= end || !ordered {
                    return Err(Error::Invalid("tfra entry"));
                }
                entries.push((time, place));
            }
        }
        for (places, entries) in self.tracks.iter_mut().zip(found) {
            places.entries = entries;
        }
        Ok(())
    }

    fn use_seen(&mut self) {
        for places in &mut self.tracks {
            places.entries = std::mem::take(&mut places.seen);
        }
    }

    fn has_index(&self) -> bool {
        self.tracks.iter().any(|t| !t.entries.is_empty())
    }
}

impl Mp4Demuxer {
    /// Find the index of a fragmented file, and its start and end.
    fn look_up(&mut self, input: Input<'_>) -> Reads<()> {
        let Some(movie) = &self.movie else {
            return Ok(());
        };
        let f = &mut self.fragments;
        if f.reader.is_none() {
            // Only parts of the movie that share its bytes are copied.
            let mut reader = movie.clone();
            f.at = self.scan;
            f.tracks = Vec::new();
            for track in &mut reader.tracks {
                let span = track.span()?;
                f.tracks.push(Places {
                    first: span.map(|s| s.start),
                    end: span.and_then(|s| s.end),
                    ..Places::default()
                });
                track.leave_tables();
            }
            f.reader = Some(reader);
        }
        let start = f.at;
        loop {
            f.stage = match f.stage {
                Stage::Tail => {
                    let mut next = Stage::First;
                    if input.size - start >= 32 {
                        let mfro = input.get(input.size - 16..input.size)?;
                        let mut r = Cursor(&mfro);
                        if r.take()? == *b"\0\0\0\x10mfro" {
                            r.word()?;
                            let size = u64::from(r.word()?);
                            if (24..=MAX_FRAGMENT.min(input.size - start)).contains(&size) {
                                next = Stage::Table(input.size - size);
                            }
                        }
                    }
                    next
                }
                Stage::Table(at) => {
                    let data = input.get(at..input.size)?;
                    // A damaged index is the same as none.
                    if f.random_access(&data, at).is_ok() {
                        f.tail = input.size - at;
                    }
                    Stage::First
                }
                Stage::First => {
                    f.walk(input, |f| {
                        let known = |(t, p): (&Index, &Places)| !t.enabled || p.first.is_some();
                        f.boxes >= FIRST_BOXES
                            || (f.reader.iter()).all(|m| m.tracks.iter().zip(&f.tracks).all(known))
                    })?;
                    f.complete = f.at == input.size;
                    let whole = f.described.is_some_and(|end| end + f.tail >= input.size);
                    if f.tail == 0 && !whole && f.described.is_some() {
                        // It is about the first segment only.
                        for places in &mut f.tracks {
                            places.entries.clear();
                        }
                    }
                    if f.complete && !f.has_index() {
                        f.use_seen();
                    }
                    for places in &mut f.tracks {
                        let first = places.entries.first().map(|e| e.0);
                        places.first = places.first.or(first);
                        if !f.complete && !whole {
                            // So far only that of the first fragments.
                            places.end = None;
                        }
                    }
                    let last = f.tracks.iter().filter_map(|t| Some(t.entries.last()?.1));
                    match last.max() {
                        Some(last) if movie.length.is_none() && !whole && !f.complete => {
                            f.at = f.at.max(last);
                            Stage::Last
                        }
                        _ => Stage::Done,
                    }
                }
                Stage::Last => {
                    match f.walk(input, |_| false) {
                        Err(Stop::Fail(_)) => {
                            // The last place is no fragment, or the file is
                            // damaged after it. Do not trust the index.
                            for places in &mut f.tracks {
                                places.entries.clear();
                                places.end = None;
                            }
                        }
                        other => other?,
                    }
                    Stage::Done
                }
                Stage::Done | Stage::Scan => return Ok(()),
            };
        }
    }

    /// Look for the pictures to start with. The time in an index can be that
    /// of decoding, so read the fragment before anything is delivered.
    pub(super) fn resolve(&mut self, input: Input<'_>) -> Reads<()> {
        let Some(movie) = &self.movie else {
            return Ok(());
        };
        let f = &mut self.fragments;
        let (Some(target), Some(reader)) = (&mut f.target, &mut f.reader) else {
            return Ok(());
        };
        let time = target.time;
        let at = ns_of(time).ok_or(TIME)?;
        while let Some(track) = movie.tracks.get(target.keys.len()) {
            let i = target.keys.len();
            if !track.enabled || !track.video {
                target.keys.push(None);
                continue;
            }
            let ticks_at = ticks(at, track.base)?;
            let entry = target.entry.or_else(|| f.tracks[i].before(ticks_at));
            let Some(entry) = entry else {
                let found = track.key_in_moov(time)?;
                let pts = found.as_ref().map_or(i64::MIN, |(_, pts)| *pts);
                target.keys.push(Some(Key {
                    pts,
                    place: 0,
                    walk: found.map(|(walk, _)| walk),
                }));
                continue;
            };
            target.entry = Some(entry);
            let place = f.tracks[i].entries[entry].1;
            let left = input.size - place;
            let head = input.ahead(place, left.min(16))?;
            let header = Header::read(&head, left)?;
            let body = place + header.width..place + header.size;
            if &header.kind != b"moof" {
                return Err(Error::Invalid("MP4 fragment index").into());
            }
            if body.end - body.start > MAX_FRAGMENT {
                return Err(Error::Limit("MP4 fragment index").into());
            }
            let bytes = input.get(body)?;
            fragment::read(
                reader,
                &bytes,
                place,
                input.size.min(MAX_SAMPLES as u64) as usize,
            )?;
            let samples = &reader.tracks[i].samples;
            let good = samples.iter().rfind(|s| s.sync && s.pts <= ticks_at);
            if good.is_none() && entry > 0 {
                target.entry = Some(entry - 1);
                continue;
            }
            let first = good.or_else(|| samples.iter().find(|s| s.sync));
            let pts = first.map_or(i64::MIN, |s| s.pts);
            target.keys.push(Some(Key {
                pts,
                place,
                walk: None,
            }));
            target.entry = None;
        }
        let keys = std::mem::take(&mut target.keys);
        self.jump(at, keys)?;
        Ok(())
    }

    /// Go to these pictures and to the sound for them.
    fn jump(&mut self, at: i64, keys: Vec<Option<Key>>) -> Result<()> {
        let Some(movie) = &self.movie else {
            return Ok(());
        };
        let tracks = &self.fragments.tracks;
        // Pictures decide where the sound starts.
        let mut sound = at;
        let mut start = u64::MAX;
        for (key, track) in keys.iter().zip(&movie.tracks) {
            let Some(key) = key else { continue };
            let time = Timestamp {
                ticks: key.pts,
                time_base: track.base,
            };
            sound = sound.min(ns_of(time).unwrap_or(i64::MIN));
            start = start.min(key.place);
        }
        // A track without entries of its own uses those of another one.
        let other = tracks.iter().position(|t| !t.entries.is_empty());
        let mut waits = vec![None; keys.len()];
        for (i, track) in movie.tracks.iter().enumerate() {
            if !track.enabled || track.video {
                continue;
            }
            if track.needs_history() {
                start = 0;
                continue;
            }
            let before = (track.descriptions.iter().flatten())
                .map(sound_before)
                .max()
                .unwrap_or(0);
            let from = sound.saturating_sub(before);
            let list = if tracks[i].entries.is_empty() {
                other.unwrap_or(i)
            } else {
                i
            };
            let index = match ticks(from, movie.tracks[list].base) {
                Ok(from) => tracks[list].before(from),
                Err(_) => None,
            };
            start = start.min(index.map_or(0, |n| tracks[list].entries[n].1));
            waits[i] = Some(Wait::Sound {
                after: ticks(from, track.base).unwrap_or(i64::MIN),
            });
        }
        self.go(if start == u64::MAX { 0 } else { start })?;
        let Some(movie) = &mut self.movie else {
            return Ok(());
        };
        for ((track, wait), key) in movie.tracks.iter_mut().zip(waits).zip(keys) {
            track.wait = wait;
            if let Some(Key { pts, place, walk }) = key {
                if walk.is_some() {
                    track.walk = walk;
                } else {
                    track.wait = Some(Wait::Key { place, pts });
                }
            }
        }
        Ok(())
    }

    /// Continue reading boxes at a place, or at the start with zero.
    fn go(&mut self, place: u64) -> Result<()> {
        self.fragments.target = None;
        self.pending = None;
        self.media.clear();
        self.scan = place;
        if let Some(movie) = &mut self.movie {
            movie.announcing = 0;
            for track in &mut movie.tracks {
                track.restart(place == 0)?;
            }
        }
        Ok(())
    }
}

impl Container for Mp4Demuxer {
    fn open(&mut self, input: Input<'_>) -> Reads<()> {
        while self.movie.is_none() {
            if self.scan == input.size {
                return Err(Error::Invalid("missing moov").into());
            }
            self.next_box(input, false)?;
        }
        if self.movie.as_ref().is_some_and(|m| m.fragmented) {
            self.look_up(input)?;
        }
        Ok(())
    }

    fn info(&self) -> MediaInfo {
        let Some(movie) = &self.movie else {
            return MediaInfo::new(Format::Mp4, SeekState::Unsupported, Vec::new());
        };
        let f = &self.fragments;
        let mut tracks = Vec::new();
        for (i, index) in movie.tracks.iter().enumerate() {
            let known = (index.descriptions.iter().flatten()).next();
            let description = match (known, index.descriptions.first()) {
                (Some(track), _) => Description::Known(track.clone()),
                (None, Some(Err(reason))) => Description::Unsupported(reason),
                _ => Description::Unsupported("missing MP4 sample description"),
            };
            let kind = match (known.map(|t| &t.stream), index.details.sound) {
                (Some(AnyStream::Video(_)), _) => TrackKind::Video,
                (Some(AnyStream::Audio(_)), _) | (None, true) => TrackKind::Audio,
                (None, false) if index.video => TrackKind::Video,
                _ => TrackKind::Other,
            };
            let mut track = TrackInfo::new(index.id, kind, description);
            track.codec_tag = index.first_entry.map(CodecTag::Mp4);
            let details = &index.details;
            track.name = details.name.clone();
            track.language = details.language.clone();
            track.enabled = Some(details.enabled);
            track.group = (details.group != 0).then_some(details.group);
            if kind == TrackKind::Video {
                track.rotation = details.rotation;
            }
            let places = f.tracks.get(i);
            let samples = match places {
                Some(p) => p.first.map(|start| Span { start, end: p.end }),
                None => index.span().ok().flatten(),
            };
            let valid = known.and_then(|t| t.presentation.clone()).map(|r| Span {
                start: r.start,
                end: Some(r.end),
            });
            let declared = f.described.is_some() && !f.complete;
            let precision = if declared {
                Precision::Declared
            } else {
                Precision::Exact
            };
            // An edit expressed in the movie clock can round past the last
            // audio unit. Keep the edit on Track, report only covered time.
            let span = match (valid, samples) {
                (Some(edit), Some(raw)) if !movie.fragmented && kind == TrackKind::Audio => {
                    let start = edit.start.max(raw.start);
                    let end = edit.end.zip(raw.end).map(|(a, b)| a.min(b).max(start));
                    Some(Span { start, end })
                }
                _ => valid.or(samples),
            };
            track.set_span(span, index.base, precision);
            if kind == TrackKind::Video {
                track.frame_rate = index.frame_rate(places.and_then(|p| p.step));
            }
            tracks.push(track);
        }
        let enabled = movie.tracks.iter().any(|t| t.enabled);
        if !movie.fragmented {
            let seek = if enabled {
                SeekState::Ready
            } else {
                SeekState::Unsupported
            };
            return MediaInfo::new(Format::Mp4, seek, tracks);
        }
        let seek = if !enabled || f.reader.as_ref().is_some_and(|m| m.untimed) {
            SeekState::Unsupported
        } else if f.has_index() {
            SeekState::Ready
        } else {
            SeekState::NeedsScan
        };
        let mut info = MediaInfo::new(Format::FragmentedMp4, seek, tracks);
        if let Some(length) = movie.length.filter(|_| info.duration.is_none()) {
            let end = ns_of(length).unwrap_or(i64::MAX);
            let start = info.start.map_or(0, |t| t.ticks);
            // Some files count from their first sample.
            let end = if end > start {
                end
            } else {
                start.saturating_add(end)
            };
            info.set_end(end, Precision::Declared);
        }
        info
    }

    fn next(&mut self, input: Input<'_>) -> Reads<Option<Event>> {
        self.step(input)
    }

    fn rewind(&mut self) -> Result<()> {
        match &mut self.movie {
            Some(movie) if !movie.fragmented => {
                movie.announcing = 0;
                (movie.tracks.iter_mut()).try_for_each(|t| t.restart(true))
            }
            _ => self.go(0),
        }
    }

    fn seek(&mut self, time: Timestamp) -> Result<()> {
        match &mut self.movie {
            Some(movie) if !movie.fragmented => movie.seek(time),
            _ => {
                self.fragments.target = Some(Target {
                    time,
                    keys: Vec::new(),
                    entry: None,
                });
                Ok(())
            }
        }
    }

    fn scan(&mut self, input: Input<'_>) -> Reads<()> {
        let Some(movie) = &self.movie else {
            return Ok(());
        };
        let f = &mut self.fragments;
        if f.stage != Stage::Scan {
            *f = Fragments {
                stage: Stage::Tail,
                ..Fragments::default()
            };
            let mut reader = movie.clone();
            for track in &mut reader.tracks {
                let span = track.span()?;
                f.tracks.push(Places {
                    first: span.map(|s| s.start),
                    end: span.and_then(|s| s.end),
                    ..Places::default()
                });
                track.restart(true)?;
                track.leave_tables();
            }
            f.reader = Some(reader);
            f.at = self.moov_end;
            f.stage = Stage::Scan;
        }
        f.walk(input, |_| false)?;
        f.complete = true;
        f.use_seen();
        self.go(0)?;
        Ok(())
    }
}

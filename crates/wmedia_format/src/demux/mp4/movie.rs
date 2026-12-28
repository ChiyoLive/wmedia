// Adapted from mp4-rust 0.14.0, src/track.rs and
// src/mp4box/{mvhd,tkhd,mdhd,hdlr,elst,stsd}.rs (MIT).
// See LICENSE-mp4-rust. Keep signed track clocks, apply simple edits and
// expose unsupported tracks independently of the remaining movie.
use super::{
    super::media::{Span, nanoseconds, sound_before},
    Error, Event, MAX_TRACKS, Result, TIME, Track,
    boxes::{Cursor, atoms, find, require},
    entry::Mappings,
    fragment::Defaults,
    tables::{Tables, Walk},
};
use std::ops::Range;
use wmedia_core::{Bytes, Rounding, TimeBase, Timestamp};

const MAX_DESCRIPTIONS: usize = u8::MAX as usize + 1;

// Position and timing are in decode order. No sample payload is retained.
#[derive(Clone, Copy)]
pub(super) struct SampleRef {
    pub offset: u64,
    pub dts: i64,
    pub pts: i64,
    pub size: u32,
    pub duration: u32,
    pub description: u8,
    pub sync: bool,
}

impl SampleRef {
    pub fn end(self) -> Result<u64> {
        if self.size as usize > super::MAX_SAMPLE {
            return Err(Error::Limit("MP4 sample"));
        }
        self.offset
            .checked_add(self.size.into())
            .ok_or(Error::Invalid("MP4 sample offset"))
    }
}

type Description = std::result::Result<Track, &'static str>;

/// What a fragmented file leaves out after a seek, in ticks.
#[derive(Clone, Copy)]
pub(super) enum Wait {
    /// All before the sync sample at `pts` in the fragment at `place`.
    Key { place: u64, pts: i64 },
    /// Samples that start at or before this time.
    Sound { after: i64 },
}

/// Fields for the user.
#[derive(Clone, Default)]
pub(super) struct Details {
    pub name: Option<String>,
    pub language: Option<String>,
    pub enabled: bool,
    pub group: u16,
    pub rotation: Option<u16>,
    pub sound: bool,
}

#[derive(Clone)]
pub(super) struct Index {
    pub id: u32,
    pub shift: i64,
    pub next_dts: i64,
    pub defaults: Option<Defaults>,
    /// Index in the moov, and the position there unless a fragment is read.
    tables: Option<Tables>,
    pub walk: Option<Walk>,
    /// Samples of the current fragment and the next of them.
    pub samples: Vec<SampleRef>,
    pub at: usize,
    pending: Option<SampleRef>,
    pub selected: u8,
    pub descriptions: Vec<Description>,
    pub first_entry: Option<[u8; 4]>,
    pub enabled: bool,
    pub video: bool,
    pub base: TimeBase,
    pub details: Details,
    pub wait: Option<Wait>,
}

impl Index {
    pub fn announce(&mut self, description: u8) -> Result<Event> {
        self.selected = description;
        match self.descriptions.get(description as usize) {
            Some(Ok(track)) => Ok(Event::Track(track.clone())),
            Some(Err(reason)) => Ok(Event::Unsupported {
                track: self.id,
                reason,
            }),
            None => Err(Error::Invalid("MP4 description index")),
        }
    }

    /// The next sample, until [Self::advance].
    pub fn peek(&mut self) -> Result<Option<SampleRef>> {
        if self.pending.is_none() {
            self.pending = if let (Some(walk), Some(tables)) = (&mut self.walk, &self.tables) {
                loop {
                    match (walk.next(tables, self.shift)?, self.wait) {
                        (Some(_), Some(Wait::Key { .. })) => {}
                        (Some(s), Some(Wait::Sound { after })) if s.pts <= after => {}
                        (sample, wait) => {
                            if sample.is_some() && wait.is_some() {
                                self.wait = None;
                            }
                            break sample;
                        }
                    }
                }
            } else {
                let sample = self.samples.get(self.at).copied();
                self.at += usize::from(sample.is_some());
                sample
            };
        }
        Ok(self.pending)
    }

    pub fn advance(&mut self) {
        self.pending = None;
    }

    /// Go on with the samples of a fragment.
    pub fn leave_tables(&mut self) {
        (self.walk, self.pending, self.at) = (None, None, 0);
    }

    /// Begin again, with the samples of the moov or at some fragment.
    pub fn restart(&mut self, start: bool) -> Result<()> {
        self.leave_tables();
        self.samples.clear();
        self.wait = None;
        self.next_dts = self.shift;
        if let Some(tables) = &self.tables {
            self.next_dts = self.shift.checked_add(tables.length).ok_or(TIME)?;
            self.walk = start.then(|| tables.at(0)).transpose()?;
        }
        Ok(())
    }

    /// Choose the first of the samples that a new fragment has.
    pub fn select(&mut self, place: u64) {
        let Some(wait) = self.wait else { return };
        let samples = &self.samples;
        let found = match wait {
            Wait::Key { place: from, .. } if place < from => None,
            Wait::Key { pts, .. } => samples.iter().position(|s| s.sync && s.pts >= pts),
            Wait::Sound { after } => samples.iter().position(|s| s.pts > after),
        };
        match found {
            Some(at) => (self.at, self.wait) = (at, None),
            None => self.samples.clear(),
        }
    }

    /// The picture in the moov to start with for a time, and when it is
    /// shown.
    pub fn key_in_moov(&self, time: Timestamp) -> Result<Option<(Walk, i64)>> {
        let Some(tables) = &self.tables else {
            return Ok(None);
        };
        let walk = tables.at(self.previous(tables, time)?)?;
        let sample = walk.clone().next(tables, self.shift)?;
        Ok(sample.map(|s| (walk, s.pts)))
    }

    /// First time and end of the samples in the moov.
    pub fn span(&self) -> Result<Option<Span>> {
        let Some(tables) = &self.tables else {
            return Ok(None);
        };
        let mut span: Option<(i64, i64)> = None;
        for s in tables.segments() {
            let start = (self.shift.checked_add(s.dts))
                .and_then(|t| t.checked_add(s.delay))
                .ok_or(TIME)?;
            let length = (s.len as i64).checked_mul(s.duration.into());
            let end = length.and_then(|n| start.checked_add(n)).ok_or(TIME)?;
            let (a, b) = span.unwrap_or((start, end));
            span = Some((a.min(start), b.max(end)));
        }
        Ok(span.map(|(start, end)| Span {
            start,
            end: Some(end),
        }))
    }

    /// Average pictures per second. Without tables all last as long as `step`.
    pub fn frame_rate(&self, step: Option<u32>) -> Option<(u32, u32)> {
        let (count, length) = match &self.tables {
            Some(tables) => (tables.count as u64, u64::try_from(tables.length).ok()?),
            None => (1, step?.into()),
        };
        let mut n = count.checked_mul(self.base.ratio().1.into())?;
        let mut d = length;
        if n == 0 || d == 0 {
            return None;
        }
        let (mut a, mut b) = (n, d);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        (n, d) = (n / a, d / a);
        while n.max(d) > u32::MAX.into() {
            (n, d) = (n >> 1, (d >> 1).max(1));
        }
        Some((n as u32, d as u32))
    }

    pub fn description(&self, number: u32) -> Result<u8> {
        if number == 0 || number as usize > self.descriptions.len() {
            return Err(Error::Invalid("MP4 description index"));
        }
        Ok((number - 1) as u8)
    }

    fn read(whole: &Bytes, data: &[u8], movie: TimeBase, mappings: &Mappings) -> Result<Self> {
        let id = after_dates(require(data, b"tkhd")?)?;
        if id == 0 {
            return Err(Error::Invalid("MP4 track ID"));
        }
        let mut track = Self {
            id,
            shift: 0,
            next_dts: 0,
            defaults: None,
            tables: None,
            walk: None,
            samples: Vec::new(),
            at: 0,
            pending: None,
            selected: 0,
            descriptions: Vec::new(),
            first_entry: None,
            enabled: false,
            video: false,
            base: movie,
            details: details(data).unwrap_or_default(),
            wait: None,
        };
        match track.media(whole, data, movie, mappings) {
            Ok(()) => {}
            Err(Error::Unsupported(reason)) => {
                track.enabled = false;
                (track.tables, track.walk) = (None, None);
                track.descriptions = vec![Err(reason)];
            }
            Err(error) => return Err(error),
        }
        Ok(track)
    }

    fn media(
        &mut self,
        whole: &Bytes,
        data: &[u8],
        movie: TimeBase,
        mappings: &Mappings,
    ) -> Result<()> {
        let media = require(data, b"mdia")?;
        let mut handler = Cursor(require(media, b"hdlr")?);
        handler.bytes(8)?;
        self.video = match &handler.take()? {
            b"vide" => true,
            b"soun" => false,
            _ => return Err(Error::Unsupported("MP4 media handler")),
        };
        self.base = clock(require(media, b"mdhd")?)?;
        let (shift, presentation) = edits(data, movie, self.base)?;
        self.shift = shift;
        self.next_dts = shift;

        let info = require(media, b"minf")?;
        let references = data_references(info)?;
        let table = require(info, b"stbl")?;
        let mut stsd = Cursor(require(table, b"stsd")?);
        stsd.full(0)?;
        let count = stsd.count(8)?;
        if count > MAX_DESCRIPTIONS {
            return Err(Error::Limit("MP4 sample descriptions"));
        }
        let mut entries = atoms(stsd.0);
        for _ in 0..count {
            let entry = entries.next().ok_or(Error::Truncated)??;
            self.first_entry.get_or_insert(entry.kind);
            if let Some(references) = references.as_deref() {
                let mut fields = Cursor(entry.body);
                fields.bytes(6)?;
                let index = fields.short()? as usize;
                if index == 0 || !references.get(index - 1).copied().unwrap_or(false) {
                    self.descriptions.push(Err("external MP4 media reference"));
                    continue;
                }
            }
            let description = match mappings.describe(self.video, entry, self.base) {
                Ok(stream) => {
                    let mut track = Track::from_entry(self.id, stream)?;
                    track.presentation = presentation.clone();
                    Ok(track)
                }
                Err(Error::Unsupported(reason)) => Err(reason),
                Err(error) => return Err(error),
            };
            self.descriptions.push(description);
        }
        if count == 0 {
            return Err(Error::Unsupported("missing MP4 sample description"));
        }
        self.enabled = self.descriptions.iter().any(Description::is_ok);
        if self.enabled
            && let Some(tables) = Tables::read(whole, table, self.descriptions.len())?
        {
            self.next_dts = shift.checked_add(tables.length).ok_or(TIME)?;
            self.walk = Some(tables.at(0)?);
            self.tables = Some(tables);
        }
        Ok(())
    }

    /// A sync sample in MP4 does not promise fresh SBR or PS state. A
    /// stream can update those headers only once. The AAC decoder can also
    /// discover implicit SBR at core rates up to 24 kHz. In an HE build
    /// start such tracks from the beginning until we have a state snapshot.
    #[cfg(all(feature = "aac_dec", feature = "he_aac_dec"))]
    pub(super) fn needs_history(&self) -> bool {
        self.descriptions.iter().flatten().any(|track| {
            let wmedia_core::AnyStream::Audio(s) = &track.stream else {
                return false;
            };
            s.codec.codec.0 == "aac"
                && wmedia_aac::AudioSpecificConfig::read(&s.codec.init_data)
                    .is_ok_and(|c| c.sbr().is_some() || c.core_rate().get() <= 24_000)
        })
    }

    #[cfg(not(all(feature = "aac_dec", feature = "he_aac_dec")))]
    pub(super) fn needs_history(&self) -> bool {
        false
    }

    /// The first sample of sound that starts after a time.
    fn after(&self, tables: &Tables, time: Timestamp) -> Result<usize> {
        let time = time.rescale(self.base, Rounding::Floor).ok_or(TIME)?.ticks;
        let target = i128::from(time) - i128::from(self.shift);
        for s in tables.segments() {
            let ahead = target - i128::from(s.dts) - i128::from(s.delay);
            let skipped = match u32::try_from(ahead) {
                // Nothing before the first sample of the segment.
                Err(_) if ahead < 0 => 0,
                _ if s.duration == 0 => s.len as i128,
                _ => ahead / i128::from(s.duration) + 1,
            };
            if skipped < s.len as i128 {
                return Ok(s.first + skipped as usize);
            }
        }
        Ok(tables.count)
    }

    // Sync points may be out of presentation order, even when the decode
    // timestamps are monotonic, so look at all of them.
    fn previous(&self, tables: &Tables, time: Timestamp) -> Result<usize> {
        let target = time.rescale(self.base, Rounding::Floor).ok_or(TIME)?.ticks;
        let target = i128::from(target);
        // The last one shown at or before the target, else the first one.
        let (mut best, mut first) = (None, None);
        let mut next = 0;
        for s in tables.segments() {
            let usable = self.descriptions[s.description as usize].is_ok();
            let start = i128::from(self.shift) + i128::from(s.dts) + i128::from(s.delay);
            let duration = i128::from(s.duration);
            let mut consider = |i: usize| {
                let point = (start + (i - s.first) as i128 * duration, i);
                if point.0 <= target {
                    best = best.max(Some(point));
                } else if first.is_none_or(|p| point < p) {
                    first = Some(point);
                }
            };
            match tables.sync_in(&s, &mut next) {
                Some(points) => points.filter(|_| usable).for_each(&mut consider),
                None if usable && start > target => consider(s.first),
                None if usable => {
                    let last = (target - start).checked_div(duration);
                    let last = last.unwrap_or(i128::MAX).min(s.len as i128 - 1);
                    consider(s.first + last as usize);
                }
                None => {}
            }
        }
        best.or(first)
            .map(|(_, i)| i)
            .ok_or(Error::Unsupported("MP4 track without sync samples"))
    }
}

#[derive(Clone)]
pub(super) struct Movie {
    pub tracks: Vec<Index>,
    pub fragmented: bool,
    pub announcing: usize,
    /// Declared end of all fragments.
    pub length: Option<Timestamp>,
    /// A fragment does not say when it starts.
    pub untimed: bool,
}

impl Movie {
    pub fn read(data: &Bytes, mappings: &Mappings) -> Result<Self> {
        let base = clock(require(data, b"mvhd")?)?;
        let mut tracks: Vec<Index> = Vec::new();
        for atom in atoms(data) {
            let atom = atom?;
            if &atom.kind != b"trak" {
                continue;
            }
            if tracks.len() == MAX_TRACKS {
                return Err(Error::Limit("MP4 tracks"));
            }
            let track = Index::read(data, atom.body, base, mappings)?;
            if tracks.iter().any(|t| t.id == track.id) {
                return Err(Error::Invalid("duplicate MP4 track ID"));
            }
            tracks.push(track);
        }
        if tracks.is_empty() {
            return Err(Error::Invalid("MP4 movie without tracks"));
        }
        let mvex = find(data, b"mvex")?;
        if let Some(mvex) = mvex {
            super::fragment::defaults(mvex, &mut tracks)?;
        }
        Ok(Self {
            tracks,
            fragmented: mvex.is_some(),
            announcing: 0,
            length: mvex.and_then(|mvex| length(mvex, base).ok().flatten()),
            untimed: false,
        })
    }

    pub fn seek(&mut self, time: Timestamp) -> Result<()> {
        if self.fragmented {
            return Err(Error::Unsupported("fragmented MP4 seek"));
        }
        let mut audio_start = time;
        let mut positions = vec![None; self.tracks.len()];
        for (track, at) in self.tracks.iter().zip(&mut positions) {
            if track.video
                && let Some((walk, ticks)) = track.key_in_moov(time)?
            {
                *at = Some(walk);
                if ticks
                    < audio_start
                        .rescale(track.base, Rounding::Ceil)
                        .ok_or(TIME)?
                        .ticks
                {
                    audio_start = Timestamp {
                        ticks,
                        time_base: track.base,
                    };
                }
            }
        }
        for (track, at) in self.tracks.iter().zip(&mut positions) {
            if !track.video
                && let Some(tables) = &track.tables
            {
                if track.needs_history() {
                    *at = Some(tables.at(0)?);
                    continue;
                }
                // The packets are at least that long together.
                let before = (track.descriptions.iter().flatten())
                    .map(sound_before)
                    .max();
                let start = audio_start
                    .rescale(nanoseconds(), Rounding::Floor)
                    .ok_or(TIME)?;
                let after = Timestamp {
                    ticks: start.ticks.saturating_sub(before.unwrap_or(0)),
                    ..start
                };
                *at = Some(tables.at(track.after(tables, after)?)?);
            }
        }
        for (track, at) in self.tracks.iter_mut().zip(positions) {
            (track.walk, track.pending) = (at, None);
        }
        self.announcing = 0;
        Ok(())
    }
}

/// The `mehd` box. Zero is unknown.
fn length(mvex: &[u8], base: TimeBase) -> Result<Option<Timestamp>> {
    let Some(mehd) = find(mvex, b"mehd")? else {
        return Ok(None);
    };
    let mut r = Cursor(mehd);
    let (version, _) = r.full(1)?;
    let ticks = i64::try_from(r.time(version)?).map_err(|_| TIME)?;
    Ok((ticks > 0).then_some(Timestamp {
        ticks,
        time_base: base,
    }))
}

fn details(track: &[u8]) -> Result<Details> {
    let mut r = Cursor(require(track, b"tkhd")?);
    let (version, flags) = r.full(1)?;
    r.bytes(if version == 1 { 32 } else { 20 } + 8 + 2)?;
    let group = r.short()?;
    r.bytes(4)?;
    let mut matrix = [0i32; 9];
    for v in &mut matrix {
        *v = r.word()? as i32;
    }
    const ONE: i32 = 65536;
    let [a, b, _, c, d, ..] = matrix;
    let rotation = match [a, b, c, d] {
        [ONE, 0, 0, ONE] => Some(0),
        [0, ONE, n, 0] if n == -ONE => Some(90),
        [m, 0, 0, n] if m == -ONE && n == -ONE => Some(180),
        [0, n, ONE, 0] if n == -ONE => Some(270),
        _ => None,
    };
    let mdia = require(track, b"mdia")?;
    let mut handler = Cursor(require(mdia, b"hdlr")?);
    handler.bytes(8)?;
    let sound = &handler.take()? == b"soun";
    let text = |bytes: &[u8]| {
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let text = std::str::from_utf8(&bytes[..end]).ok()?.trim();
        (!text.is_empty()).then(|| text.to_owned())
    };
    let mut name = None;
    if let Some(udta) = find(track, b"udta").ok().flatten() {
        name = find(udta, b"name").ok().flatten().and_then(text);
    }
    if name.is_none() && handler.bytes(12).is_ok() {
        // QuickTime starts it with its length.
        let field = match handler.0 {
            [n, rest @ ..] if usize::from(*n) == rest.len() => rest,
            field => field,
        };
        name = text(field);
    }
    let mut mdhd = Cursor(require(mdia, b"mdhd")?);
    let (version, _) = mdhd.full(1)?;
    mdhd.bytes(if version == 1 { 28 } else { 16 })?;
    let code = mdhd.short()?;
    // Smaller values are QuickTime's own numbers. Zero is English there, but
    // other writers leave it for unknown.
    const QUICKTIME: [&str; 23] = [
        "fra", "deu", "ita", "nld", "swe", "spa", "dan", "por", "nor", "heb", "jpn", "ara", "fin",
        "ell", "isl", "mlt", "tur", "hrv", "zho", "urd", "hin", "tha", "kor",
    ];
    let packed = [10, 5, 0].map(|shift| (code >> shift & 31) as u8 + 0x60);
    let mut language = (code >= 0x400 && packed.iter().all(u8::is_ascii_lowercase))
        .then(|| String::from_utf8_lossy(&packed).into_owned())
        .filter(|l| l != "und")
        .or_else(|| {
            let i = usize::from(code).checked_sub(1)?;
            QUICKTIME.get(i).map(|&l| l.to_owned())
        });
    if let Some(elng) = find(mdia, b"elng").ok().flatten() {
        language = elng.get(4..).and_then(text).or(language);
    }
    Ok(Details {
        name,
        language,
        enabled: flags & 1 != 0,
        group,
        rotation,
        sound,
    })
}

// Data references can point to other files or URLs. Never interpret
// external offsets as bytes from this file. Older files can omit dinf.
fn data_references(info: &[u8]) -> Result<Option<Vec<bool>>> {
    let Some(dinf) = find(info, b"dinf")? else {
        return Ok(None);
    };
    let Some(dref) = find(dinf, b"dref")? else {
        return Ok(None);
    };
    let mut r = Cursor(dref);
    r.full(0)?;
    let count = r.count(12)?;
    if count > MAX_DESCRIPTIONS {
        return Err(Error::Limit("MP4 data references"));
    }
    let mut references = Vec::with_capacity(count);
    let mut entries = atoms(r.0);
    for _ in 0..count {
        let entry = entries.next().ok_or(Error::Truncated)??;
        let (_, flags) = Cursor(entry.body).full(0)?;
        references.push(flags & 1 != 0);
    }
    Ok(Some(references))
}

fn after_dates(data: &[u8]) -> Result<u32> {
    let mut r = Cursor(data);
    let (version, _) = r.full(1)?;
    r.bytes(if version == 1 { 16 } else { 8 })?;
    r.word()
}

fn clock(data: &[u8]) -> Result<TimeBase> {
    TimeBase::new(1, after_dates(data)?).ok_or(Error::Invalid("MP4 timescale"))
}

// Empty lead-in followed by one normal-rate edit. Keep all decode preroll
// in the stream, including AAC encoder delay. A zero duration in a fragment
// initialization segment does not declare the eventual presentation end.
fn edits(data: &[u8], movie: TimeBase, media: TimeBase) -> Result<(i64, Option<Range<i64>>)> {
    let Some(edts) = find(data, b"edts")? else {
        return Ok((0, None));
    };
    let Some(elst) = find(edts, b"elst")? else {
        return Ok((0, None));
    };
    let mut r = Cursor(elst);
    let (version, _) = r.full(1)?;
    let count = r.count(if version == 1 { 20 } else { 12 })?;
    let scale = |ticks| movie.rescale(ticks, media, Rounding::Nearest).ok_or(TIME);
    let mut delay = 0i64;
    for i in 0..count {
        let length = i64::try_from(r.time(version)?).map_err(|_| TIME)?;
        let start = if version == 1 {
            r.long()? as i64
        } else {
            i64::from(r.word()? as i32)
        };
        let rate = r.word()?;
        if start == -1 {
            delay = delay.checked_add(length).ok_or(TIME)?;
            continue;
        }
        if i + 1 != count || rate != 65536 || start < 0 {
            return Err(Error::Unsupported("nonlinear MP4 edit list"));
        }
        let from = scale(delay)?;
        let end = scale(delay.checked_add(length).ok_or(TIME)?)?;
        return Ok((
            from.checked_sub(start).ok_or(TIME)?,
            (length != 0).then_some(from..end),
        ));
    }
    if count == 0 {
        Ok((0, None))
    } else {
        Err(Error::Unsupported("empty MP4 edit list"))
    }
}

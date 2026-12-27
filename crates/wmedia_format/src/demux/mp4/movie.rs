// Adapted from mp4-rust 0.14.0, src/track.rs and
// src/mp4box/{mvhd,tkhd,mdhd,hdlr,elst,stsd}.rs (MIT).
// See LICENSE-mp4-rust. Keep signed track clocks, apply simple edits and
// expose unsupported tracks independently of the remaining movie.
use super::{
    Error, Event, MAX_TRACKS, Result, TIME, Track,
    boxes::{Cursor, atoms, find, require},
    entry::Mappings,
    fragment::Defaults,
    tables,
};
use std::ops::Range;
use wmedia_core::{Rounding, TimeBase, Timestamp};

const MAX_DESCRIPTIONS: usize = u8::MAX as usize + 1;

// Position and timing are in decode order. No sample payload is retained.
#[derive(Clone, Copy, Default)]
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

pub(super) struct Index {
    pub id: u32,
    pub shift: i64,
    pub next_dts: i64,
    pub defaults: Option<Defaults>,
    pub samples: Vec<SampleRef>,
    pub at: usize,
    pub selected: u8,
    pub descriptions: Vec<Description>,
    pub enabled: bool,
    video: bool,
    base: TimeBase,
    sync_points: Option<Vec<u32>>,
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

    pub fn description(&self, number: u32) -> Result<u8> {
        if number == 0 || number as usize > self.descriptions.len() {
            return Err(Error::Invalid("MP4 description index"));
        }
        Ok((number - 1) as u8)
    }

    fn read(data: &[u8], movie: TimeBase, mappings: &Mappings, left: &mut usize) -> Result<Self> {
        let id = after_dates(require(data, b"tkhd")?)?;
        if id == 0 {
            return Err(Error::Invalid("MP4 track ID"));
        }
        let mut track = Self {
            id,
            shift: 0,
            next_dts: 0,
            defaults: None,
            samples: Vec::new(),
            at: 0,
            selected: 0,
            descriptions: Vec::new(),
            enabled: false,
            video: false,
            base: movie,
            sync_points: None,
        };
        match track.media(data, movie, mappings, left) {
            Ok(()) => {}
            Err(Error::Unsupported(reason)) => {
                track.enabled = false;
                track.samples = Vec::new();
                track.descriptions = vec![Err(reason)];
            }
            Err(error) => return Err(error),
        }
        Ok(track)
    }

    fn media(
        &mut self,
        data: &[u8],
        movie: TimeBase,
        mappings: &Mappings,
        left: &mut usize,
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
        if self.enabled {
            tables::read(self, table, left)?;
        }
        Ok(())
    }

    // Only seekers need this secondary index. Sync points may be out of
    // presentation order, even when the decode timestamps are monotonic.
    fn previous(&mut self, time: Timestamp) -> Result<usize> {
        let target = time.rescale(self.base, Rounding::Floor).ok_or(TIME)?.ticks;
        // At the leading edge of an edit include all encoder preroll.
        // A decoder starting on the first audible AAC unit would lack the
        // preceding unit needed for overlap.
        if !self.video
            && let Some(Ok(desc)) = self.descriptions.first()
            && let Some(range) = &desc.presentation
        {
            if target <= range.start {
                return Ok(0);
            }
            if target >= range.end {
                return Ok(self.samples.len());
            }
        }
        let samples = &self.samples;
        let points = self.sync_points.get_or_insert_with(|| {
            let mut points = Vec::new();
            for (i, sample) in samples.iter().enumerate() {
                if sample.sync && self.descriptions[sample.description as usize].is_ok() {
                    points.push(i as u32);
                }
            }
            points.sort_unstable_by_key(|&i| (samples[i as usize].pts, i));
            points
        });
        let after = points.partition_point(|&i| samples[i as usize].pts <= target);
        points
            .get(after.saturating_sub(1))
            .map(|&i| i as usize)
            .ok_or(Error::Unsupported("MP4 track without sync samples"))
    }
}

pub(super) struct Movie {
    pub tracks: Vec<Index>,
    pub fragmented: bool,
    pub announcing: usize,
}

impl Movie {
    pub fn read(data: &[u8], mappings: &Mappings, mut left: usize) -> Result<Self> {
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
            let track = Index::read(atom.body, base, mappings, &mut left)?;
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
        })
    }

    pub fn seek(&mut self, time: Timestamp) -> Result<()> {
        if self.fragmented {
            return Err(Error::Unsupported("fragmented MP4 seek"));
        }
        let mut audio_start = time;
        let mut positions = vec![0; self.tracks.len()];
        for (track, at) in self.tracks.iter_mut().zip(&mut positions) {
            if track.video && !track.samples.is_empty() {
                *at = track.previous(time)?;
                let ticks = track.samples[*at].pts;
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
        for (track, at) in self.tracks.iter_mut().zip(&mut positions) {
            if !track.video && !track.samples.is_empty() {
                *at = track.previous(audio_start)?;
            }
        }
        for (track, at) in self.tracks.iter_mut().zip(positions) {
            track.at = at;
        }
        self.announcing = 0;
        Ok(())
    }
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

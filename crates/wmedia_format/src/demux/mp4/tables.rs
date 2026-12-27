// Adapted from mp4-rust 0.14.0, src/track.rs (sample_size, sample_offset,
// sample_time, sample_rendering_offset, is_sync_sample) and
// src/mp4box/{stsz,stco,co64,stsc,stts,ctts,stss}.rs (MIT).
// See LICENSE-mp4-rust. Walk each run once and write directly to the index,
// rather than scanning and summing from the start for each sample.
use super::{
    Error, Result, TIME,
    boxes::{Cursor, find, require},
    movie::{Index, SampleRef},
};

pub(super) fn read(track: &mut Index, table: &[u8], left: &mut usize) -> Result<()> {
    let (count, sizes) = sizes(table)?;
    if count == 0 {
        return Ok(());
    }
    *left = left
        .checked_sub(count)
        .ok_or(Error::Limit("MP4 sample count"))?;
    let sync = find(table, b"stss")?;
    chunks(track, table, sizes, count, sync.is_none())?;
    let samples = &mut track.samples;
    timing(
        require(table, b"stts")?,
        samples,
        false,
        |sample, _, delta| {
            sample.duration = delta;
            sample.dts = track.next_dts;
            sample.pts = track.next_dts;
            track.next_dts = track.next_dts.checked_add(i64::from(delta)).ok_or(TIME)?;
            Ok(())
        },
    )?;
    if let Some(ctts) = find(table, b"ctts")? {
        timing(ctts, samples, true, |sample, version, value| {
            sample.pts = sample
                .dts
                .checked_add(composition(version, value))
                .ok_or(TIME)?;
            Ok(())
        })?;
    }
    if let Some(stss) = sync {
        let mut r = Cursor(stss);
        r.full(0)?;
        let mut last = 0;
        for _ in 0..r.count(4)? {
            let number = r.word()? as usize;
            if number <= last || number > count {
                return Err(Error::Invalid("stss sample number"));
            }
            samples[number - 1].sync = true;
            last = number;
        }
    }
    Ok(())
}

pub(super) fn composition(version: u8, value: u32) -> i64 {
    if version == 1 {
        i64::from(value as i32)
    } else {
        i64::from(value)
    }
}

fn timing(
    data: &[u8],
    mut samples: &mut [SampleRef],
    composition: bool,
    mut apply: impl FnMut(&mut SampleRef, u8, u32) -> Result<()>,
) -> Result<()> {
    let mut r = Cursor(data);
    let (version, _) = r.full(u8::from(composition))?;
    for _ in 0..r.count(8)? {
        let count = r.word()? as usize;
        let delta = r.word()?;
        let (run, rest) = samples
            .split_at_mut_checked(count)
            .ok_or(Error::Invalid("MP4 time run"))?;
        for sample in run {
            apply(sample, version, delta)?;
        }
        samples = rest;
    }
    if !samples.is_empty() {
        return Err(Error::Invalid("incomplete MP4 time table"));
    }
    Ok(())
}

enum Sizes<'a> {
    Fixed(u32),
    Words(Cursor<'a>),
    Shorts(Cursor<'a>),
    Bytes(Cursor<'a>),
    Nibbles(Cursor<'a>, Option<u8>),
}

impl Sizes<'_> {
    fn next(&mut self) -> Result<u32> {
        match self {
            Self::Fixed(size) => Ok(*size),
            Self::Words(r) => r.word(),
            Self::Shorts(r) => r.short().map(u32::from),
            Self::Bytes(r) => r.byte().map(u32::from),
            Self::Nibbles(r, low) => {
                if let Some(value) = low.take() {
                    return Ok(value.into());
                }
                let value = r.byte()?;
                *low = Some(value & 15);
                Ok((value >> 4).into())
            }
        }
    }
}

fn sizes(table: &[u8]) -> Result<(usize, Sizes<'_>)> {
    if let Some(data) = find(table, b"stsz")? {
        let mut r = Cursor(data);
        r.full(0)?;
        let size = r.word()?;
        return if size == 0 {
            Ok((r.count(4)?, Sizes::Words(r)))
        } else {
            Ok((r.count(0)?, Sizes::Fixed(size)))
        };
    }
    let mut r = Cursor(require(table, b"stz2")?);
    r.full(0)?;
    match r.word()? & 0xff {
        16 => Ok((r.count(2)?, Sizes::Shorts(r))),
        8 => Ok((r.count(1)?, Sizes::Bytes(r))),
        4 => {
            let count = r.word()? as usize;
            if count.div_ceil(2) > r.0.len() {
                return Err(Error::Truncated);
            }
            Ok((count, Sizes::Nibbles(r, None)))
        }
        _ => Err(Error::Invalid("stz2 field size")),
    }
}

fn chunks(
    track: &mut Index,
    table: &[u8],
    mut sizes: Sizes<'_>,
    count: usize,
    sync: bool,
) -> Result<()> {
    let (mut offsets, wide) = match find(table, b"co64")? {
        Some(data) => (Cursor(data), true),
        None => (Cursor(require(table, b"stco")?), false),
    };
    offsets.full(0)?;
    let chunks = offsets.count(if wide { 8 } else { 4 })?;
    let mut r = Cursor(require(table, b"stsc")?);
    r.full(0)?;
    let runs = r.count(12)?;
    if runs == 0 || runs > chunks || chunks > count || r.word()? != 1 {
        return Err(Error::Invalid("stsc first chunk"));
    }
    track
        .samples
        .try_reserve_exact(count)
        .map_err(|_| Error::Limit("MP4 sample index"))?;
    let mut first_chunk = 1;
    for i in 0..runs {
        let samples_per_chunk = r.word()? as usize;
        let description = track.description(r.word()?)?;
        let next_chunk = if i + 1 == runs {
            chunks + 1
        } else {
            r.word()? as usize
        };
        if next_chunk <= first_chunk
            || next_chunk > chunks + 1
            || samples_per_chunk == 0
            || next_chunk - first_chunk > (count - track.samples.len()) / samples_per_chunk
        {
            return Err(Error::Invalid("stsc chunk run"));
        }
        for _ in first_chunk..next_chunk {
            let mut offset = offsets.time(u8::from(wide))?;
            for _ in 0..samples_per_chunk {
                let sample = SampleRef {
                    offset,
                    size: sizes.next()?,
                    description,
                    sync,
                    ..SampleRef::default()
                };
                offset = sample.end()?;
                track.samples.push(sample);
            }
        }
        first_chunk = next_chunk;
    }
    if track.samples.len() != count {
        return Err(Error::Invalid("stsc sample count"));
    }
    Ok(())
}

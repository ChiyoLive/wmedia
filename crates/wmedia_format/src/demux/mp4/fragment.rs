// Adapted from mp4-rust 0.14.0, src/mp4box/{trex,tfhd,tfdt,trun}.rs
// (MIT). See LICENSE-mp4-rust. Resolve track and run defaults while reading,
// including implicit offsets across runs and track fragments, signed data
// and composition offsets, and the actual sample dependency flags.
use super::{
    Error, Result, TIME,
    boxes::{Cursor, atoms, find, require},
    movie::{Index, Movie, SampleRef},
    tables::composition,
};

#[derive(Clone, Copy)]
pub(super) struct Defaults {
    description: u32,
    duration: u32,
    size: u32,
    flags: u32,
}

fn by_id(tracks: &mut [Index], id: u32) -> Result<&mut Index> {
    tracks
        .iter_mut()
        .find(|t| t.id == id)
        .ok_or(Error::Invalid("MP4 fragment track ID"))
}

pub(super) fn defaults(mvex: &[u8], tracks: &mut [Index]) -> Result<()> {
    for atom in atoms(mvex) {
        let atom = atom?;
        if &atom.kind == b"trex" {
            let mut r = Cursor(atom.body);
            r.full(0)?;
            let track = by_id(tracks, r.word()?)?;
            if track.defaults.is_some() {
                return Err(Error::Invalid("duplicate trex"));
            }
            track.defaults = Some(Defaults {
                description: r.word()?,
                duration: r.word()?,
                size: r.word()?,
                flags: r.word()?,
            });
        }
    }
    Ok(())
}

pub(super) fn read(movie: &mut Movie, data: &[u8], start: u64, mut left: usize) -> Result<()> {
    let mut mfhd = Cursor(require(data, b"mfhd")?);
    mfhd.full(0)?;
    mfhd.word()?;
    movie.fragmented = true;
    for track in &mut movie.tracks {
        track.leave_tables();
        // Reuse common small runs. Do not retain a peak-sized allocation
        // on every track if large fragments alternate between them.
        if track.samples.capacity() > 1024 {
            track.samples = Vec::new();
        } else {
            track.samples.clear();
        }
    }

    let mut implicit = start;
    for atom in atoms(data) {
        let atom = atom?;
        if &atom.kind != b"traf" {
            continue;
        }
        let mut r = Cursor(require(atom.body, b"tfhd")?);
        let (_, flags) = r.full(0)?;
        let track = by_id(&mut movie.tracks, r.word()?)?;
        let base = if flags & 0x01 != 0 {
            r.long()?
        } else if flags & 0x020000 != 0 {
            start
        } else {
            implicit
        };
        let mut defaults = track.defaults.unwrap_or(Defaults {
            description: 1,
            duration: 0,
            size: 0,
            flags: 0,
        });
        if flags & 0x02 != 0 {
            defaults.description = r.word()?;
        }
        if flags & 0x08 != 0 {
            defaults.duration = r.word()?;
        }
        if flags & 0x10 != 0 {
            defaults.size = r.word()?;
        }
        if flags & 0x20 != 0 {
            defaults.flags = r.word()?;
        }
        if track.enabled
            && let Some(tfdt) = find(atom.body, b"tfdt")?
        {
            let mut r = Cursor(tfdt);
            let (version, _) = r.full(1)?;
            let time = i128::from(r.time(version)?) + i128::from(track.shift);
            track.next_dts = i64::try_from(time).map_err(|_| TIME)?;
        } else if track.enabled {
            movie.untimed = true;
        }
        implicit = base;
        for child in atoms(atom.body) {
            let child = child?;
            if &child.kind == b"trun" {
                implicit = run(track, child.body, defaults, base, implicit, &mut left)?;
            }
        }
    }
    for track in &mut movie.tracks {
        track.select(start);
    }
    Ok(())
}

fn run(
    track: &mut Index,
    data: &[u8],
    defaults: Defaults,
    base: u64,
    mut offset: u64,
    left: &mut usize,
) -> Result<u64> {
    let mut r = Cursor(data);
    let (version, flags) = r.full(1)?;
    let count = r.word()? as usize;
    if flags & 1 != 0 {
        let delta = i64::from(r.word()? as i32);
        offset = base
            .checked_add_signed(delta)
            .ok_or(Error::Invalid("trun data offset"))?;
    }
    let first_flags = if flags & 4 != 0 {
        r.word()?
    } else {
        defaults.flags
    };
    let width = (flags & 0xf00).count_ones() as usize * 4;
    if count
        .checked_mul(width)
        .is_none_or(|bytes| bytes > r.0.len())
    {
        return Err(Error::Truncated);
    }
    *left = left
        .checked_sub(count)
        .ok_or(Error::Limit("MP4 fragment samples"))?;
    let description = if track.enabled {
        let index = track.description(defaults.description)?;
        track
            .samples
            .try_reserve(count)
            .map_err(|_| Error::Limit("MP4 fragment index"))?;
        index
    } else {
        // We still need to account for sizes on an unknown track. They
        // contribute to the implicit base of a following supported track.
        0
    };
    for i in 0..count {
        let duration = if flags & 0x100 != 0 {
            r.word()?
        } else {
            defaults.duration
        };
        let size = if flags & 0x200 != 0 {
            r.word()?
        } else {
            defaults.size
        };
        let sample_flags = if flags & 0x400 != 0 {
            r.word()?
        } else if i == 0 {
            first_flags
        } else {
            defaults.flags
        };
        let cts = if flags & 0x800 != 0 {
            composition(version, r.word()?)
        } else {
            0
        };
        if !track.enabled {
            offset = offset
                .checked_add(u64::from(size))
                .ok_or(Error::Invalid("trun sample offset"))?;
            continue;
        }
        let sample = SampleRef {
            offset,
            dts: track.next_dts,
            pts: track.next_dts.checked_add(cts).ok_or(TIME)?,
            duration,
            size,
            description,
            sync: sample_flags & 0x10000 == 0 && (sample_flags >> 24) & 3 != 1,
        };
        offset = sample.end()?;
        track.next_dts = track
            .next_dts
            .checked_add(i64::from(duration))
            .ok_or(TIME)?;
        track.samples.push(sample);
    }
    Ok(offset)
}

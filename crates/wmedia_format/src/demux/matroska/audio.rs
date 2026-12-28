//! The file reader presents AAC and Opus on the codec clock. The streaming
//! demuxer keeps the container timestamps, including their rounding.
use super::super::media::sound_before;
use super::{
    Result, TIME,
    track::{Clock, Entry},
};

const SECOND: i128 = 1_000_000_000;

impl Entry {
    pub fn audio_start(&self, first: i64, padding: i64) -> i64 {
        // CodecDelay has already been subtracted from packet timestamps.
        // The first valid sample can also be later than the segment origin.
        let trim = self.delay.max(padding.min(0).unsigned_abs());
        first.saturating_add_unsigned(trim).max(0)
    }

    pub fn history(&self, scale: u64) -> i64 {
        // Skip::Sound excludes the boundary packet. Allow a full packet
        // covering the start of SeekPreRoll, plus timestamp rounding.
        let packet = match self.clock {
            Clock::Aac { samples, rate } => {
                (u64::from(samples) * 1_000_000_000).div_ceil(rate.into())
            }
            Clock::Opus => 120_000_000,
            Clock::Unknown => 0,
        };
        let declared = self.preroll.saturating_add(packet).saturating_add(scale);
        sound_before(&self.track).max(i64::try_from(declared).unwrap_or(i64::MAX))
    }
}

/// Duration of an access unit or a whole lace, in codec samples.
#[derive(Clone, Copy)]
pub(super) struct Frames {
    pub samples: u32,
    pub rate: u32,
    unit: u32,
}

impl Clock {
    pub fn frames(&self, data: &[u8]) -> Option<Frames> {
        match *self {
            Clock::Unknown => None,
            Clock::Aac { samples, rate } => Some(Frames {
                samples,
                rate,
                unit: samples,
            }),
            Clock::Opus => Some(Frames {
                samples: wmedia_opus::PacketInfo::read(data).ok()?.samples(),
                rate: 48_000,
                // Every Opus frame length is a multiple of 2.5 ms.
                unit: 120,
            }),
        }
    }
}

#[derive(Default)]
pub(super) struct Timeline {
    // The start of a continuous run and its accumulated duration in samples.
    run: Option<(i64, i128)>,
    // Preserve the phase after observed gaps, even when seek preroll starts
    // after the gap. At most 32 KiB per track for pathological timestamps.
    starts: Vec<i64>,
}

impl Timeline {
    pub fn restart(&mut self) {
        self.run = None;
    }

    /// Compute both endpoints from cumulative samples. Adding rounded
    /// nanoseconds packet by packet would eventually cost a sample.
    pub fn align(
        &mut self,
        frames: Frames,
        first: i64,
        scale: u64,
        pts: i64,
    ) -> Result<(i64, u64)> {
        let rate = i128::from(frames.rate);
        let unit = i128::from(frames.unit);
        let position = |origin: i64, samples: i128| {
            i128::from(origin) + (samples * SECOND + rate / 2).div_euclid(rate)
        };
        let (origin, samples) = self.run.unwrap_or_else(|| {
            // A seek need not land on the first packet. Recover the same
            // phase as a sequential read from the latest known run.
            let n = self.starts.partition_point(|&t| t <= pts);
            let first = self.starts[..n].last().copied().unwrap_or(first);
            let delta = (i128::from(pts) - i128::from(first)) * rate;
            let step = unit * SECOND;
            (first, (delta + step / 2).div_euclid(step) * unit)
        });
        let at = position(origin, samples);
        let (origin, samples, at) = if at.abs_diff(pts.into()) <= scale.into() {
            (origin, samples, at)
        } else {
            // A real gap starts a new run. Neither fill it nor accumulate it
            // as rounding error on the original grid.
            if self.run.is_some()
                && self.starts.len() < 4096
                && let Err(i) = self.starts.binary_search(&pts)
            {
                self.starts.insert(i, pts);
            }
            (pts, 0, i128::from(pts))
        };
        let count = i128::from(frames.samples);
        let end = position(origin, samples + count);
        self.run = Some((origin, samples + count));
        Ok((
            i64::try_from(at).map_err(|_| TIME)?,
            u64::try_from(end - at).map_err(|_| TIME)?,
        ))
    }
}

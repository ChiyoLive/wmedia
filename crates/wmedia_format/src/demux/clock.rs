//! File readers present AAC and Opus on the codec clock. The streaming
//! demuxers keep the container timestamps, including their rounding.
use super::{
    Result, Sample, TIME,
    media::{nanoseconds, ns_of},
};
use std::collections::BTreeMap;
use wmedia_core::{AnyPacket, Audio, Rounding, StreamDesc, Timestamp};

const SECOND: i128 = 1_000_000_000;

/// How the samples of a packet are counted.
#[derive(Clone, Copy, Default)]
pub(super) enum Clock {
    #[default]
    Unknown,
    Aac {
        samples: u32,
        rate: u32,
    },
    Opus,
}

/// Duration of an access unit or a whole lace, in codec samples.
#[derive(Clone, Copy)]
pub(super) struct Frames {
    pub samples: u32,
    pub rate: u32,
    unit: u32,
}

impl Clock {
    pub fn of(stream: &StreamDesc<Audio>) -> Self {
        match stream.codec.codec.0 {
            "aac" => wmedia_aac::AudioSpecificConfig::read(&stream.codec.init_data).map_or(
                Self::Unknown,
                |config| Self::Aac {
                    samples: config.frame_samples(),
                    rate: config.core_rate().get(),
                },
            ),
            "opus" => Self::Opus,
            _ => Self::Unknown,
        }
    }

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

/// Packets without a gap in between that follow a gap.
struct Run {
    /// Where the first packet and the last one that was seen start and end.
    start: i64,
    end: i64,
}

/// Puts packets, whose times are rounded in the file, on the codec clock.
/// Positions are whole samples from time zero. Adding up rounded nanoseconds
/// would eventually cost a sample.
///
/// The position of a packet should not depend on where reading began. After a
/// seek nobody knows the gaps before, so the first packet behind a gap follows
/// the same rule as the first one behind a seek: It is on the grid of the
/// first packet in the file if the precision of the file allows it, and
/// otherwise exactly at its own time. This is unique for units of whole
/// milliseconds, as in Opus. The rounding of AAC differs between packets, so
/// there the start of the run has to be seen.
#[derive(Default)]
struct Timeline {
    /// Of the first packet in the file.
    first: Option<i64>,
    /// Of the next packet if there is no gap, and the start of its run if
    /// that is known.
    next: Option<(i64, Option<i64>)>,
    /// In order. At most 64 KiB per track for pathological timestamps.
    runs: Vec<Run>,
}

impl Timeline {
    fn restart(&mut self) {
        self.next = None;
    }

    /// The time of a packet and its duration in nanoseconds. `first` is the
    /// time of the first packet in the file and `scale` the precision.
    fn align(&mut self, frames: Frames, first: i64, scale: u64, pts: i64) -> Result<(i64, u64)> {
        let rate = i128::from(frames.rate);
        let sample = |ns: i64| {
            let n = (i128::from(ns) * rate + SECOND / 2).div_euclid(SECOND);
            i64::try_from(n).map_err(|_| TIME)
        };
        let ns = |sample: i64| (i128::from(sample) * SECOND + rate / 2).div_euclid(rate);
        let unit = i64::from(frames.unit);
        // The closest position that is a whole number of units away.
        let near = |from: i64, to: i64| from + (to - from + unit / 2).div_euclid(unit) * unit;

        let exact = sample(pts)?;
        let first = match self.first {
            Some(first) => first,
            None => *self.first.insert(sample(first)?),
        };
        let scale = i128::from(scale);
        let off = |at: i64| (ns(at) - i128::from(pts)).abs();
        // A run can start off its true position by the precision of the file,
        // and later packets are rounded in the other direction. A missing
        // packet still has to stand out.
        let follows = (2 * scale).min(ns(unit) - scale).max(scale);
        let on_first = Some(near(first, exact)).filter(|&at| off(at) <= scale);
        let (at, run) = match self.next {
            Some(next) if off(next.0) <= follows => next,
            Some(_) => {
                // A real gap starts a new run. Neither fill it nor accumulate
                // it as rounding error on the original grid.
                let at = on_first.unwrap_or(exact);
                (at, self.add(at))
            }
            None => {
                let slack = sample(i64::try_from(scale).map_err(|_| TIME)?)?.saturating_add(1);
                let reached = |at: i64| at.saturating_sub(slack) <= exact;
                let n = self.runs.partition_point(|run| reached(run.start));
                let last = self.runs[..n].last();
                let last = last.map(|run| (run, near(run.start, exact)));
                match last {
                    // This part of the file was read before.
                    Some((run, at))
                        if exact <= run.end.saturating_add(slack) && off(at) <= follows =>
                    {
                        (at, Some(run.start))
                    }
                    _ => {
                        let last = last.map(|(_, at)| at).filter(|&at| off(at) <= scale);
                        (on_first.or(last).unwrap_or(exact), None)
                    }
                }
            }
        };
        let end = at.checked_add(frames.samples.into()).ok_or(TIME)?;
        if let Some(start) = run
            && let Ok(i) = self.runs.binary_search_by_key(&start, |run| run.start)
        {
            self.runs[i].end = self.runs[i].end.max(end);
        }
        self.next = Some((end, run));
        Ok((
            i64::try_from(ns(at)).map_err(|_| TIME)?,
            u64::try_from(ns(end) - ns(at)).map_err(|_| TIME)?,
        ))
    }

    /// Remember where a run starts.
    fn add(&mut self, start: i64) -> Option<i64> {
        if let Err(i) = self.runs.binary_search_by_key(&start, |run| run.start) {
            if self.runs.len() == 4096 {
                return None;
            }
            self.runs.insert(i, Run { start, end: start });
        }
        Some(start)
    }
}

/// The sound tracks of a file.
#[derive(Default)]
pub(super) struct Timelines(BTreeMap<(u32, u32), Timeline>);

impl Timelines {
    /// After this packets can come from another place.
    pub fn restart(&mut self) {
        for timeline in self.0.values_mut() {
            timeline.restart();
        }
    }

    /// See [Timeline::align]. A track can change its sample rate, and each
    /// rate has a grid of its own.
    pub fn align(
        &mut self,
        track: u32,
        frames: Frames,
        first: i64,
        scale: u64,
        pts: i64,
    ) -> Result<(i64, u64)> {
        let key = (track, frames.rate);
        if self.0.len() >= 1024 && !self.0.contains_key(&key) {
            // Only in a damaged file.
            self.0.clear();
        }
        self.0
            .entry(key)
            .or_default()
            .align(frames, first, scale, pts)
    }

    /// Change the time of a packet. `first` is the time of the first packet
    /// of the track in nanoseconds.
    pub fn place(
        &mut self,
        clock: Clock,
        first: Option<i64>,
        scale: u64,
        sample: &mut Sample,
    ) -> Result<()> {
        let AnyPacket::Audio(packet) = &mut sample.packet else {
            return Ok(());
        };
        let time_base = packet.stream.time_base;
        let Some(ticks) = packet.timing.pts else {
            return Ok(());
        };
        let Some(frames) = clock.frames(&packet.data) else {
            return Ok(());
        };
        let pts = ns_of(Timestamp { ticks, time_base }).ok_or(TIME)?;
        let first = first.unwrap_or(pts);
        let (at, length) = self.align(sample.track, frames, first, scale, pts)?;
        let ticks = |ns| {
            nanoseconds()
                .rescale(ns, time_base, Rounding::Nearest)
                .ok_or(TIME)
        };
        let length = ticks(i64::try_from(length).map_err(|_| TIME)?)?;
        packet.timing.pts = Some(ticks(at)?);
        packet.timing.dts = packet.timing.pts;
        packet.timing.duration = Some(length.unsigned_abs());
        Ok(())
    }
}

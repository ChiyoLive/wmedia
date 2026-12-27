//! Turn the selected track's presentation clock into the encoder's CFR clock.
use super::{Args, Packets, Result};
#[cfg(all(windows, target_pointer_width = "64"))]
use wmedia::h265;
use wmedia::{
    core::{Codec, Packet, Rounding, TimeBase, Timestamp, Video},
    h264::{self, H264, Sps, avc::AvcRecord},
};

fn ns() -> TimeBase {
    TimeBase::new(1, 1_000_000_000).unwrap()
}

fn nanos(ts: Timestamp) -> Result<i64> {
    Ok(ts
        .rescale(ns(), Rounding::Nearest)
        .ok_or("timestamp overflow")?
        .ticks)
}

fn seconds(value: f64) -> Result<i64> {
    let t = std::time::Duration::try_from_secs_f64(value)?;
    Ok(t.as_nanos().try_into()?)
}

fn stream_interval(packet: &Packet<Video>) -> Option<TimeBase> {
    let codec = &packet.stream.codec;
    let timing = |unit: &[u8]| match codec.codec {
        H264::ID if unit.first()? & 31 == 7 => Sps::read(unit).ok()?.interval(),
        #[cfg(all(windows, target_pointer_width = "64"))]
        h265::H265::ID if unit.first()? >> 1 == h265::nal::SPS => {
            h265::Sps::read_with_timing(unit).ok()?.1
        }
        _ => None,
    };
    let (units, length) = match codec.framing {
        h264::LENGTH_PREFIXED => {
            let record = AvcRecord::read(&codec.init_data).ok()?;
            (record.units, record.length_size)
        }
        #[cfg(all(windows, target_pointer_width = "64"))]
        h265::LENGTH_PREFIXED => {
            let record = h265::HevcRecord::read(&codec.init_data).ok()?;
            (record.units, record.length_size)
        }
        h264::ANNEX_B => {
            return h264::nal::annex_b_units(&codec.init_data)
                .chain(h264::nal::annex_b_units(&packet.data))
                .find_map(timing);
        }
        #[cfg(all(windows, target_pointer_width = "64"))]
        h265::ANNEX_B => {
            return h265::nal::annex_b_units(&codec.init_data)
                .chain(h265::nal::annex_b_units(&packet.data))
                .find_map(timing);
        }
        _ => return None,
    };
    units
        .iter()
        .find_map(|u| timing(u))
        .or_else(|| h264::nal::units_behind_lengths(&packet.data, length).find_map(timing))
}

// A millisecond clock alternates between e.g. 33 and 34 ms. Test the
// phase drift across the whole prefix, independent of its starting phase.
// Only accept rates that explain the timestamps to within one clock tick.
fn regular_interval(times: &[i64], measured: i64) -> Option<TimeBase> {
    let candidates = [15, 20, 24, 25, 30, 48, 50, 60, 90, 100, 120, 144, 240];
    let mut best = None;
    let mut spread = 1_000_001i128;
    for rate in candidates {
        for (num, den) in [(1, rate), (1001, rate * 1000)] {
            let interval = TimeBase::new(num, den)?;
            let nominal = interval.rescale(1, ns(), Rounding::Nearest)?;
            if nominal.abs_diff(measured) <= 1 {
                return Some(interval);
            }
            if times.len() < 4 || nominal.abs_diff(measured) > 1_000_000 {
                continue;
            }
            let (mut lo, mut hi) = (0, 0);
            for (i, t) in times.iter().enumerate() {
                let step = interval.rescale(i as i64, ns(), Rounding::Nearest)?;
                let drift = i128::from(*t) - i128::from(times[0]) - i128::from(step);
                lo = lo.min(drift);
                hi = hi.max(drift);
            }
            if hi - lo < spread {
                spread = hi - lo;
                best = Some(interval);
            }
        }
    }
    best
}

fn median(mut ticks: Vec<i64>) -> Option<i64> {
    ticks.retain(|&n| n > 0);
    ticks.sort_unstable();
    ticks.get(ticks.len() / 2).copied()
}

fn cadence(packets: &Packets) -> Result<TimeBase> {
    let prefix = packets.prefix();
    let first = &prefix[0];
    let base = first.stream.time_base;
    let hint = stream_interval(first);
    let durations = prefix
        .iter()
        .take(32)
        .filter_map(|p| p.timing.duration?.try_into().ok())
        .collect();
    let duration = median(durations);
    let mut times: Vec<_> = prefix
        .iter()
        .take(32)
        .filter_map(|p| p.timing.dts.or(p.timing.pts))
        .collect();
    // PTS can be out of order, particularly when only Matroska blocks are available.
    times.sort_unstable();
    let ticks = duration.or_else(|| {
        median(
            times
                .windows(2)
                .filter_map(|pair| pair[1].checked_sub(pair[0]))
                .collect(),
        )
    });
    let Some(ticks) = ticks else {
        if let Some(interval) = hint {
            return Ok(interval);
        }
        eprintln!("no frame rate signalled, assuming 25 fps");
        return Ok(TimeBase::new(1, 25).unwrap());
    };
    let delta = |ticks| {
        nanos(Timestamp {
            ticks,
            time_base: base,
        })
    };
    let measured = delta(ticks)?;
    if measured <= 0 {
        return Err("invalid video frame duration".into());
    }
    // FLV and many Matroska recordings quantize timestamps to milliseconds.
    // Prefer the exact VUI rate when the measured cadence agrees.
    let precision = if duration.is_some() {
        delta(1)?.clamp(1, 1_000_000)
    } else {
        1_000_000
    };
    if let Some(interval) = hint {
        let nominal = nanos(Timestamp {
            ticks: 1,
            time_base: interval,
        })?;
        if nominal.abs_diff(measured) <= precision as u64 {
            return Ok(interval);
        }
    }

    let times = times.into_iter().map(delta).collect::<Result<Vec<_>>>()?;
    if let Some(interval) = regular_interval(&times, measured) {
        return Ok(interval);
    }
    let (num, den) = base.ratio();
    let num = ticks
        .checked_mul(i64::from(num))
        .ok_or("frame duration overflow")?;
    TimeBase::new(num.try_into()?, den).ok_or_else(|| "invalid frame duration".into())
}

pub(super) struct Clock {
    pub interval: TimeBase,
    pub next: i64,
    origin: i64,
    stop: Option<i64>,
    synthetic: i64,
}

impl Clock {
    pub fn new(args: &Args, packets: &mut Packets) -> Result<Self> {
        let interval = cadence(packets)?;
        let base = packets.prefix()[0].stream.time_base;
        let at = |ticks| {
            nanos(Timestamp {
                ticks,
                time_base: base,
            })
        };
        let pts = packets
            .prefix()
            .iter()
            .filter_map(|p| p.timing.pts)
            .min()
            .unwrap_or(0);
        let (origin, mut end) = match packets.presentation() {
            Some(range) => (at(pts.max(range.start))?, Some(at(range.end)?)),
            None => (at(pts)?, None),
        };
        let offset = seconds(args.start.unwrap_or(0.0))?;
        let start = origin.checked_add(offset).ok_or("start time overflow")?;
        if let Some(duration) = args.duration {
            let limit = start
                .checked_add(seconds(duration)?)
                .ok_or("end time overflow")?;
            end = Some(end.map_or(limit, |stop| stop.min(limit)));
        }
        if offset > 0 {
            packets.seek(Timestamp {
                ticks: start,
                time_base: ns(),
            })?;
        }
        // Clip on the output grid. A frame remains visible until a later
        // one supersedes it, even if both clip boundaries fall in that gap.
        let ceil = |n| {
            ns().rescale(n, interval, Rounding::Ceil)
                .ok_or("frame count overflow")
        };
        let stop = end
            .map(|end| {
                let elapsed = end.checked_sub(origin).ok_or("timestamp overflow")?;
                ceil(elapsed)
            })
            .transpose()?;
        Ok(Self {
            interval,
            origin,
            next: ceil(offset)?,
            stop,
            synthetic: 0,
        })
    }

    pub fn done(&self) -> bool {
        self.stop.is_some_and(|stop| self.next >= stop)
    }

    pub fn position(&mut self, pts: Option<Timestamp>) -> Result<i64> {
        let slot = if let Some(pts) = pts {
            let elapsed = nanos(pts)?
                .checked_sub(self.origin)
                .ok_or("timestamp overflow")?;
            ns().rescale(elapsed, self.interval, Rounding::Nearest)
                .ok_or("frame count overflow")?
        } else {
            self.synthetic
        };
        self.synthetic = slot.checked_add(1).ok_or("frame count overflow")?;
        Ok(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_and_integral_rates_survive_millisecond_rounding() {
        for rate in [24, 30, 60] {
            for (num, den) in [(1, rate), (1001, rate * 1000)] {
                let interval = TimeBase::new(num, den).unwrap();
                let ms = TimeBase::new(1, 1000).unwrap();
                let times: Vec<_> = (0..32)
                    .map(|i| {
                        (interval.rescale(i, ms, Rounding::Nearest).unwrap() + 978) * 1_000_000
                    })
                    .collect();
                let measured = times[1] - times[0];
                assert_eq!(regular_interval(&times, measured), Some(interval));
            }
        }
        assert!(regular_interval(&[0, 33_000_000, 66_000_000, 120_000_000], 33_000_000).is_none());
    }

    #[test]
    fn trim_in_display_time_and_map_capture_gaps_to_output_slots() {
        let mut clock = Clock {
            interval: TimeBase::new(1, 25).unwrap(),
            origin: -40_000_000,
            next: 1,
            stop: Some(4),
            synthetic: 0,
        };
        let timestamp = |ticks| {
            Some(Timestamp {
                ticks,
                time_base: TimeBase::new(1, 1000).unwrap(),
            })
        };
        assert_eq!(clock.position(timestamp(-40)).unwrap(), 0);
        assert_eq!(clock.position(timestamp(0)).unwrap(), 1);
        assert_eq!(clock.position(timestamp(80)).unwrap(), 3);
        assert_eq!(clock.position(None).unwrap(), 4);
        assert!(!clock.done());
        clock.next = 4;
        assert!(clock.done());
        assert!(clock.position(timestamp(i64::MAX)).is_err());
    }
}

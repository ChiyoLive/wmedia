use crate::Error;
use wmedia_core::{FrameRef, TimeBase, Yuv420p};

/// Frame-level rate control. Bit budgets include Annex B framing and filler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateControl {
    /// Constant slice quantizer in 0..=51.
    Cqp(u8),
    /// Quality factor in 0..=51. Higher values trade quality for fewer bits.
    Crf(u8),
    /// Target average bits per second with a bounded burst and no filler.
    Abr {
        /// Target bits per second.
        bitrate: u32,
        /// Maximum accumulated bit credit.
        vbv_buffer: u32,
    },
    /// Nominal bits per second and capacity in bits. No HRD signalling.
    Cbr {
        /// Target bits per second.
        bitrate: u32,
        /// Maximum accumulated bit credit.
        vbv_buffer: u32,
    },
}

#[derive(Clone, Copy)]
pub(super) struct Controller {
    mode: RateControl,
    interval: TimeBase,
    credit: u64,
    fraction: u64,
    qp: u8,
    applied_bitrate: Option<u32>,
}

impl Controller {
    pub fn new(mode: RateControl, interval: TimeBase) -> Result<Self, Error> {
        let mut rc = Self {
            mode,
            interval,
            credit: 0,
            fraction: 0,
            qp: 26,
            applied_bitrate: None,
        };
        match mode {
            RateControl::Cqp(q) | RateControl::Crf(q) if q > 51 => return Err(Error::Range),
            RateControl::Cbr {
                bitrate,
                vbv_buffer,
            }
            | RateControl::Abr {
                bitrate,
                vbv_buffer,
            } => {
                rc.credit = vbv_buffer.into();
                rc.set_bitrate(bitrate)?;
            }
            _ => {}
        }
        Ok(rc)
    }

    pub fn is_abr(&self) -> bool {
        matches!(self.mode, RateControl::Abr { .. })
    }

    // A longer reference interval and signalling two motion lists both
    // need headroom. At coarse QPs the adjacent P predictor costs less.
    pub fn pair_allowed(&self, ceiling: u8) -> bool {
        match self.mode {
            RateControl::Abr { vbv_buffer, .. } | RateControl::Cbr { vbv_buffer, .. } => {
                self.qp <= ceiling && self.credit * 2 >= u64::from(vbv_buffer)
            }
            _ => true,
        }
    }

    // Recompute on every trial. A hard switch at QP 51 makes the next
    // QP decrement spend the recovered credit immediately. Ramp both with
    // the credit deficit and with the slice QP, including retries.
    pub fn skip_mse(&self, qp: u8, policy: crate::tuning::VbvSkip) -> u32 {
        let RateControl::Abr { vbv_buffer, .. } = self.mode else {
            return 0;
        };
        if qp < policy.first_qp {
            return 0;
        }
        let threshold = u64::from(vbv_buffer) * u64::from(policy.credit_percent);
        let deficit = threshold.saturating_sub(self.credit * 100);
        let peak = deficit * u64::from(policy.max_rmse) / threshold;
        let rmse =
            peak as u32 * u32::from(qp + 1 - policy.first_qp) / u32::from(52 - policy.first_qp);
        rmse * rmse
    }

    pub fn is_crf(&self) -> bool {
        matches!(self.mode, RateControl::Crf(_))
    }

    pub fn fixed_qp(&self) -> bool {
        matches!(self.mode, RateControl::Cqp(_))
    }

    pub fn reset(&mut self) {
        self.fraction = 0;
        self.qp = 26;
        self.applied_bitrate = None;
        if let RateControl::Cbr { vbv_buffer, .. } | RateControl::Abr { vbv_buffer, .. } = self.mode
        {
            self.credit = vbv_buffer.into();
        }
    }

    pub fn set_bitrate(&mut self, rate: u32) -> Result<(), Error> {
        let (RateControl::Cbr {
            bitrate,
            vbv_buffer,
        }
        | RateControl::Abr {
            bitrate,
            vbv_buffer,
        }) = &mut self.mode
        else {
            return Err(Error::Range);
        };
        let (n, d) = self.interval.ratio();
        let ticks = u64::from(n) * u64::from(rate);
        if rate > 50_000_000
            || ticks < 48 * u64::from(d)
            || ticks.div_ceil(u64::from(d)) > u64::from(*vbv_buffer)
            || *vbv_buffer > 62_500_000
        {
            return Err(Error::Range);
        }
        *bitrate = rate;
        Ok(())
    }

    pub fn payload_limit(&self, overhead: usize) -> usize {
        match self.mode {
            RateControl::Cbr { .. } | RateControl::Abr { .. } => {
                (self.credit as usize / 8).saturating_sub(overhead)
            }
            _ => usize::MAX,
        }
    }

    pub fn start(&self, frame: &FrameRef<'_, Yuv420p>, idr: bool) -> u8 {
        match self.mode {
            RateControl::Cqp(q) => q,
            RateControl::Abr { bitrate, .. } => {
                // Cold start from pixels per available bit. The first IDR
                // should leave room for motion before feedback is available.
                let (n, d) = self.interval.ratio();
                let size = frame.size();
                let pixels = f64::from(size.width.get()) * f64::from(size.height.get());
                let bpp = f64::from(bitrate) * f64::from(n) / (pixels * f64::from(d));
                let base = (11.0 - 4.0 * bpp.log2()).round().clamp(12., 46.) as u8;
                // Static material cannot benefit indefinitely from a surplus.
                // Hold a floor relative to the new target to avoid spending
                // that surplus coding noise and the next periodic IDR.
                if let Some(previous) = self.applied_bitrate {
                    let drop = (6. * (f64::from(previous) / f64::from(bitrate)).log2())
                        .round()
                        .clamp(0., 12.) as u8;
                    self.qp
                        .saturating_sub(if idr { 2 } else { 0 })
                        .saturating_add(drop)
                        .clamp(base - 2, 51)
                } else {
                    base
                }
            }
            RateControl::Cbr { bitrate, .. } => {
                // React on the affected input, including a simultaneous IDR.
                // Approximate +6 QP per halving, capped at two halvings.
                let previous = self.applied_bitrate.unwrap_or(bitrate);
                let drop = if previous > bitrate {
                    let excess = previous - bitrate;
                    if excess <= bitrate {
                        (6 * excess + bitrate / 2) / bitrate
                    } else {
                        6 + ((3 * (excess - bitrate) + bitrate / 2) / bitrate).min(6)
                    }
                } else {
                    0
                };
                (self.qp.saturating_sub(if idr { 2 } else { 0 }) + drop as u8).min(51)
            }
            RateControl::Crf(q) => {
                // Estimate spatial activity on a sparse luma grid. Increase QP
                // on detail that masks quantization, protect smooth gradients.
                let Some(y) = frame.plane(0) else { return q };
                let mut activity = 0u64;
                let mut samples = 0;
                let size = frame.size();
                for row in (0..size.height.get() as usize).step_by(4) {
                    let data = &y.data[row * y.stride..][..size.width.get() as usize];
                    for pair in data.windows(2).step_by(4) {
                        activity += u64::from(pair[0].abs_diff(pair[1]));
                        samples += 1;
                    }
                }
                let delta = match activity / samples.max(1) {
                    0..=2 => -2,
                    3..=12 => 0,
                    13..=32 => 2,
                    _ => 4,
                };
                (i32::from(q) + delta - if idr { 2 } else { 0 }).clamp(0, 51) as u8
            }
        }
    }

    // Only commit the controller after the complete access unit fits.
    pub fn accept(&mut self, data: &mut Vec<u8>, qp: u8, all_skip: bool, idr: bool) -> bool {
        let (RateControl::Cbr {
            bitrate,
            vbv_buffer,
        }
        | RateControl::Abr {
            bitrate,
            vbv_buffer,
        }) = self.mode
        else {
            return true;
        };
        let bits = data.len() as u64 * 8;
        if bits > self.credit {
            return false;
        }
        self.applied_bitrate = Some(bitrate);
        let (n, d) = self.interval.ratio();
        let refill = u64::from(n) * u64::from(bitrate) + self.fraction;
        let target = refill / u64::from(d);
        self.fraction = refill % u64::from(d);
        let capacity = u64::from(vbv_buffer);
        self.credit = self.credit - bits + target;
        let excess = self.credit.saturating_sub(capacity);
        if matches!(self.mode, RateControl::Abr { .. }) {
            self.credit = self.credit.min(capacity);
            // Repay a burst gradually instead of comparing an IDR with a
            // single P-frame budget. Never let a static run drive QP to zero.
            let debt = capacity - self.credit;
            let goal = target - (debt / 24).min(target / 2);
            let step = if idr {
                if bits > target * 16 { 4 } else { 2 }
            } else if bits > goal * 2 {
                3
            } else if bits > goal * 5 / 4 {
                1
            } else if !all_skip && bits < goal * 3 / 4 {
                -1
            } else {
                0
            };
            self.qp = (i32::from(qp) + step).clamp(14, 51) as u8;
            return true;
        }
        // Filler data NAL. Carry sub-byte rounding through the buffer.
        if excess != 0 && self.credit - target >= excess.div_ceil(8).max(6) * 8 {
            let bytes = excess.div_ceil(8).max(6);
            data.extend_from_slice(&[0, 0, 0, 1, 0x0c]);
            data.resize(data.len() + bytes as usize - 6, 0xff);
            data.push(0x80);
            self.credit -= bytes * 8;
        }
        self.credit = self.credit.min(capacity);
        // When a large picture has depleted credit, below-target frames
        // already rebuild the buffer. Avoid repeatedly increasing their QP.
        // A run of skips gives no evidence that a new scene can afford QP 0.
        let step = if (self.credit < capacity / 4 && bits > target) || bits > target * 2 {
            3
        } else if bits > target * 5 / 4 {
            1
        } else if bits < target * 3 / 4
            && (self.credit > capacity / 2 || qp > 26)
            && (!all_skip || qp > 26)
        {
            -1
        } else {
            0
        };
        self.qp = (i32::from(qp) + step).clamp(0, 51) as u8;
        true
    }
}

#[test]
fn live_pairing_still_requires_half_a_buffer() {
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 600_000,
            vbv_buffer: 600_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    rc.qp = 40;
    assert!(!rc.pair_allowed(32));
    assert!(rc.pair_allowed(40));
    rc.qp = 41;
    assert!(!rc.pair_allowed(40));
    rc.qp = 40;
    rc.credit = 299_999;
    assert!(!rc.pair_allowed(40));
    rc.credit += 1;
    assert!(rc.pair_allowed(40));
}

#[test]
fn skip_budget_requires_both_low_credit_and_coarse_qp() {
    let policy = crate::tuning::VbvSkip::default();
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 600_000,
            vbv_buffer: 600_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    assert_eq!(rc.skip_mse(51, policy), 0);
    rc.credit = 150_000;
    assert_eq!(rc.skip_mse(51, policy), 0);
    rc.credit = 75_000;
    assert_eq!(rc.skip_mse(45, policy), 0);
    assert_eq!(rc.skip_mse(46, policy), 8 * 8);
    assert_eq!(rc.skip_mse(51, policy), 48 * 48);
    rc.credit = 0;
    assert_eq!(rc.skip_mse(51, policy), 96 * 96);
    rc.mode = RateControl::Cbr {
        bitrate: 600_000,
        vbv_buffer: 600_000,
    };
    assert_eq!(rc.skip_mse(51, policy), 0);
    rc.mode = RateControl::Crf(51);
    assert_eq!(rc.skip_mse(51, policy), 0);
}

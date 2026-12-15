use crate::Error;
use wmedia_core::{FrameRef, TimeBase, Yuv420p};

/// Frame-level rate control. Bit budgets include Annex B framing and filler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateControl {
    /// Constant slice quantizer in 0..=51.
    Cqp(u8),
    /// Quality factor in 0..=51. Higher values trade quality for fewer bits.
    Crf(u8),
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
}

impl Controller {
    pub fn new(mode: RateControl, interval: TimeBase) -> Result<Self, Error> {
        let mut rc = Self {
            mode,
            interval,
            credit: 0,
            fraction: 0,
            qp: 26,
        };
        match mode {
            RateControl::Cqp(q) | RateControl::Crf(q) if q > 51 => return Err(Error::Range),
            RateControl::Cbr {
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

    pub fn reset(&mut self) {
        self.fraction = 0;
        self.qp = 26;
        if let RateControl::Cbr { vbv_buffer, .. } = self.mode {
            self.credit = vbv_buffer.into();
        }
    }

    pub fn set_bitrate(&mut self, rate: u32) -> Result<(), Error> {
        let RateControl::Cbr {
            bitrate,
            vbv_buffer,
        } = &mut self.mode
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

    pub fn start(&self, frame: FrameRef<'_, Yuv420p>, idr: bool) -> u8 {
        match self.mode {
            RateControl::Cqp(q) => q,
            RateControl::Cbr { .. } => self.qp.saturating_sub(if idr { 2 } else { 0 }),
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
    pub fn accept(&mut self, data: &mut Vec<u8>, qp: u8) -> Result<bool, Error> {
        let RateControl::Cbr {
            bitrate,
            vbv_buffer,
        } = self.mode
        else {
            return Ok(true);
        };
        let bits = data.len() as u64 * 8;
        if bits > self.credit {
            return if qp == 51 {
                Err(Error::BufferExceeded)
            } else {
                Ok(false)
            };
        }
        let (n, d) = self.interval.ratio();
        let refill = u64::from(n) * u64::from(bitrate) + self.fraction;
        let target = refill / u64::from(d);
        self.fraction = refill % u64::from(d);
        let capacity = u64::from(vbv_buffer);
        self.credit = self.credit - bits + target;
        let excess = self.credit.saturating_sub(capacity);
        // Filler data NAL. Carry sub-byte rounding through the buffer.
        if excess != 0 && self.credit - target >= excess.div_ceil(8).max(6) * 8 {
            let bytes = excess.div_ceil(8).max(6);
            data.extend_from_slice(&[0, 0, 0, 1, 0x0c]);
            data.resize(data.len() + bytes as usize - 6, 0xff);
            data.push(0x80);
            self.credit -= bytes * 8;
        }
        self.credit = self.credit.min(capacity);
        let step = if self.credit < capacity / 4 || bits > target * 2 {
            3
        } else if bits > target * 5 / 4 {
            1
        } else if bits < target * 3 / 4 && self.credit > capacity / 2 {
            -1
        } else {
            0
        };
        self.qp = (i32::from(qp) + step).clamp(0, 51) as u8;
        Ok(true)
    }
}

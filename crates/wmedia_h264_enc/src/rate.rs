use crate::{Error, error::invalid, tuning::AbrResponse};
use wmedia_core::{FrameRef, TimeBase, Yuv420p};

const MAX_BITRATE: u32 = 50_000_000;
const MAX_VBV: u32 = 62_500_000;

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
        vbv_size: u32,
    },
    /// Nominal bits per second and capacity in bits. No HRD signalling.
    Cbr {
        /// Target bits per second.
        bitrate: u32,
        /// Maximum accumulated bit credit.
        vbv_size: u32,
    },
}

impl RateControl {
    pub(super) fn vbv(self) -> Option<wmedia_h264::Vbv> {
        match self {
            Self::Cbr { bitrate, vbv_size } | Self::Abr { bitrate, vbv_size } => {
                Some(wmedia_h264::Vbv {
                    bitrate,
                    buffer_bits: vbv_size,
                })
            }
            Self::Cqp(_) | Self::Crf(_) => None,
        }
    }

    // The same mode with another target, if it has one.
    pub(super) fn with_bitrate(mut self, rate: u32) -> Self {
        if let Self::Abr { bitrate, .. } | Self::Cbr { bitrate, .. } = &mut self {
            *bitrate = rate;
        }
        self
    }
}

// Short-term ceiling above the ABR target. This is a second bucket: the
// ABR credit bounds the average, this one bounds each burst.
#[derive(Clone, Copy)]
struct Peak {
    limit: wmedia_h264::Vbv,
    credit: u64,
    fraction: u64,
}

impl Peak {
    fn new(limit: wmedia_h264::Vbv) -> Self {
        Self {
            limit,
            credit: limit.buffer_bits.into(),
            fraction: 0,
        }
    }

    // A group can include a future anchor and up to three B pictures.
    // Cap the headroom check at half the bucket for short peak windows.
    fn covers_group(self, interval: TimeBase, max_b: usize) -> bool {
        // Both products fit in u64: at most 62.5 Mbit of credit or
        // 4 × 50 Mbit/s, each multiplied by one u32 time-base term.
        let (n, d) = interval.ratio();
        self.credit * 2 >= u64::from(self.limit.buffer_bits)
            || self.credit * u64::from(d)
                >= u64::from(self.limit.bitrate) * u64::from(n) * (max_b as u64 + 1)
    }

    // Debit an accepted packet and refill for one frame interval. Returns
    // the QP step that keeps the next pictures from running into the limit.
    fn commit(&mut self, bits: u64, interval: TimeBase) -> u8 {
        let (n, d) = interval.ratio();
        let refill = u64::from(n) * u64::from(self.limit.bitrate) + self.fraction;
        let target = refill / u64::from(d);
        self.fraction = refill % u64::from(d);
        let capacity = u64::from(self.limit.buffer_bits);
        self.credit = (self.credit - bits + target).min(capacity);
        match (bits > target, self.credit * 4) {
            (true, c) if c < capacity => 2,
            (true, c) if c < capacity * 2 => 1,
            _ => 0,
        }
    }
}

// Only QP feedback can span pictures. Packet credit, including fractional
// refills, always commits independently in decode order.
#[derive(Clone, Copy)]
enum AbrFeedback {
    Single,
    First {
        recovery: u16,
    },
    Second {
        recovery: u16,
        bits: u64,
        goal: u64,
        all_skip: bool,
    },
}

// Only accepted access units change this estimate. The actual credit
// remains available to an unexpectedly expensive picture or a forced IDR.
#[derive(Clone, Copy, Default)]
struct Refresh {
    bits: u64,
    skipped: u8,
    motion: Option<Motion>,
}

#[derive(Clone, Copy)]
struct Motion {
    last: u32,
    mean: u32,
}

impl Refresh {
    // Luma mean absolute difference in sixteenths. Use the larger of
    // recent motion and its moving average, so an isolated duplicate
    // cannot make the next ordinary picture look like a sudden cut.
    fn observe(&mut self, mad: u32, credit: u64) -> u8 {
        let previous = self.motion.unwrap_or(Motion {
            last: mad,
            mean: mad,
        });
        self.motion = Some(Motion {
            last: mad,
            mean: (previous.mean * 7 + mad + 4) / 8,
        });
        // Leave a cut alone when there is room for a picture as costly
        // as the last refresh in addition to the reserve itself. Keep
        // observing those pictures so the baseline stays current.
        let baseline = previous.last.max(previous.mean) + 16;
        if credit >= 2 * self.bits || mad + 16 <= 2 * baseline {
            return 0;
        }
        // Leave ordinary changes to the feedback loop. Above a doubling,
        // share the growth between packet size and quantization step.
        let growth = (f64::from(mad + 16) / f64::from(baseline)).log2();
        (3. * (growth - 1.)).round().min(12.) as u8
    }
}

// Q24 values of 2^((q + 0.5)/6). Use half steps to round a log-domain
// change without depending on floating-point library rounding.
fn midpoint(q: u8) -> u64 {
    const MID: [u64; 6] = [
        17_774_841, 19_951_585, 22_394_897, 25_137_421, 28_215_802, 31_671_166,
    ];
    MID[usize::from(q % 6)] << (q / 6)
}

// Approximately six QP steps per doubling above the allowance. The
// lower bound keeps the usual reaction to a modest inter overshoot.
fn overshoot(bits: u64, allowance: u64, lo: u8, hi: u8) -> i32 {
    let change = (lo..hi)
        .find(|&q| (bits << 24) < allowance * midpoint(q))
        .unwrap_or(hi);
    i32::from(change)
}

/// Approximate inter bits as complexity divided by quantization step.
/// Only committed packets train this estimate. Credit remains exact.
#[derive(Default, Clone, Copy)]
struct InterRate(u64);

impl InterRate {
    fn next(&mut self, qp: u8, bits: u64, goal: u64, hold: bool) -> u8 {
        // Q24 values of 2^(q/6) at integer QPs.
        const STEP: [u64; 6] = [
            16_777_216, 18_831_788, 21_137_968, 23_726_566, 26_632_170, 29_893_600,
        ];
        // At most two accepted packets or goals of 62.5 Mbit each.
        // Even four such products at QP 51 fit in u64.
        let scale = STEP[usize::from(qp % 6)] << (qp / 6);
        if self.0 == 0 {
            self.0 = goal * scale;
        }
        self.0 = (3 * self.0 + bits * scale + 2) / 4;
        // React faster to a burst than to recovered credit. A skip-only
        // picture gives no evidence that the next one can sustain finer QP.
        let lo = if hold { qp } else { qp.saturating_sub(2) }.max(14);
        let hi = (qp + 4).clamp(14, 51);
        (lo..hi)
            .find(|&q| self.0 < goal * midpoint(q))
            .unwrap_or(hi)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Controller {
    mode: RateControl,
    interval: TimeBase,
    credit: u64,
    fraction: u64,
    peak: Option<Peak>,
    qp: u8,
    applied_bitrate: Option<u32>,
    feedback: AbrFeedback,
    inter_rate: InterRate,
    last_idr_bits: u64,
    refresh: Option<Refresh>,
    pub(super) skip_recovery: bool,
    pub(super) abr: Option<crate::tuning::AbrTuning>,
}

impl Controller {
    pub fn new(mode: RateControl, interval: TimeBase) -> Result<Self, Error> {
        let mut rc = Self {
            mode,
            interval,
            credit: 0,
            fraction: 0,
            peak: None,
            qp: 26,
            applied_bitrate: None,
            feedback: AbrFeedback::Single,
            inter_rate: InterRate::default(),
            last_idr_bits: 0,
            refresh: None,
            skip_recovery: false,
            abr: None,
        };
        match mode {
            RateControl::Cqp(q) | RateControl::Crf(q) if q > 51 => {
                return Err(invalid("QP or CRF", "must be from 0 to 51"));
            }
            RateControl::Cbr { bitrate, vbv_size } | RateControl::Abr { bitrate, vbv_size } => {
                rc.credit = vbv_size.into();
                rc.set_bitrate(bitrate)?;
            }
            _ => {}
        }
        Ok(rc)
    }

    pub fn mode(&self) -> RateControl {
        self.mode
    }

    pub fn set_peak(&mut self, limit: Option<wmedia_h264::Vbv>) -> Result<(), Error> {
        if let Some(limit) = limit {
            let error = |reason| Err(invalid("maximum bitrate", reason));
            let RateControl::Abr { bitrate, .. } = self.mode else {
                return error("needs ABR");
            };
            let (n, d) = self.interval.ratio();
            let frame = u64::from(n) * u64::from(limit.bitrate);
            if limit.bitrate < bitrate {
                return error("below the target bitrate");
            }
            if limit.bitrate > MAX_BITRATE || limit.buffer_bits > MAX_VBV {
                return error("above 50 Mbit/s or a VBV size of 62.5 Mbit");
            }
            if frame.div_ceil(d.into()) > limit.buffer_bits.into() {
                return error("its VBV size cannot hold one picture");
            }
        }
        self.peak = limit.map(Peak::new);
        Ok(())
    }

    // Bits the next access unit may use.
    fn available(&self) -> u64 {
        self.peak.map_or(self.credit, |p| p.credit.min(self.credit))
    }

    pub fn start_repeat_pair(&mut self, recovery: u16) {
        debug_assert!(self.is_abr() && recovery != 0);
        debug_assert!(matches!(self.feedback, AbrFeedback::Single));
        self.feedback = AbrFeedback::First { recovery };
    }

    pub fn expects_repeat(&self) -> bool {
        matches!(self.feedback, AbrFeedback::Second { .. })
    }

    pub fn is_abr(&self) -> bool {
        matches!(self.mode, RateControl::Abr { .. })
    }

    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub fn has_peak(&self) -> bool {
        self.peak.is_some()
    }

    // Recover credit on still pictures only after at least 35% of the
    // buffer has been spent. Keep the feedback QP and packet limit intact.
    pub fn needs_still_credit(&self) -> bool {
        self.low_credit_after(0)
    }

    fn low_credit_after(&self, bits: u64) -> bool {
        matches!(self.mode, RateControl::Abr { vbv_size, .. }
            if self.credit.saturating_sub(bits) * 100 <= u64::from(vbv_size) * 65)
    }

    // A sharp transition can be as expensive as replacing the reference.
    // Use the actual cost, including headers, without debiting the estimate.
    pub fn needs_transition_credit(&self) -> bool {
        self.last_idr_bits == 0 || self.low_credit_after(self.last_idr_bits)
    }

    pub fn still_offset(&self, frame: &FrameRef<'_, Yuv420p>) -> i8 {
        if self.needs_still_credit() {
            34u8.saturating_sub(self.start(frame, false)).min(8) as i8
        } else {
            0
        }
    }

    // A longer reference interval and signalling two motion lists both
    // need headroom. At coarse QPs the adjacent P predictor costs less.
    // Below the skip policy's QP floor a B group can still save bits
    // over separate P pictures, even with little peak credit left.
    pub fn pair_allowed(
        &self,
        ceilings: [u8; 2],
        adaptive: bool,
        max_b: usize,
        skip: Option<crate::tuning::VbvSkip>,
    ) -> bool {
        match self.mode {
            RateControl::Abr { vbv_size, .. } | RateControl::Cbr { vbv_size, .. } => {
                self.qp <= ceilings[usize::from(adaptive)]
                    && self.credit * 2 >= u64::from(vbv_size)
                    && (self.qp <= ceilings[0]
                        || self.peak.zip(skip).is_none_or(|(p, s)| {
                            self.qp < s.first_qp || p.covers_group(self.interval, max_b)
                        }))
            }
            _ => true,
        }
    }

    pub fn reserve_idr(&mut self, enabled: bool) {
        self.refresh = enabled.then(Refresh::default);
    }

    // One visible sample per macroblock against the committed anchor.
    // This uses no future frames or retained copy of the input. The
    // caller only commits this controller if the picture fits.
    pub fn motion_delta(
        &mut self,
        frame: &FrameRef<'_, Yuv420p>,
        bands: &[crate::slices::Band],
    ) -> Result<u8, Error> {
        let Some(refresh) = &mut self.refresh else {
            return Ok(0);
        };
        let y = frame.plane(0).ok_or(Error::Internal)?;
        let width = frame.size().width.get() as usize;
        let (mut top, mut total, mut samples) = (0, 0u32, 0);
        for band in bands {
            let (reference, height) = band.anchor_luma();
            for row in (0..height).step_by(16) {
                let src = &y.data[(top + row) * y.stride..];
                let pred = &reference.data[row * reference.stride..];
                for x in (0..width).step_by(16) {
                    total += u32::from(src[x].abs_diff(pred[x]));
                    samples += 1;
                }
            }
            top += height;
        }
        // At most 22,080 samples even at level 5.
        Ok(refresh.observe(total * 16 / samples, self.credit))
    }

    // Recompute on every trial. A hard switch at QP 51 makes the next
    // QP decrement spend the recovered credit immediately. Ramp both with
    // the credit deficit and with the slice QP, including retries.
    pub fn skip_mse(
        &self,
        qp: u8,
        policy: crate::tuning::VbvSkip,
        position: u32,
        interval: u32,
    ) -> u32 {
        let RateControl::Abr { bitrate, vbv_size } = self.mode else {
            return 0;
        };
        if qp < policy.first_qp {
            return 0;
        }
        // Accrue the reserve linearly over the GOP. It only affects
        // mode decision, never the limit on the actual packet.
        let refresh = self.refresh.unwrap_or_default();
        let reserve = refresh.bits * u64::from(position) / u64::from(interval);
        // Either bucket can reject the picture. Measure the deficit
        // against each bucket's own capacity. Only the average carries
        // the soft GOP reserve.
        let allowance = |credit: u64, capacity: u32| {
            let threshold = u64::from(capacity) * u64::from(policy.credit_percent);
            let deficit = threshold.saturating_sub(credit * 100);
            (deficit * u64::from(policy.max_rmse) / threshold) as u32
        };
        let mut max_rmse = allowance(self.credit.saturating_sub(reserve), vbv_size);
        if let Some(p) = self.peak {
            // At QP 51 even an empty run of P pictures may leave too
            // little average credit for the next periodic IDR. Only
            // increase an active allowance, keeping the explicit CAVLC
            // reserve independent. Round every future refill up.
            if qp == 51
                && max_rmse > 0
                && self.refresh.is_none()
                && self.credit < self.last_idr_bits
            {
                let (n, d) = self.interval.ratio();
                // Each refill fits the validated buffer (at most 62.5 Mbit).
                let refill = (u64::from(bitrate) * u64::from(n)).div_ceil(u64::from(d));
                let remaining = u64::from(interval.saturating_sub(position));
                let cost = self.last_idr_bits.min(u64::from(vbv_size) / 2);
                if self.credit + remaining * refill < cost {
                    max_rmse = u32::from(policy.max_rmse);
                }
            }
            max_rmse = max_rmse.max(allowance(p.credit, p.limit.buffer_bits));
        }
        let rmse = max_rmse * u32::from(qp + 1 - policy.first_qp) / u32::from(52 - policy.first_qp);
        // One repeated picture is common in upsampled input. On longer
        // runs halve the extra MSE per picture to resume visible motion.
        (rmse * rmse) >> refresh.skipped.saturating_sub(1).min(16)
    }

    pub(super) fn crf(&self) -> Option<u8> {
        match self.mode {
            RateControl::Crf(qp) => Some(qp),
            _ => None,
        }
    }

    pub fn is_crf(&self) -> bool {
        self.crf().is_some()
    }

    pub fn fixed_qp(&self) -> bool {
        matches!(self.mode, RateControl::Cqp(_))
    }

    pub fn reset(&mut self) {
        self.reserve_idr(self.refresh.is_some());
        self.last_idr_bits = 0;
        self.fraction = 0;
        self.peak = self.peak.map(|p| Peak::new(p.limit));
        self.qp = 26;
        self.applied_bitrate = None;
        self.feedback = AbrFeedback::Single;
        self.inter_rate = InterRate::default();
        self.skip_recovery = false;
        if let RateControl::Cbr { vbv_size, .. } | RateControl::Abr { vbv_size, .. } = self.mode {
            self.credit = vbv_size.into();
        }
    }

    pub fn set_bitrate(&mut self, rate: u32) -> Result<(), Error> {
        let (RateControl::Cbr { bitrate, vbv_size } | RateControl::Abr { bitrate, vbv_size }) =
            &mut self.mode
        else {
            return Err(invalid("bitrate", "needs ABR or CBR"));
        };
        let (n, d) = self.interval.ratio();
        let ticks = u64::from(n) * u64::from(rate);
        if rate > MAX_BITRATE {
            return Err(invalid("bitrate", "above 50 Mbit/s"));
        }
        if self.peak.is_some_and(|p| rate > p.limit.bitrate) {
            return Err(invalid("bitrate", "above the maximum bitrate"));
        }
        if ticks < 48 * u64::from(d) {
            return Err(invalid("bitrate", "too low for any picture"));
        }
        if ticks.div_ceil(u64::from(d)) > u64::from(*vbv_size) {
            return Err(invalid("VBV size", "cannot hold one picture"));
        }
        if *vbv_size > MAX_VBV {
            return Err(invalid("VBV size", "above 62.5 Mbit"));
        }
        *bitrate = rate;
        self.last_idr_bits = 0;
        self.skip_recovery = false;
        self.feedback = AbrFeedback::Single;
        self.inter_rate = InterRate::default();
        Ok(())
    }

    pub fn payload_limit(&self, overhead: usize) -> usize {
        match self.mode {
            RateControl::Cbr { .. } | RateControl::Abr { .. } => {
                (self.available() as usize / 8).saturating_sub(overhead)
            }
            _ => usize::MAX,
        }
    }

    fn abr_qp(&self, capacity: u32) -> u8 {
        let Some(policy) = self.abr else {
            return self.qp;
        };
        let percent = (self.credit * 100 / u64::from(capacity)) as u8;
        let extra = policy.release_percent.saturating_sub(percent) / policy.step_percent;
        self.qp.min(policy.soft_qp.saturating_add(extra))
    }

    // Estimate IDR cost at QP 30 from luma gradients. Offset the sample
    // within each 8x8 cell in both axes so a periodic edge cannot always
    // fall between samples. Only use complete gradients in the visible area.
    pub fn live_idr_qp(&self, frame: &FrameRef<'_, Yuv420p>, qp: u8, reused: bool) -> u8 {
        if !self.is_abr() {
            return qp;
        }
        let Some(y) = frame.plane(0) else { return qp };
        let size = frame.size();
        let w = size.width.get() as usize;
        let h = size.height.get() as usize;
        let mut detail = 0u64;
        let mut samples = 0u64;
        for row in 0..h.div_ceil(8) {
            for col in 0..w.div_ceil(8) {
                let x = 8 * col + (row + 4) % 8;
                let y0 = 8 * row + (col + 4) % 8;
                if x >= w - 1 || y0 >= h - 1 {
                    continue;
                }
                let k = y0 * y.stride + x;
                let value = y.data[k];
                detail += u64::from(value.abs_diff(y.data[k + 1]))
                    + u64::from(value.abs_diff(y.data[k + y.stride]));
                samples += 1;
            }
        }
        if detail == 0 {
            return qp;
        }
        // Model one bit per pixel at a mean two-axis gradient sum of
        // 20. Target a third of current credit, or half for a regularly
        // scheduled refresh with sustained reuse. Each doubling costs
        // six QP steps. The actual packet still has to fit in full.
        let estimate = detail as f64 / (samples as f64 * 20.) * w as f64 * h as f64;
        let (scale, floor) = if reused { (2., -6) } else { (3., -3) };
        let ratio = scale * estimate / self.available().max(1) as f64;
        let delta = (30. + 6. * ratio.log2() - f64::from(qp)).round() as i8;
        qp.saturating_add_signed(delta.clamp(floor, 3)).min(51)
    }

    // The sparse gradient estimate can miss fine detail. Check the
    // assembled IDR, including headers and emulation prevention. Spend
    // at most one extra trial to reserve credit for following motion.
    // Use capacity here: a temporary dip in credit must not penalize
    // the next GOP twice. The normal VBV check remains authoritative.
    pub fn recheck_idr(&self, bytes: usize, qp: u8) -> Option<u8> {
        let RateControl::Abr { vbv_size, .. } = self.mode else {
            return None;
        };
        // An overflow is a real VBV retry and must affect rate feedback.
        if qp >= 51 || bytes as u64 > self.available() / 8 {
            return None;
        }
        let capacity = self
            .peak
            .map_or(vbv_size, |p| vbv_size.min(p.limit.buffer_bits));
        let target = (u64::from(capacity) * 33 / 100).max(1);
        let ratio = bytes as f64 * 8. / target as f64;
        if ratio <= 1. {
            return None;
        }
        // Five steps per doubling, capped at one doubling of Qstep.
        let step = (5. * ratio.log2()).round().min(6.) as u8;
        (step > 0).then_some((qp + step).min(51))
    }

    pub fn start(&self, frame: &FrameRef<'_, Yuv420p>, idr: bool) -> u8 {
        match self.mode {
            RateControl::Cqp(q) => q,
            RateControl::Abr { bitrate, vbv_size } => {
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
                    let floor = base.saturating_sub(self.abr.map_or(2, |p| p.floor_drop));
                    self.abr_qp(vbv_size)
                        .saturating_sub(if idr { 2 } else { 0 })
                        .saturating_add(drop)
                        .clamp(floor, 51)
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
        self.charge(data.len(), Some(data), qp, all_skip, idr)
    }

    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub fn take_repeat_start(&mut self) -> Option<u16> {
        // A reservation belongs to the scheduled P picture. The second
        // half of an accepted pair stays on the committed controller.
        if let AbrFeedback::First { recovery } = self.feedback {
            self.feedback = AbrFeedback::Single;
            Some(recovery)
        } else {
            None
        }
    }

    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub fn accept_abr(
        &mut self,
        bytes: usize,
        qp: u8,
        all_skip: bool,
        idr: bool,
        repeat_start: Option<u16>,
    ) -> bool {
        debug_assert!(self.is_abr());
        let mut next = *self;
        if let Some(recovery) = repeat_start {
            next.start_repeat_pair(recovery);
        }
        if !next.charge(bytes, None, qp, all_skip, idr) {
            return false;
        }
        *self = next;
        true
    }

    fn charge(
        &mut self,
        size: usize,
        data: Option<&mut Vec<u8>>,
        qp: u8,
        all_skip: bool,
        idr: bool,
    ) -> bool {
        let bits = size as u64 * 8;
        if self.peak.is_some_and(|p| bits > p.credit)
            || !self.charge_average(size, data, qp, all_skip, idr)
        {
            return false;
        }
        if let Some(peak) = &mut self.peak {
            let step = peak.commit(bits, self.interval);
            if step != 0 && !idr {
                self.qp = self.qp.max((qp + step).min(51));
            }
        }
        true
    }

    fn charge_average(
        &mut self,
        size: usize,
        data: Option<&mut Vec<u8>>,
        qp: u8,
        all_skip: bool,
        idr: bool,
    ) -> bool {
        let (RateControl::Cbr { bitrate, vbv_size } | RateControl::Abr { bitrate, vbv_size }) =
            self.mode
        else {
            return true;
        };
        let bits = size as u64 * 8;
        if bits > self.credit {
            return false;
        }
        self.applied_bitrate = Some(bitrate);
        let (n, d) = self.interval.ratio();
        let refill = u64::from(n) * u64::from(bitrate) + self.fraction;
        let target = refill / u64::from(d);
        self.fraction = refill % u64::from(d);
        let capacity = u64::from(vbv_size);
        self.credit = self.credit - bits + target;
        let excess = self.credit.saturating_sub(capacity);
        if matches!(self.mode, RateControl::Abr { .. }) {
            self.credit = self.credit.min(capacity);
            if idr {
                self.last_idr_bits = bits;
            }
            if let Some(refresh) = &mut self.refresh {
                if idr {
                    // Leave at least half the bucket available for motion.
                    refresh.bits = bits.min(capacity / 2);
                    refresh.motion = None;
                }
                refresh.skipped = if all_skip {
                    refresh.skipped.saturating_add(1)
                } else {
                    0
                };
            }
            // Repay a burst gradually instead of comparing an IDR with a
            // single P-frame budget. Never let a static run drive QP to zero.
            let debt = capacity - self.credit;
            let feedback = std::mem::replace(&mut self.feedback, AbrFeedback::Single);
            let goal = |frames: u16| target - (debt / u64::from(frames)).min(target / 2);
            let (bits, goal, all_skip) = match feedback {
                AbrFeedback::First { recovery } if !idr => {
                    self.feedback = AbrFeedback::Second {
                        recovery,
                        bits,
                        goal: goal(recovery),
                        all_skip,
                    };
                    // Preserve an actual retry even while deferring the step.
                    self.qp = qp;
                    return true;
                }
                AbrFeedback::Second {
                    recovery,
                    bits: prior,
                    goal: budget,
                    all_skip: skipped,
                } if !idr => (prior + bits, budget + goal(recovery), skipped && all_skip),
                _ => (
                    bits,
                    goal(self.abr.map_or(24, |policy| policy.recovery_frames)),
                    all_skip,
                ),
            };
            let hold = all_skip || self.refresh.is_some_and(|r| self.credit < r.bits);
            let response = self.abr.map(|p| p.response).unwrap_or_default();
            if idr {
                self.inter_rate = InterRate::default();
            } else if response == AbrResponse::Qstep {
                self.qp = self.inter_rate.next(qp, bits, goal, hold);
                return true;
            }
            let step = if idr && response == AbrResponse::Overshoot {
                // Restore the two-step IDR discount. Allow eight nominal
                // frame budgets before charging for the excess.
                2 + overshoot(bits, target * 8, 0, 8)
            } else if idr {
                if bits > target * 16 { 4 } else { 2 }
            } else if bits > goal * 2 && response == AbrResponse::Overshoot {
                overshoot(bits, goal * 2, 3, 9)
            } else if bits > goal * 2 {
                3
            } else if bits > goal * 5 / 4 {
                1
            } else if !hold && bits < goal * 3 / 4 {
                -1
            } else {
                0
            };
            self.qp = (i32::from(qp) + step).clamp(14, 51) as u8;
            return true;
        }
        // Pay for filler before the refill. A one-frame buffer may be
        // a few bits short of rounding up, so use the bytes that fit.
        let room = (self.credit - target) / 8;
        if excess != 0 && room >= 6 {
            let bytes = excess.div_ceil(8).clamp(6, room);
            let data = data.expect("CBR filler destination");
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
fn cbr_never_spends_the_refill_on_a_minimum_size_filler() {
    let mut rc = Controller::new(
        RateControl::Cbr {
            bitrate: 1_670,
            vbv_size: 167,
        },
        TimeBase::new(1, 10).unwrap(),
    )
    .unwrap();
    // Even a single bit over the limit rejects the picture. With 47 bits
    // left, no NAL fits. With 55 bits left, exactly six bytes fit.
    assert!(!rc.accept(&mut vec![0; 21], 26, false, false));
    let mut data = vec![0; 15];
    assert!(rc.accept(&mut data, 26, false, false));
    assert_eq!(data.len(), 15);
    data.pop();
    assert!(rc.accept(&mut data, 26, false, false));
    assert_eq!(&data[14..], &[0, 0, 0, 1, 0x0c, 0x80]);
    assert_eq!(rc.credit, 167);
}

#[test]
fn abr_floor_only_spends_surplus_after_startup() {
    use wmedia_core::{FramePool, Video};
    let size = Video {
        width: 320.try_into().unwrap(),
        height: 240.try_into().unwrap(),
    };
    let mut pool = FramePool::<Yuv420p>::new(size, 1).unwrap();
    let frame = pool.try_acquire().unwrap().freeze();
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 288_000,
            vbv_size: 288_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    // Exactly 1/16 bit per pixel gives a base QP of 27.
    let start = |rc: &Controller| rc.start(&frame.view(), false);
    assert_eq!(start(&rc), 27);
    rc.abr = crate::SearchTuning::live_balanced().abr;
    assert_eq!(start(&rc), 27);
    assert!(rc.accept(&mut vec![0; 100], 15, false, false));
    assert_eq!(start(&rc), 17);
    rc.abr = None;
    assert_eq!(start(&rc), 25);
    rc.abr = Some(Default::default());
    assert_eq!(start(&rc), 25);
    rc.abr.as_mut().unwrap().floor_drop = 51;
    assert_eq!(start(&rc), 14);
    rc.reset();
    assert_eq!(start(&rc), 27);
}

#[test]
fn measured_idr_uses_capacity_and_leaves_feedback_untouched() {
    let interval = TimeBase::new(1, 60).unwrap();
    let mut rate = Controller::new(
        RateControl::Abr {
            bitrate: 80_000,
            vbv_size: 80_000,
        },
        interval,
    )
    .unwrap();
    let before = rate.qp;
    assert_eq!(rate.recheck_idr(0, 22), None);
    assert_eq!(rate.recheck_idr(3_400, 22), None);
    assert_eq!(rate.recheck_idr(6_600, 22), Some(27));
    assert_eq!(rate.recheck_idr(9_000, 48), Some(51));
    assert_eq!(rate.recheck_idr(9_000, 51), None);
    assert_eq!(rate.recheck_idr(9_000, 22), Some(28));
    assert_eq!(rate.recheck_idr(10_001, 22), None);
    assert_eq!((rate.credit, rate.qp), (80_000, before));
    assert!(rate.accept(&mut vec![0; 4_000], 27, false, true));
    assert_eq!(rate.recheck_idr(3_300, 22), None);
    assert_eq!(rate.recheck_idr(6_600, 22), None);
    let fixed = Controller::new(RateControl::Crf(24), interval).unwrap();
    assert_eq!(fixed.recheck_idr(12_000, 22), None);
}

#[test]
fn idr_budget_uses_visible_samples_and_committed_credit() {
    use wmedia_core::{Plane, Video};
    let mut rate = Controller::new(
        RateControl::Abr {
            bitrate: 60_000,
            vbv_size: 60_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    let adjust = |r: &Controller, w: u32, h: u32, qp, pixels: fn(usize, usize) -> u8| {
        let stride = w as usize + 11;
        let mut y = vec![255; stride * (h as usize - 1) + w as usize];
        for (j, row) in y.chunks_mut(stride).enumerate() {
            for (i, v) in row[..w as usize].iter_mut().enumerate() {
                *v = pixels(i, j);
            }
        }
        let uv = Plane {
            data: &[128; 32 * 32],
            stride: 32,
        };
        let planes = [Plane { data: &y, stride }, uv, uv];
        let frame = FrameRef::new(
            Video {
                width: w.try_into().unwrap(),
                height: h.try_into().unwrap(),
            },
            &planes,
        )
        .unwrap();
        r.live_idr_qp(&frame, qp, false)
    };
    let edge = |x: usize, y: usize| {
        if ((x / 8) ^ (y / 8)) & 1 == 0 {
            16
        } else {
            235
        }
    };
    assert_eq!(adjust(&rate, 2, 2, 24, edge), 24);
    assert_eq!(adjust(&rate, 46, 54, 24, |_, _| 0), 24);
    assert_eq!(adjust(&rate, 46, 54, 1, |x, _| x as u8), 0);
    // A fixed sample at the centre of every cell would miss every edge.
    assert_eq!(adjust(&rate, 64, 64, 16, edge), 19);
    assert_eq!(adjust(&rate, 64, 64, 30, |x, _| x as u8), 27);
    assert_eq!(adjust(&rate, 64, 64, 30, |x, _| (x * 6) as u8), 27);
    assert_eq!(rate.credit, 60_000);
    assert!(!rate.accept(&mut vec![0; 7_501], 30, false, true));
    assert_eq!(adjust(&rate, 64, 64, 30, |x, _| x as u8), 27);
    assert!(rate.accept(&mut vec![0; 7_500], 30, false, true));
    assert_eq!(rate.credit, 1_000);
    assert_eq!(adjust(&rate, 64, 64, 30, |x, _| (x * 6) as u8), 33);
    assert_eq!(adjust(&rate, 64, 64, 50, edge), 51);
    rate.reset();
    assert_eq!(adjust(&rate, 64, 64, 30, |x, _| x as u8), 27);
}

#[test]
fn overshoot_feedback_scales_only_large_accepted_packets() {
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 480_000,
            vbv_size: 480_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    rc.abr = Some(crate::tuning::AbrTuning {
        response: AbrResponse::Overshoot,
        // Isolate the packet response from debt recovery.
        recovery_frames: u16::MAX,
        ..Default::default()
    });
    for (idr, bytes, delta) in [
        (true, 8_000, 2),
        (true, 16_000, 8),
        (true, 32_000, 10),
        (false, 500, -1),
        (false, 1_000, 0),
        (false, 2_000, 1),
        (false, 2_001, 3),
        (false, 4_000, 6),
        (false, 8_000, 9),
    ] {
        rc.reset();
        assert!(rc.accept(&mut vec![0; bytes], 28, false, idr));
        assert_eq!(i32::from(rc.qp), 28 + delta);
    }
    rc.reset();
    rc.start_repeat_pair(u16::MAX);
    assert!(rc.accept(&mut vec![0; 7_500], 28, false, false));
    assert_eq!(rc.qp, 28);
    let credit = rc.credit;
    assert!(!rc.accept(&mut vec![0; 60_001], 49, false, false));
    assert!(rc.expects_repeat());
    assert_eq!((rc.qp, rc.credit), (28, credit));
    assert!(rc.accept(&mut vec![0; 500], 28, false, false));
    assert_eq!(rc.qp, 34);
    assert!(!rc.expects_repeat());
    assert_eq!(rc.inter_rate.0, 0);
}

#[test]
fn overshoot_uses_half_step_boundaries_and_saturates() {
    for q in 0..9 {
        let threshold = midpoint(q);
        assert_eq!(overshoot(threshold - 1, 1 << 24, 0, 9), i32::from(q));
        assert_eq!(overshoot(threshold, 1 << 24, 0, 9), i32::from(q) + 1);
    }
    assert_eq!(overshoot(125_000_000, 48, 3, 9), 9);
    assert_eq!(overshoot(62_500_000, 8 * 62_500_000, 0, 8), 0);
}

#[test]
fn inter_rate_tracks_packet_work_in_quantization_units() {
    for qp in 14..=51 {
        let mut model = InterRate::default();
        assert_eq!(model.next(qp, 10_000, 10_000, false), qp);
        let prior = model.0;
        // Doubling the step and halving the packet preserves complexity.
        if qp <= 45 {
            assert_eq!(model.next(qp + 6, 5_000, 5_000, false), qp + 6);
            assert_eq!(model.0, prior);
        }
        assert_eq!(model.next(qp, 125_000_000, 48, false), (qp + 4).min(51));
    }
    for hold in [false, true] {
        let mut model = InterRate::default();
        for _ in 0..16 {
            assert_eq!(model.next(51, 125_000_000, 125_000_000, hold), 51);
        }
        assert_eq!(
            model.next(51, 48, 125_000_000, hold),
            if hold { 51 } else { 49 }
        );
    }
    assert_eq!(InterRate::default().next(0, 48, 48, false), 14);
}

#[test]
fn only_accepted_inter_packets_train_the_rate_model() {
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 600_000,
            vbv_size: 600_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    rc.abr = Some(crate::tuning::AbrTuning {
        response: AbrResponse::Qstep,
        ..Default::default()
    });
    rc.start_repeat_pair(60);
    assert!(rc.accept(&mut vec![0; 1500], 28, false, false));
    assert_eq!(rc.inter_rate.0, 0);
    assert!(rc.accept(&mut vec![0; 1000], 28, false, false));
    let prior = rc.inter_rate.0;
    assert_ne!(prior, 0);
    let credit = rc.credit;
    assert!(!rc.accept(&mut vec![0; 75_001], 51, false, false));
    assert_eq!((rc.credit, rc.inter_rate.0), (credit, prior));
    assert!(rc.accept(&mut vec![0; 1500], 30, false, true));
    assert_eq!(rc.inter_rate.0, 0);
    assert!(rc.accept(&mut vec![0; 1000], 30, false, false));
    assert_ne!(rc.inter_rate.0, 0);
    rc.set_bitrate(300_000).unwrap();
    assert_eq!(rc.inter_rate.0, 0);
    assert!(rc.accept(&mut vec![0; 500], 32, false, false));
    assert_ne!(rc.inter_rate.0, 0);
    rc.reset();
    assert_eq!(rc.inter_rate.0, 0);
}

#[test]
fn transition_credit_estimates_only_committed_refreshes() {
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 60_000,
            vbv_size: 60_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    assert!(rc.needs_transition_credit());
    assert!(rc.accept(&mut vec![0; 1_000], 30, false, true));
    assert!(!rc.needs_transition_credit());
    assert_eq!(rc.credit, 53_000);
    assert!(!rc.accept(&mut vec![0; 7_000], 30, false, true));
    assert!(rc.set_bitrate(0).is_err());
    assert!(!rc.needs_transition_credit());
    assert!(rc.accept(&mut vec![0; 875], 30, false, false));
    assert_eq!(rc.credit, 47_000);
    assert!(rc.needs_transition_credit());
    assert!(!rc.needs_still_credit());
    assert_eq!(rc.payload_limit(2), 47_000 / 8 - 2);
    rc.credit += 1;
    assert!(!rc.needs_transition_credit());
    rc.set_bitrate(30_000).unwrap();
    assert!(rc.needs_transition_credit());
    assert!(rc.accept(&mut vec![0; 100], 30, false, true));
    assert!(!rc.needs_transition_credit());
    rc.reset();
    assert!(rc.needs_transition_credit());
}

#[test]
fn abr_ceiling_releases_with_credit_without_changing_the_packet_limit() {
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 600_000,
            vbv_size: 600_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    rc.qp = 51;
    assert_eq!(rc.abr_qp(600_000), 51);
    rc.abr = Some(Default::default());
    for (percent, qp) in [(100, 43), (60, 43), (55, 43), (54, 44), (36, 47), (12, 51)] {
        rc.credit = 6000 * percent;
        assert_eq!(rc.abr_qp(600_000), qp);
        let limit = rc.payload_limit(0);
        assert!(!rc.accept(&mut vec![0; limit + 1], 51, false, false));
        assert_eq!(rc.payload_limit(0), limit);
        assert_eq!(rc.qp, 51);
    }
    rc.reset();
    rc.qp = 50;
    assert_eq!(rc.abr_qp(600_000), 43);
}

#[test]
fn live_pairing_still_requires_half_a_buffer() {
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 600_000,
            vbv_size: 600_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    rc.qp = 40;
    let ceilings = [32, 40];
    assert!(!rc.pair_allowed(ceilings, false, 3, None));
    assert!(rc.pair_allowed(ceilings, true, 3, None));
    rc.qp = 41;
    assert!(!rc.pair_allowed(ceilings, true, 3, None));
    rc.qp = 40;
    rc.credit = 299_999;
    assert!(!rc.pair_allowed(ceilings, true, 3, None));
    rc.credit += 1;
    assert!(rc.pair_allowed(ceilings, true, 3, None));
}

#[test]
fn extra_live_pairing_headroom_needs_one_group_or_half_the_peak_buffer() {
    let mode = RateControl::Abr {
        bitrate: 192_000,
        vbv_size: 192_000,
    };
    for (buffer_bits, bytes, allowed) in [
        (47_999, 4_000, false),
        (48_000, 4_000, true),
        (48_001, 4_000, true),
        (71_999, 6_000, false),
        (72_000, 6_000, true),
        (72_001, 6_000, true),
    ] {
        let mut rc = Controller::new(mode, TimeBase::new(1, 30).unwrap()).unwrap();
        rc.set_peak(Some(wmedia_h264::Vbv {
            bitrate: 240_000,
            buffer_bits,
        }))
        .unwrap();
        // After the 8,000-bit refill, test both sides of half a small
        // bucket or four intervals of peak credit in a larger bucket.
        assert!(rc.accept(&mut vec![0; bytes], 40, false, false));
        let skip = crate::tuning::VbvSkip::default();
        rc.qp = skip.first_qp - 1;
        assert!(rc.pair_allowed([32, 51], true, 3, Some(skip)));
        rc.qp += 1;
        assert_eq!(rc.pair_allowed([32, 51], true, 3, Some(skip)), allowed);
        assert!(rc.pair_allowed([32, 51], true, 1, Some(skip)));
        assert!(rc.pair_allowed([32, 51], true, 3, None));
        assert!(rc.pair_allowed([rc.qp, 51], true, 3, Some(skip)));
        assert!(rc.accept(&mut vec![0; 999], 40, false, false));
        rc.qp = skip.first_qp;
        assert!(rc.pair_allowed([32, 51], true, 3, Some(skip)));
    }
}

#[test]
fn skip_budget_requires_both_low_credit_and_coarse_qp() {
    let policy = crate::tuning::VbvSkip::default();
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 600_000,
            vbv_size: 600_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    assert_eq!(rc.skip_mse(51, policy, 0, 1), 0);
    rc.credit = 150_000;
    assert_eq!(rc.skip_mse(51, policy, 0, 1), 0);
    rc.credit = 75_000;
    assert_eq!(rc.skip_mse(45, policy, 0, 1), 0);
    assert_eq!(rc.skip_mse(46, policy, 0, 1), 8 * 8);
    assert_eq!(rc.skip_mse(51, policy, 0, 1), 48 * 48);
    rc.credit = 0;
    assert_eq!(rc.skip_mse(51, policy, 0, 1), 96 * 96);
    rc.mode = RateControl::Cbr {
        bitrate: 600_000,
        vbv_size: 600_000,
    };
    assert_eq!(rc.skip_mse(51, policy, 0, 1), 0);
    rc.mode = RateControl::Crf(51);
    assert_eq!(rc.skip_mse(51, policy, 0, 1), 0);
}

#[test]
fn skip_budget_tracks_low_credit_in_either_bucket() {
    let policy = crate::tuning::VbvSkip::default();
    let interval = TimeBase::new(1, 30).unwrap();
    let abr = |bitrate, vbv_size| {
        Controller::new(RateControl::Abr { bitrate, vbv_size }, interval).unwrap()
    };
    // The same tight bucket, alone, as the peak or as the average. A
    // packet spending all but four bits leaves just over one refill in it.
    for (bitrate, rmse) in [(30_000, 44), (36_000, 34), (60_000, 0)] {
        let mut single = abr(bitrate, 7_500);
        let mut tight_peak = abr(30_000, 30_000);
        tight_peak
            .set_peak(Some(wmedia_h264::Vbv {
                bitrate,
                buffer_bits: 7_500,
            }))
            .unwrap();
        let mut tight_average = single;
        tight_average
            .set_peak(Some(wmedia_h264::Vbv {
                bitrate: 60_000,
                buffer_bits: 30_000,
            }))
            .unwrap();
        for rc in [&mut single, &mut tight_peak, &mut tight_average] {
            assert!(rc.accept(&mut vec![0; 937], 51, false, false));
            assert_eq!(rc.available(), 4 + u64::from(bitrate / 30));
            let too_large = rc.payload_limit(0) + 1;
            assert!(!rc.accept(&mut vec![0; too_large], 51, false, false));
            assert_eq!(rc.skip_mse(45, policy, 0, 1), 0);
            assert_eq!(rc.skip_mse(51, policy, 0, 1), rmse * rmse);
            assert!(rc.accept(&mut vec![0; 10], 51, true, false));
            assert_eq!(rc.skip_mse(51, policy, 0, 1), 0);
        }
    }
}

#[test]
fn a_pending_idr_can_raise_an_active_dual_bucket_skip_allowance_at_qp_51() {
    let policy = crate::tuning::VbvSkip::default();
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 60_001,
            vbv_size: 40_000,
        },
        TimeBase::new(1, 30).unwrap(),
    )
    .unwrap();
    assert!(rc.accept(&mut vec![0; 2_250], 40, false, true));
    // Five more refills of at most 2,001 bits each. Even with no
    // intervening packets, the 18,000-bit refresh is one bit short.
    rc.credit = 7_994;
    let normal = rc.skip_mse(51, policy, 55, 60);
    assert_eq!(normal, 19 * 19);
    rc.set_peak(Some(wmedia_h264::Vbv {
        bitrate: 90_000,
        buffer_bits: 30_000,
    }))
    .unwrap();
    assert_eq!(rc.skip_mse(51, policy, 55, 60), 96 * 96);
    assert_eq!(rc.payload_limit(0), 7_994 / 8);
    assert_eq!(rc.skip_mse(51, policy, 54, 60), normal);
    assert_eq!(rc.skip_mse(50, policy, 55, 60), 15 * 15);
    rc.credit += 1;
    assert_eq!(rc.skip_mse(51, policy, 55, 60), normal);
    rc.credit = 10_000;
    assert_eq!(rc.skip_mse(51, policy, 59, 60), 0);
    rc.credit = 7_994;
    rc.set_bitrate(60_000).unwrap();
    assert_eq!(rc.skip_mse(51, policy, 55, 60), normal);
}

#[test]
fn motion_rise_uses_only_preceding_samples_and_limits_the_qp_step() {
    let mut r = Refresh {
        bits: 100,
        ..Default::default()
    };
    assert_eq!(r.observe(16, 100), 0);
    assert_eq!(r.observe(48, 100), 0);
    let mut ample = r;
    assert_eq!(ample.observe(240, 200), 0);
    assert_eq!(ample.observe(240, 100), 0);
    assert_eq!(r.observe(240, 199), 3);
    assert_eq!(r.observe(240, 100), 0);
    // A duplicate between two comparable high-motion frames must not
    // create another large correction.
    for _ in 0..16 {
        assert_eq!(r.observe(240, 100), 0);
    }
    assert_eq!(r.observe(0, 100), 0);
    assert_eq!(r.observe(240, 100), 0);
    let mut cut = Refresh {
        bits: 100,
        ..Default::default()
    };
    assert_eq!(cut.observe(0, 100), 0);
    assert_eq!(cut.observe(255 * 16, 100), 12);
}

#[test]
fn refresh_reserve_is_soft_transactional_and_resettable() {
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 600_000,
            vbv_size: 600_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    let policy = crate::tuning::VbvSkip {
        reserve_idr: true,
        ..Default::default()
    };
    rc.reserve_idr(true);
    // The first IDR costs more than half the capacity. Reserve at most
    // half. At the midpoint of the GOP, only half of that is accrued.
    assert!(rc.accept(&mut vec![0; 50_000], 40, false, true));
    assert_eq!(rc.credit, 210_000);
    assert_eq!(rc.refresh.unwrap().bits, 300_000);
    assert_eq!(rc.skip_mse(51, policy, 0, 60), 0);
    assert_eq!(rc.skip_mse(51, policy, 30, 60), 57 * 57);
    assert_eq!(rc.skip_mse(51, policy, 59, 60), 96 * 96);
    assert_eq!(rc.payload_limit(5), 26_245);
    assert!(!rc.accept(&mut vec![0; 26_251], 51, false, true));
    assert_eq!(rc.credit, 210_000);
    assert_eq!(rc.refresh.unwrap().bits, 300_000);
    assert!(rc.accept(&mut vec![0; 25_000], 51, false, false));
    assert_eq!(rc.credit, 20_000);
    // A cheap coded picture cannot immediately spend the reserve by
    // lowering QP. Real all-skip streaks independently tighten the probe.
    assert!(rc.accept(&mut vec![0; 100], 48, false, false));
    assert_eq!(rc.qp, 48);
    for divisor in [1, 2, 4] {
        assert!(rc.accept(&mut vec![0; 100], 51, true, false));
        assert_eq!(rc.skip_mse(51, policy, 59, 60), 96 * 96 / divisor);
    }
    assert!(rc.accept(&mut vec![0; 100], 51, false, false));
    assert_eq!(rc.skip_mse(51, policy, 59, 60), 96 * 96);
    assert!(rc.accept(&mut vec![0; 1000], 40, false, true));
    assert_eq!(rc.refresh.unwrap().bits, 8000);
    rc.reset();
    assert_eq!(rc.credit, 600_000);
    assert_eq!(rc.refresh.unwrap().bits, 0);
    assert_eq!(rc.refresh.unwrap().skipped, 0);
    rc.reserve_idr(false);
    assert!(rc.refresh.is_none());
}

#[test]
fn repeat_feedback_pools_cost_but_never_borrows_packet_credit() {
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 60_001,
            vbv_size: 2_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    rc.start_repeat_pair(60);
    assert!(!rc.accept(&mut vec![0; 251], 28, false, false));
    assert_eq!((rc.credit, rc.fraction), (2_000, 0));
    // The accepted retry spends 1,600 bits. Defer the upward step.
    assert!(rc.accept(&mut vec![0; 200], 32, false, false));
    assert_eq!((rc.credit, rc.fraction, rc.qp), (1_400, 1, 32));
    assert!(rc.expects_repeat());
    assert!(!rc.accept(&mut vec![0; 176], 32, false, false));
    assert_eq!((rc.credit, rc.fraction), (1_400, 1));
    assert!(rc.expects_repeat());
    // A successful 400-bit repeat now balances the two-frame cost.
    assert!(rc.accept(&mut vec![0; 50], 32, false, false));
    assert_eq!((rc.credit, rc.fraction, rc.qp), (2_000, 2, 32));
    assert!(!rc.expects_repeat());
    for skipped in [false, true] {
        rc.start_repeat_pair(60);
        assert!(rc.accept(&mut vec![0; 20], 32, skipped, false));
        assert!(rc.accept(&mut vec![0; 20], 32, true, false));
        assert_eq!(rc.qp, if skipped { 32 } else { 31 });
    }
    rc.start_repeat_pair(60);
    assert!(rc.accept(&mut vec![0; 20], 32, true, false));
    assert!(rc.set_bitrate(0).is_err());
    assert!(rc.expects_repeat());
    let pending = rc;
    rc.set_bitrate(30_000).unwrap();
    assert!(!rc.expects_repeat());
    rc = pending;
    rc.reset();
    assert!(!rc.expects_repeat());
    rc = pending;
    assert!(rc.accept(&mut vec![0; 50], 30, false, true));
    assert!(!rc.expects_repeat());
    assert_eq!(rc.qp, 32);
}

#[test]
fn overflow_skip_only_commits_one_affordable_p_picture() {
    use crate::{H264Config, H264Encoder, Profile, Tools, tuning::VbvSkip};
    use wmedia_core::{Encoder, FramePool, Output, SubmitError, Video};

    let size = Video {
        width: 64.try_into().unwrap(),
        height: 64.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 60).unwrap();
    let run = |retry: bool, credit: u64| {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(60),
                tools: Tools {
                    mode_decision: true,
                    ..Default::default()
                },
                ..H264Config::basic(RateControl::Abr {
                    bitrate: 600_000,
                    vbv_size: 600_000,
                })
            },
            size,
            time,
            time,
        )
        .unwrap();
        let mut tuning = enc.config().search;
        tuning.vbv_skip = retry.then_some(VbvSkip {
            after_overflow: true,
            ..Default::default()
        });
        enc.change(|c| c.search = tuning).unwrap();
        let mut pool = FramePool::new(size, 2).unwrap();
        let mut first = pool.try_acquire().unwrap();
        first.plane_mut(0).unwrap().0.fill(100);
        enc.send(first.freeze()).unwrap();
        assert!(matches!(enc.receive(), Ok(Output::Ready(_))));
        enc.rate.credit = credit;
        enc.rate.qp = 51;
        let mut next = pool.try_acquire().unwrap();
        for (i, y) in next.plane_mut(0).unwrap().0.iter_mut().enumerate() {
            *y = if i % 2 == 0 { 48 } else { 152 };
        }
        let result = match enc.send(next.freeze()) {
            Err(SubmitError::Failed(_, Error::BufferExceeded)) => {
                assert_eq!(enc.rate.credit, credit);
                None
            }
            Ok(()) => {
                let Output::Ready(p) = enc.receive().unwrap() else {
                    panic!()
                };
                assert_eq!(enc.rate.credit, credit - 8 * p.data.len() as u64 + 10_000);
                Some(p.data)
            }
            _ => panic!(),
        };
        (result, enc.rate)
    };
    let (normal, _) = run(false, 40_000);
    assert!(normal.is_some());
    let (unchanged, rc) = run(true, 40_000);
    assert_eq!(normal, unchanged);
    assert!(!rc.skip_recovery);
    assert!(run(false, 512).0.is_none());
    let (packet, mut rc) = run(true, 512);
    assert!(packet.is_some() && rc.skip_recovery);
    rc.set_bitrate(300_000).unwrap();
    assert!(!rc.skip_recovery);
    let (failed, rc) = run(true, 8);
    assert!(failed.is_none() && !rc.skip_recovery);
}

#[test]
fn still_savings_respect_buffer_threshold_and_qp_headroom() {
    use wmedia_core::{FramePool, Video};
    let mut pool = FramePool::<Yuv420p>::new(
        Video {
            width: 32.try_into().unwrap(),
            height: 18.try_into().unwrap(),
        },
        1,
    )
    .unwrap();
    let input = pool.try_acquire().unwrap().freeze();
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 60_000,
            vbv_size: 60_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    rc.applied_bitrate = Some(60_000);
    for (credit, qp, expected) in [
        (39_001, 22, 0),
        (39_000, 22, 8),
        (32_000, 31, 3),
        (20_000, 45, 0),
    ] {
        rc.credit = credit;
        rc.qp = qp;
        assert_eq!(rc.needs_still_credit(), credit <= 39_000);
        assert_eq!(rc.still_offset(&input.view()), expected);
        assert_eq!((rc.credit, rc.qp), (credit, qp));
    }
}

#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
#[test]
fn queued_repeat_reservations_survive_retries_without_advancing_feedback() {
    let mut rc = Controller::new(
        RateControl::Abr {
            bitrate: 60_001,
            vbv_size: 2_000,
        },
        TimeBase::new(1, 60).unwrap(),
    )
    .unwrap();
    rc.start_repeat_pair(60);
    let start = rc.take_repeat_start();
    assert_eq!(start, Some(60));
    assert_eq!(rc.take_repeat_start(), None);
    let mut forecast = rc;
    assert!(forecast.accept_abr(200, 32, false, false, start));
    assert!(forecast.expects_repeat());
    assert!(forecast.accept_abr(50, 32, false, false, None));
    assert!(!rc.accept_abr(251, 28, false, false, start));
    assert!(matches!(rc.feedback, AbrFeedback::Single));
    assert_eq!((rc.credit, rc.fraction), (2_000, 0));
    assert!(rc.accept_abr(200, 32, false, false, start));
    assert_eq!(rc.take_repeat_start(), None);
    assert!(!rc.accept_abr(176, 32, false, false, None));
    assert!(rc.expects_repeat());
    assert!(rc.accept_abr(50, 32, false, false, None));
    assert!(!rc.expects_repeat());
    assert_eq!(
        (rc.credit, rc.fraction, rc.qp),
        (forecast.credit, forecast.fraction, forecast.qp)
    );
}

#[test]
fn peak_limit_bounds_bursts_without_touching_the_average() {
    let interval = TimeBase::new(1, 10).unwrap();
    let mode = RateControl::Abr {
        bitrate: 100_000,
        vbv_size: 400_000,
    };
    let limit = |bitrate, buffer_bits| {
        Some(wmedia_h264::Vbv {
            bitrate,
            buffer_bits,
        })
    };
    let mut rc = Controller::new(mode, interval).unwrap();
    assert!(rc.set_peak(limit(99_999, 200_000)).is_err());
    assert!(rc.set_peak(limit(200_000, 19_999)).is_err());
    rc.set_peak(limit(200_000, 100_000)).unwrap();
    assert!(rc.set_bitrate(200_001).is_err());
    // The average could pay for this packet, the peak could not.
    assert!(!rc.accept(&mut vec![0; 12_501], 30, false, false));
    assert!(rc.accept(&mut vec![0; 12_500], 30, false, false));
    assert_eq!((rc.available(), rc.credit), (20_000, 310_000));
    assert!(rc.qp >= 32);
    // Twenty kilobits per frame is exactly the peak rate. It lasts until
    // the average runs out after another 31 frames.
    let mut frames = 0;
    while rc.accept(&mut vec![0; 2_500], 30, false, false) {
        frames += 1;
    }
    assert_eq!(frames, 30);
    assert_eq!(rc.available(), 10_000);
    rc.reset();
    assert_eq!(rc.available(), 100_000);
    rc.set_peak(None).unwrap();
    assert_eq!(rc.available(), 400_000);
    for mode in [
        RateControl::Crf(24),
        RateControl::Cbr {
            bitrate: 100_000,
            vbv_size: 100_000,
        },
    ] {
        let mut other = Controller::new(mode, interval).unwrap();
        assert!(other.set_peak(limit(200_000, 200_000)).is_err());
    }
}

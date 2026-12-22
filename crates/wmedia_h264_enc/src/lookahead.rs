//! Bounded display-order analysis shared by streaming and recording.
use super::{Analysis, Error, Frame, H264Encoder, Output, Packet, Slice, Video, Yuv420p};
use std::collections::VecDeque;
mod temporal;
pub(crate) use temporal::Adjusted;
mod tree;
pub(crate) use tree::MotionPath;
pub use tree::{InputAnalyzer, PreparedFrame};

/// Frame buffering policy, independent of profile and search effort.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EncodingMode {
    /// Emit the accepted frame immediately.
    #[default]
    ZeroLatency,
    /// Keep ten future frames for streaming decisions.
    Live,
    /// Inspect up to forty future frames for recording.
    Recording,
}

impl EncodingMode {
    /// Maximum IDR spacing in frames for the constant-rate product presets.
    ///
    /// Round down to stay within two seconds for streaming or four seconds
    /// for recording. Returns `None` if no whole frame fits or the result
    /// exceeds `u32`. Pass this explicitly to the encoder constructor.
    pub fn recommended_keyframe_interval(
        self,
        frame_interval: wmedia_core::TimeBase,
    ) -> Option<u32> {
        let seconds = match self {
            Self::ZeroLatency | Self::Live => 2,
            Self::Recording => 4,
        };
        let (ticks, scale) = frame_interval.ratio();
        let frames = seconds * u64::from(scale) / u64::from(ticks);
        u32::try_from(frames).ok().filter(|&n| n != 0)
    }

    /// Future frames needed before steady-state output.
    pub const fn lookahead(self) -> usize {
        match self {
            Self::ZeroLatency => 0,
            Self::Live => 10,
            Self::Recording => 40,
        }
    }
}

#[test]
fn keyframe_limits_use_the_exact_frame_interval() {
    use wmedia_core::TimeBase;
    for (num, den, streaming, recording) in [
        (25, 1, 50, 100),
        (30, 1, 60, 120),
        (60, 1, 120, 240),
        (30000, 1001, 59, 119),
        (60000, 1001, 119, 239),
    ] {
        let interval = TimeBase::new(den, num).unwrap();
        for mode in [EncodingMode::ZeroLatency, EncodingMode::Live] {
            assert_eq!(
                mode.recommended_keyframe_interval(interval),
                Some(streaming)
            );
        }
        assert_eq!(
            EncodingMode::Recording.recommended_keyframe_interval(interval),
            Some(recording)
        );
    }
    for interval in [TimeBase::new(5, 1), TimeBase::new(1, u32::MAX)] {
        assert_eq!(
            EncodingMode::Recording.recommended_keyframe_interval(interval.unwrap()),
            None
        );
    }
}

const W: usize = 32;
const H: usize = 18;
// Mean absolute change on the preview grid. B groups must not cross
// such a step, even at the far end of a multi-picture group.
const LARGE_CHANGE: u32 = 32;

// Bounded work even at high resolutions. Sample a centered 2x2 patch per
// cell. Compare both position and the overall distribution for hard cuts.
struct Preview {
    luma: [u8; W * H],
    hist: [u16; 16],
}

// Centered sums scaled by the number of samples. The products of
// variances can exceed i64 even on the small preview grid.
struct Moments {
    first: i64,
    second: i64,
    covariance: i64,
}

impl Moments {
    fn correlated(&self, numerator: i128, denominator: i128) -> bool {
        self.covariance > 0
            && denominator * i128::from(self.covariance).pow(2)
                >= numerator * i128::from(self.first) * i128::from(self.second)
    }
}

impl Preview {
    fn new(input: &Frame<Yuv420p>) -> Self {
        Self::sample(input, false)
    }

    fn sample(input: &Frame<Yuv420p>, stagger: bool) -> Self {
        let frame = input.view();
        let y = frame.plane(0).expect("I420 luma");
        let size = frame.size();
        let width = size.width.get() as usize;
        let height = size.height.get() as usize;
        let mut hist = [0; 16];
        let luma = std::array::from_fn(|i| {
            let (x, row) = if stagger {
                // Jitter within each cell. Repeating lines or glyphs can
                // alias with a grid that always samples the cell center.
                (
                    (i % W * 32 + (i / W * 17 + i % W * 7) % 32) * (width - 1) / (W * 32),
                    (i / W * 32 + i * 11 % 32) * (height - 1) / (H * 32),
                )
            } else {
                (
                    ((2 * (i % W) + 1) * width / (2 * W)).min(width - 2),
                    ((2 * (i / W) + 1) * height / (2 * H)).min(height - 2),
                )
            };
            let pos = row * y.stride + x;
            let pair = |k: usize| u16::from(y.data[k]) + u16::from(y.data[k + 1]);
            let avg = ((pair(pos) + pair(pos + y.stride) + 2) / 4) as u8;
            hist[usize::from(avg / 16)] += 1;
            avg
        });
        Self { luma, hist }
    }

    fn distance(&self, other: &Self) -> u32 {
        self.luma
            .iter()
            .zip(&other.luma)
            .map(|(a, b)| u32::from(a.abs_diff(*b)))
            .sum::<u32>()
            / (W * H) as u32
    }

    fn moving_between(&self, past: &Self, next: &Self, floor: u32, recording: bool) -> bool {
        if past.distance(self) > floor && self.distance(next) > floor {
            return true;
        }
        // The mean rounds down. A small object can move on both steps
        // yet register as still on one of them. Compare actual samples
        // for the net change too, excluding a return to the old picture.
        recording
            && floor == 0
            && past.luma != self.luma
            && self.luma != next.luma
            && past.luma != next.luma
    }

    // Measure local gradients at the preview positions in the current
    // source. A translation over smooth regions can be much more expensive
    // than predicting them spatially. Accumulate before dividing so a
    // small change in a nearly flat picture does not dominate the ratio.
    fn changes_faster_than_detail(
        &self,
        previous: &Self,
        input: &Frame<Yuv420p>,
        percent: u16,
    ) -> bool {
        let change = self.distance(previous);
        if change == 0 {
            return false;
        }
        let frame = input.view();
        let y = frame.plane(0).expect("I420 luma");
        let size = frame.size();
        let width = size.width.get() as usize;
        let height = size.height.get() as usize;
        let mut detail = 0u64;
        for i in 0..W * H {
            let x = ((2 * (i % W) + 1) * width / (2 * W)).min(width - 2);
            let row = ((2 * (i / W) + 1) * height / (2 * H)).min(height - 2);
            let pixel = y.data[row * y.stride + x];
            let right = y.data[row * y.stride + (x + 4).min(width - 1)];
            let below = y.data[(row + 4).min(height - 1) * y.stride + x];
            detail += u64::from(pixel.abs_diff(right)) + u64::from(pixel.abs_diff(below));
        }
        u64::from(change) * 200 * (W * H) as u64 >= detail * u64::from(percent)
    }

    fn cut(&self, other: &Self) -> bool {
        let change: usize = self
            .hist
            .iter()
            .zip(&other.hist)
            .map(|(a, b)| usize::from(a.abs_diff(*b)))
            .sum();
        change > W * H && self.distance(other) > 32
    }

    fn moments(&self, next: &Self) -> Moments {
        let (mut a, mut b, mut aa, mut bb, mut ab) = (0i64, 0i64, 0i64, 0i64, 0i64);
        for (&x, &y) in self.luma.iter().zip(&next.luma) {
            let (x, y) = (i64::from(x), i64::from(y));
            a += x;
            b += y;
            aa += x * x;
            bb += y * y;
            ab += x * y;
        }
        let n = (W * H) as i64;
        Moments {
            first: n * aa - a * a,
            second: n * bb - b * b,
            covariance: n * ab - a * b,
        }
    }

    // A global gain or offset can move most of the histogram while
    // preserving the layout. Require texture in both pictures and at
    // least 85% of the variance explained by an affine luma mapping.
    fn exposure_change(&self, next: &Self) -> bool {
        let n = (W * H) as i64;
        let m = self.moments(next);
        m.first.min(m.second) >= n * n * 32 && m.correlated(17, 20)
    }

    // A new layout can have the same histogram. Require a stable successor
    // in the same control interval to distinguish it from a flash or pan.
    fn settled_cut(&self, current: &Self, next: Option<&Entry>) -> bool {
        self.distance(current) >= 40
            && next
                .is_some_and(|n| !n.force && n.rate.is_none() && current.distance(&n.preview) <= 4)
    }

    // A cut with similar histograms changes the layout in both directions.
    // Require an isolated jump, allowing some motion in the new scene.
    fn layout_cut(
        &self,
        prior: Option<&Self>,
        current: &Self,
        next: &Self,
        sources: Option<(&Frame<Yuv420p>, &Frame<Yuv420p>)>,
    ) -> bool {
        let jump = self.distance(current);
        if jump < 10 || self.cut(current) {
            return false;
        }
        let isolated = jump >= LARGE_CHANGE
            && current.distance(next) * 3 <= jump
            && prior.is_none_or(|p| p.distance(self) * 2 <= jump);
        // Allow dim cuts in Recording CRF. Across the cut, positive
        // correlation must be below 0.2. On either side a third of
        // the variance must still be explained by the adjacent frame.
        let disconnected = sources.is_some()
            && prior.is_some()
            && !self.moments(current).correlated(1, 25)
            && {
                let after = current.moments(next);
                after.correlated(1, 3)
                    && (isolated
                        || after.first.max(after.second) <= 2 * after.first.min(after.second))
            }
            && prior.is_some_and(|p| p.moments(self).correlated(1, 3));
        if !isolated && !disconnected {
            return false;
        }
        // Discount global exposure steps. A flash returning to the old
        // scene fails the successor test, its return fails the prior test.
        let bias: i32 = self
            .luma
            .iter()
            .zip(&current.luma)
            .map(|(&a, &b)| i32::from(a) - i32::from(b))
            .sum();
        if !disconnected && bias.unsigned_abs() * 2 > jump * (W * H) as u32 {
            return false;
        }
        // Reject abrupt pans when a small translation explains most of
        // the change. Only search the preview on the rare candidate jump.
        for dy in 0..=4 {
            for dx in 0..=4 {
                let mut error = 0;
                for y in 0..H - 4 {
                    let a = (y + 2) * W + 2;
                    let b = (y + dy) * W + dx;
                    for x in 0..W - 4 {
                        error += u32::from(self.luma[a + x].abs_diff(current.luma[b + x]));
                    }
                }
                if 2 * error < jump * ((W - 4) * (H - 4)) as u32 {
                    return false;
                }
            }
        }
        // Confirm only a surviving candidate against the source frames.
        if let Some((before, after)) = sources {
            let a = Self::sample(before, true);
            let b = Self::sample(after, true);
            return !a.moments(&b).correlated(1, 25);
        }
        true
    }
}

struct Entry {
    prefer_intra: bool,
    scroll: bool,
    frame: Frame<Yuv420p>,
    preview: Preview,
    analysis: tree::Field,
    force: bool,
    rate: Option<u32>,
    dts: Option<i64>,
}

pub(super) struct Lookahead {
    mode: EncodingMode,
    queue: VecDeque<Entry>,
    previous: Option<Preview>,
    moving_gop: bool,
    pub next_rate: Option<u32>,
    last_pts: Option<i64>,
    earlier_pts: Option<i64>,
    // A published plan and the number of B pictures yet to emit.
    // Group, remaining B pictures and the QP credit of their anchor.
    pending: Option<(crate::dpb::Group, usize, i8)>,
    target: temporal::Target,
    max_b: usize,
    tree: Option<tree::Tree>,
    deferred: Option<tree::AnalysisOptions>,
}

impl Lookahead {
    pub fn full(&self) -> bool {
        self.queue.len() > self.mode.lookahead()
    }

    // Reserve decode slots in display order. A pair exchanges frame ownership
    // while its slots stay in order, including irregular capture intervals.
    pub fn decode_time(&self, pts: Option<i64>, step: Option<i64>, pyramid: bool) -> Option<i64> {
        let pts = pts?;
        match self.last_pts {
            Some(last) if pts <= last => None,
            Some(last) if pyramid => self.earlier_pts.or_else(|| last.checked_sub(step?)),
            Some(last) => Some(last),
            None => pts.checked_sub(step.filter(|&n| n > 0)?.checked_mul(if pyramid {
                2
            } else {
                1
            })?),
        }
    }

    fn motion_groups(&self, policy: &crate::Tuning) -> bool {
        self.mode == EncodingMode::Recording
            && self.max_b == 3
            && self.tree.is_some()
            && policy.groups.motion_groups
    }

    pub fn push(
        &mut self,
        prepared: PreparedFrame,
        force: bool,
        [pts, dts]: [Option<i64>; 2],
        tuning: &crate::Tuning,
        plan: bool,
        overlap: bool,
    ) {
        let (frame, pair) = prepared.split();
        self.earlier_pts = self.last_pts;
        self.last_pts = pts;
        let preview = Preview::new(&frame);
        // The last queued picture now has a successor. Confirm a layout
        // change before it can be selected as a B picture or future anchor.
        if self.mode == EncodingMode::Recording && !force && self.next_rate.is_none() {
            let mut tail = self.queue.iter_mut().rev();
            if let (Some(current), Some(old)) = (tail.next(), tail.next())
                && !current.force
                && current.rate.is_none()
                && old.preview.layout_cut(
                    tail.next().map(|e| &e.preview),
                    &current.preview,
                    &preview,
                    plan.then_some((&old.frame, &current.frame)),
                )
            {
                current.force = true;
                if let Some(tree) = &mut self.tree {
                    tree.input.start_scene(&mut current.analysis);
                }
            }
        }
        let costs = plan && !self.motion_groups(tuning);
        let analysis = self
            .tree
            .as_mut()
            .map_or_else(tree::Field::default, |tree| {
                let boundary = force
                    || self.next_rate.is_some()
                    || self
                        .queue
                        .back()
                        .is_none_or(|last| last.preview.cut(&preview));
                let max_b = if costs { self.max_b } else { 0 };
                let options = tree::AnalysisOptions {
                    boundary,
                    max_b,
                    allocation: tree::Allocation::new(tuning, self.mode),
                };
                if let Some(field) = pair.and_then(|p| tree.input.accept(p, &options)) {
                    return field;
                }
                // The newest input is outside the 12-entry group DP in
                // Recording. Live never uses group DP. Only defer work when
                // every possible current anchor already has its AQ map.
                let ready = self.queue.len() == self.mode.lookahead()
                    && (self.pending.is_some()
                        || self
                            .queue
                            .iter()
                            .take(self.max_b + 1)
                            .all(|e| e.analysis.offsets().is_some()));
                if overlap && ready {
                    self.deferred = Some(options);
                    tree::Field::default()
                } else {
                    tree.input.analyze(&frame, options)
                }
            });
        // Check each source pair once. A positive match anywhere in the
        // bounded window reserves the wider reference margins in advance.
        let motion = &tuning.motion;
        let scroll = motion
            .scroll
            .zip(self.queue.back())
            .is_some_and(|(policy, last)| {
                let current = frame.view();
                let previous = last.frame.view();
                let size = current.size();
                let width = size.width.get() as usize;
                let height = size.height.get() as usize;
                let reference = previous.plane(0).expect("I420 luma");
                let plane = current.plane(0).expect("I420 luma");
                policy.detect_scroll(reference, plane, width, height)
            });
        // Enter on a large temporal change relative to local detail.
        // Use the bounded queue as history so intermittent motion can
        // keep the probe active without retaining another source frame.
        let prefer_intra =
            motion
                .intra_probe
                .zip(self.queue.back())
                .is_some_and(|(probe, last)| {
                    if force || probe.change_percent == 0 {
                        return false;
                    }
                    let threshold = if self
                        .queue
                        .iter()
                        .rev()
                        .take_while(|e| !e.force)
                        .any(|e| e.prefer_intra)
                    {
                        probe.sustain_percent.min(probe.change_percent)
                    } else {
                        probe.change_percent
                    };
                    preview.changes_faster_than_detail(&last.preview, &frame, threshold)
                });
        self.queue.push_back(Entry {
            prefer_intra,
            scroll,
            preview,
            analysis,
            frame,
            force,
            dts,
            rate: self.next_rate.take(),
        });
    }

    pub fn clear(&mut self) {
        self.queue.clear();
        self.deferred = None;
        self.previous = None;
        self.moving_gop = false;
        self.earlier_pts = None;
        self.last_pts = None;
        self.pending = None;
        self.next_rate = None;
    }

    pub fn receive(&mut self, encoder: &mut H264Encoder) -> Result<Output<Packet<Video>>, Error> {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if let Some(options) = self.deferred.take() {
            let frame = self.queue.back().expect("full queue").frame.clone();
            let tree = self.tree.as_mut().expect("temporal AQ");
            // The caller may replace the pool between send and receive.
            let Some(pool) = encoder.executor.pool.clone() else {
                self.queue.back_mut().unwrap().analysis = tree.input.analyze(&frame, options);
                return self.emit(encoder);
            };
            let mut input = std::mem::take(&mut tree.input);
            let (result, field) = pool.install(|| {
                rayon_core::join(|| self.emit(encoder), || input.analyze(&frame, options))
            });
            // Only an entry near the front could have been consumed, even
            // on drain. Publish analysis once, including after a VBV error.
            self.queue.back_mut().unwrap().analysis = field;
            let tree = self.tree.as_mut().unwrap();
            input.spare = std::mem::take(&mut tree.input.spare);
            tree.input = input;
            return result;
        }
        self.emit(encoder)
    }

    // Stop at the same boundaries that invalidate a prediction. The
    // initial input may itself carry a rate change or forced IDR.
    fn changes(&self, remaining: u32) -> impl Iterator<Item = u32> + '_ {
        self.queue
            .iter()
            .zip(self.queue.iter().skip(1))
            .take(remaining as usize)
            .take_while(|(a, b)| !b.force && b.rate.is_none() && !a.preview.cut(&b.preview))
            .map(|(a, b)| a.preview.distance(&b.preview))
    }

    // The arriving picture and three successors must agree with their
    // respective predecessors. A short tail gives insufficient evidence.
    fn sustained_still(&self, remaining: u32) -> bool {
        let mut changes = self.changes(remaining);
        (0..3).all(|_| changes.next() == Some(0))
    }

    fn sustained_motion(&self, remaining: u32, groups: crate::tuning::GroupTuning) -> bool {
        let Some(run) = groups.live_motion_run else {
            return false;
        };
        let mut changes = self.changes(remaining);
        (0..run.get()).all(|_| {
            changes
                .next()
                .is_some_and(|v| v > u32::from(groups.motion_floor))
        })
    }

    fn startup_delta(&self, policy: crate::tuning::LiveStartup, remaining: u32) -> u8 {
        // A lone jump gives no evidence of sustained motion. Normalize
        // against a full Live window so short drains remain conservative.
        // Large differences alone also describe motion over fine,
        // predictable texture. Count a new picture if motion dominates
        // its detail or the next input reuses that picture.
        let mut changes = self.changes(remaining).enumerate().peekable();
        let mut count = 0usize;
        while let Some((i, change)) = changes.next() {
            if change < u32::from(policy.min_change) {
                continue;
            }
            let current = &self.queue[i + 1];
            if policy.detail_percent == 0
                || matches!(changes.peek(), Some((_, 0)))
                || current.preview.changes_faster_than_detail(
                    &self.queue[i].preview,
                    &current.frame,
                    policy.detail_percent,
                )
            {
                count += 1;
            }
        }
        (usize::from(policy.max_qp_delta) * count.saturating_sub(1)
            / (EncodingMode::Live.lookahead() - 1)) as u8
    }

    // Detect two motion-to-still transitions in display order. Do not
    // assume a fixed source rate or phase, or discard local changes in
    // a near-repeat. This is evidence for a mode decision only.
    fn repeat_cadence(&self, min_change: std::num::NonZeroU8) -> bool {
        self.repeat_cadence_within(min_change, u32::MAX)
    }

    fn repeat_cadence_within(&self, min_change: std::num::NonZeroU8, remaining: u32) -> bool {
        let mut moved = false;
        let mut seen = false;
        for change in self.changes(remaining) {
            if moved && change == 0 {
                if seen {
                    return true;
                }
                seen = true;
            }
            moved = change >= u32::from(min_change.get());
        }
        false
    }

    // A held frame in a moving sequence makes the coarse link field
    // less reliable, especially on repeating patterns. Allow more long
    // paths for this decision only. Stop at the next control boundary.
    fn cadence_limits(
        &self,
        mut groups: crate::tuning::GroupTuning,
        remaining: u32,
    ) -> crate::tuning::GroupTuning {
        use crate::tuning::PanLimit;
        if let Some(PanLimit::AnchorPath {
            ref mut percent, ..
        }) = groups.pan_limit
            && self
                .queue
                .iter()
                .zip(self.queue.iter().skip(1))
                .take(remaining.min(8) as usize)
                .take_while(|(a, b)| !b.force && b.rate.is_none() && !a.preview.cut(&b.preview))
                .any(|(a, b)| a.preview.luma == b.preview.luma)
        {
            *percent = percent.saturating_mul(2).min(100);
        }
        groups
    }

    // A single B still needs the normal motion and pan checks in emit.
    // Longer groups validate the entire interval here. A cut at the
    // fourth step can invalidate three B pictures but leave two usable.
    fn motion_group(&self, remaining: u32, groups: crate::tuning::GroupTuning) -> usize {
        let Some(old) = &self.previous else {
            return 1;
        };
        if remaining < 2 || self.queue.len() < 3 {
            return 1;
        }
        let floor = u32::from(groups.motion_floor);
        let mut last = old;
        let mut repeats = 0;
        let mut moving = 0;
        let mut gentle = floor == 0;
        let mut continuous = false;
        let mut pair = false;
        for (i, entry) in self
            .queue
            .iter()
            .take(remaining.min(3) as usize + 1)
            .enumerate()
        {
            if entry.force
                || entry.rate.is_some()
                || last.cut(&entry.preview)
                || old.cut(&entry.preview)
            {
                break;
            }
            let change = last.distance(&entry.preview);
            let same = last.luma == entry.preview.luma;
            repeats += usize::from(same);
            moving += usize::from(change > floor);
            gentle &= !same && change <= 1;
            if i == 1 {
                // The first two steps can move even if the mean rounded
                // to zero. The later steps must exceed the floor.
                continuous =
                    moving == 2 || (floor == 0 && repeats == 0 && old.luma != entry.preview.luma);
            } else if i > 1 {
                continuous &= change > floor;
            }
            last = &entry.preview;
            if i == 2 {
                // A B B C in display order. Both copies can use both
                // anchors without displacing the following distinct frame.
                pair = repeats == 1
                    && (floor == 0 || moving == 2)
                    && self.queue[0].preview.luma == self.queue[1].preview.luma;
            } else if i == 3 {
                let cadence = repeats == 2 && moving == 2;
                // For a slow fade or a small moving object even the
                // unrounded changes can be too small for reliable vectors.
                if (cadence || gentle || (continuous && tree::consistent_motion(&self.queue)))
                    && tree::group_limit(&self.queue, 3, remaining, groups) == 3
                {
                    return 3;
                }
            }
        }
        if pair && tree::group_limit(&self.queue, 2, remaining, groups) == 2 {
            2
        } else {
            1
        }
    }

    fn emit(&mut self, encoder: &mut H264Encoder) -> Result<Output<Packet<Video>>, Error> {
        if !encoder.finished && !self.full() {
            return Ok(Output::NeedInput);
        }
        let Some(head) = self.queue.front() else {
            return Ok(Output::End);
        };
        let policy = encoder.tuning;
        let allocation = tree::Allocation::new(&policy, self.mode);
        let origin = if self.tree.is_some() {
            allocation.origin(encoder.rate.is_crf())
        } else {
            0
        };
        let scroll = policy.motion.scroll.is_some()
            && (self.queue.iter().any(|e| e.scroll)
                || (self.mode == EncodingMode::Live
                    && self.queue.len() > 1
                    && self
                        .queue
                        .iter()
                        .skip(1)
                        .all(|e| head.preview.distance(&e.preview) == 0)));
        let mut search = encoder.effective_motion_tuning();
        if !scroll {
            search.scroll = None;
        }
        if let Some(probe) = search.intra_probe
            && probe.change_percent > 0
            && !self
                .queue
                .iter()
                .take_while(|e| !e.force)
                .any(|e| e.prefer_intra)
            && !probe
                .cadence_min_change
                .is_some_and(|min| self.mode == EncodingMode::Live && self.repeat_cadence(min))
        {
            search.intra_probe = None;
        }
        if let Some((group, remaining, credit)) = self.pending {
            use crate::Branch;
            // The sibling can be coded in parallel. Give both pictures
            // the same adjustment even when the second one is retried.
            let origin = origin - credit;
            // Decode P4, reference B2, B1, B3. Ownership moves only after
            // the packet fits VBV. Retain each original DTS slot in order.
            let (branch, index, distance) = if encoder.pyramid && group.count == 3 {
                match remaining {
                    3 => (Branch::Middle, 1, 2),
                    2 => (Branch::Left, 0, 3),
                    _ => (Branch::Right, 0, 1),
                }
            } else {
                (Branch::Flat, 0, remaining)
            };
            let offset = if branch == Branch::Middle {
                policy.qp.reference_b
            } else {
                policy.qp.disposable_offset(group.count, distance)
            };
            let sibling = if remaining == 2
                && encoder.parallel_b
                && encoder.feedback.target.is_none()
                && encoder.executor.supports_pair()
            {
                let layered = branch == Branch::Left;
                Some(crate::Sibling {
                    frame: &self.queue[1].frame,
                    display: group.future.0 - 1,
                    branch: if layered { Branch::Right } else { Branch::Flat },
                    offset: origin + policy.qp.disposable_offset(group.count, 1),
                })
            } else {
                None
            };
            let mut packet = encoder.encode(
                &self.queue[index].frame,
                &self.queue[index].analysis.activity,
                Slice::Bidirectional(encoder.next_reference),
                origin + offset,
                group.future.0 - distance as u32,
                Analysis::Bidirectional(
                    branch,
                    if branch == Branch::Middle && policy.b_dependency_strength > 0 {
                        self.tree
                            .as_ref()
                            .map(|t| t.scheduled.middle_offsets.as_slice())
                    } else {
                        None
                    },
                    sibling,
                ),
            )?;
            packet.timing.dts = head.dts;
            if index == 1 {
                self.queue[0].dts = self.queue[1].dts;
            }
            if let Some(entry) = self.queue.remove(index)
                && let Some(tree) = &mut self.tree
            {
                tree.input.spare = entry.analysis;
            }
            self.pending = (remaining > 1).then_some((group, remaining - 1, credit));
            return Ok(Output::Ready(packet));
        }
        let future = self.queue.get(1);
        let live = encoder.rdo == Some(EncodingMode::Live) && encoder.rate.is_abr();
        let transitions = live && policy.live_transitions;
        let changed = self.previous.as_ref().is_some_and(|p| {
            // A compensated P can bridge the exposure change. Keep the
            // original boundary for B groups and temporal propagation.
            (p.cut(&head.preview) && !(encoder.weighted_p && p.exposure_change(&head.preview)))
                || (transitions && p.settled_cut(&head.preview, future))
        });
        // A one-frame flash returns to the old scene. Keep the old anchor
        // through the flash so its falling edge cannot trigger another IDR.
        let flash = changed
            && self
                .previous
                .as_ref()
                .zip(future)
                .is_some_and(|(old, next)| old.distance(&next.preview) < 12);
        let idr = head.force || encoder.position == 0 || (changed && !flash);
        // Count likely reuses of the current picture, ending at the
        // next random access point or when the scene no longer resembles
        // this frame. Stop at queued rate changes and requested cuts.
        let remaining = encoder.interval - if idr { 1 } else { encoder.position + 1 };
        let reuse = self
            .queue
            .iter()
            .skip(1)
            .take(remaining as usize)
            .take_while(|n| {
                !n.force
                    && n.rate.is_none()
                    && head.preview.distance(&n.preview) <= u32::from(policy.groups.reuse_distance)
            })
            .count();
        let recording = encoder.rdo == Some(EncodingMode::Recording) && encoder.rate.is_crf();
        // A translated picture can remain a valuable predictor even when
        // the fixed grid misses the match. Protect the new anchor only if
        // its first successor is in the same scene and control interval.
        let moving = idr
            && encoder.reordered
            && remaining > 0
            && reuse == 0
            && future
                .is_some_and(|n| !n.force && n.rate.is_none() && !head.preview.cut(&n.preview));
        let offset = if moving && (live || recording) {
            if live {
                policy.qp.live_idr
            } else {
                policy.qp.recording_idr
            }
        } else if flash && !idr {
            policy.qp.flash
        } else if !idr && future.is_some_and(|n| n.force || head.preview.cut(&n.preview)) {
            policy.qp.before_cut
        } else if idr && reuse >= 4 {
            if reuse >= 16 { -2 } else { -1 }
        } else {
            0
        };
        // Reconsider an initially quiet GOP locally. This never latches
        // across the next decision or relaxes the packet credit check.
        let adaptive = live
            && (self.moving_gop
                || (encoder.reordered && self.sustained_motion(remaining, policy.groups)));
        let motion_floor = if adaptive || recording {
            u32::from(policy.groups.motion_floor)
        } else {
            u32::from(policy.groups.reuse_distance)
        };
        // Limit temporal target adjustment to Recording CRF with
        // local trellis and a single reference level. A group is never
        // formed across an intra request, a rate step or a scene change.
        let share = recording && encoder.reordered && !encoder.pyramid && policy.local_trellis;
        let motion_groups = recording && self.motion_groups(&policy);
        let (groups, span) = if motion_groups && !idr && !flash {
            let groups = self.cadence_limits(policy.groups, remaining);
            (groups, self.motion_group(remaining, groups))
        } else {
            (policy.groups, 1)
        };
        let maximum = if motion_groups { span } else { self.max_b };
        // An isolated repeat is cheaper to represent by copying its anchor.
        // Never exchange pictures across an IDR, flash, cut or rate step.
        if encoder.reordered
            && encoder
                .rate
                .pair_allowed(policy.groups.pair_qp[usize::from(adaptive)])
            && !idr
            && !flash
            && remaining > 0
            && head.rate.is_none()
            && let Some(next) = future
            && !next.force
            && next.rate.is_none()
            && !head.preview.cut(&next.preview)
            && let Some(old) = &self.previous
            && (span > 1
                || head
                    .preview
                    .moving_between(old, &next.preview, motion_floor, recording))
            && !old.cut(&next.preview)
            && (!transitions
                || (old.distance(&head.preview) < LARGE_CHANGE
                    && head.preview.distance(&next.preview) < LARGE_CHANGE))
            && let limit = if span > 1 {
                span
            } else {
                tree::group_limit(&self.queue, maximum, remaining, groups)
            }
            && limit > 0
        {
            let mut count = span;
            // A future anchor moves ahead of its disposable pictures.
            // Never span a rate change, forced cut, flash or stationary pair.
            while count < limit.min(remaining as usize) {
                let Some(later) = self.queue.get(count + 1) else {
                    break;
                };
                let current = &self.queue[count].preview;
                if later.force
                    || later.rate.is_some()
                    || current.cut(&later.preview)
                    || (transitions && current.distance(&later.preview) >= LARGE_CHANGE)
                    || old.cut(&later.preview)
                    || current.distance(&later.preview) <= motion_floor
                {
                    break;
                }
                count += 1;
            }
            if let Some(tree) = &mut self.tree {
                tree.plan(
                    &mut self.queue,
                    count,
                    remaining - count as u32,
                    false,
                    allocation,
                    transitions && policy.live_idr_budget,
                );
            }
            // With two short-term references a paired P can predict
            // past the coarser anchor. Reference B pictures consume a
            // frame_num but do not advance this alternating P policy.
            let anchor_offset = if recording && self.moving_gop && span == 1 {
                policy.qp.paired_p[usize::from(!encoder.dpb.recent_even)]
            } else {
                0
            };
            let group = encoder.dpb.plan_group(encoder.position, count)?;
            let next = &self.queue[count];
            let temporal = if policy.b_dependency_strength > 0
                && let Some(tree) = &mut self.tree
            {
                Some(tree.scheduled.offsets(
                    &self.queue,
                    group,
                    &encoder.bands,
                    policy.b_dependency_strength,
                    encoder.pyramid,
                ))
            } else {
                next.analysis.offsets()
            };
            let path = search
                .temporal_seed
                .then(|| MotionPath::new(&self.queue, count));
            let target = if share {
                self.target.anchor(
                    &next.frame,
                    &self.queue[count - 1].frame,
                    count.checked_sub(2).map(|i| &self.queue[i].frame),
                    encoder.rate.crf().expect("Recording CRF"),
                )
            } else {
                None
            };
            let budget = target.as_ref().and_then(|a| a.budget);
            let credit = budget.map_or(0, |b| b.b_credit);
            // Keep an already coarser paired P quantizer.
            let anchor_offset = if budget.is_some() {
                anchor_offset.max(2)
            } else {
                anchor_offset
            };
            let mut packet = encoder.encode(
                &next.frame,
                &next.analysis.activity,
                Slice::Predicted(encoder.next_reference),
                origin + anchor_offset,
                group.future.0,
                Analysis::Anchor {
                    target: target.as_ref(),
                    following_b: (encoder.parallel_b
                        && encoder.feedback.target.is_none()
                        && encoder.executor.supports_pair())
                    .then(|| &self.queue[usize::from(encoder.pyramid && count == 3)].frame),
                    search,
                    temporal,
                    path: path.as_ref(),
                    stationary: false,
                    feedback_delta: 0,
                },
            )?;
            packet.timing.dts = self.queue[0].dts;
            // Rotate only after success. Decode slots follow submission order
            // even for irregular PTS and partial groups at the end of a GOP.
            for i in 0..count {
                self.queue[i].dts = self.queue[i + 1].dts;
            }
            let anchor = self.queue.remove(count).expect("future anchor");
            if let Some(tree) = &mut self.tree {
                tree.input.spare = anchor.analysis;
            }
            self.previous = Some(anchor.preview);
            self.pending = Some((group, count, credit));
            return Ok(Output::Ready(packet));
        }
        let mut feedback_delta = if live && idr && encoder.last_qp.is_none() {
            policy
                .live_startup
                .map_or(0, |s| self.startup_delta(s, remaining))
        } else {
            0
        };
        // A lone discontinuity may be followed by long reuse. Only raise
        // the feedback QP for consecutive large changes. Still-picture
        // savings instead use a temporary offset and require three more
        // near-identical previews before the next control or GOP boundary.
        let mut still = false;
        let band_override = policy
            .live_still_misses
            .filter(|_| live && encoder.reordered && encoder.rate.needs_still_credit());
        if (transitions || band_override.is_some())
            && !idr
            && !flash
            && head.rate.is_none()
            && let Some(old) = &self.previous
        {
            match old.distance(&head.preview) {
                0 => still = self.sustained_still(remaining),
                LARGE_CHANGE..
                    if transitions
                        && (!policy.live_transition_credit
                            || encoder.rate.needs_transition_credit())
                        && self
                            .changes(remaining)
                            .next()
                            .is_some_and(|d| d >= LARGE_CHANGE) =>
                {
                    let base = encoder.rate.start(&head.frame.view(), false);
                    feedback_delta = 44u8.saturating_sub(base).min(12);
                }
                _ => {}
            }
        }
        if (idr || !flash)
            && let Some(tree) = &mut self.tree
        {
            tree.plan(
                &mut self.queue,
                0,
                remaining,
                idr,
                allocation,
                transitions && policy.live_idr_budget,
            );
        }
        let head = &self.queue[0];
        let prior = encoder.rate;
        if let Some(rate) = head.rate {
            encoder.rate.set_bitrate(rate)?;
        }
        // A near-repeat cannot begin a B group (both sides must move).
        // Bound the reservation to the next P in this same control interval.
        let mut repeat = false;
        let mut offset = offset;
        if idr && live && policy.live_idr_budget {
            // Apply after the queued bitrate change and startup correction.
            // Keep the nominal QP for feedback. Off-cycle requests, cuts
            // and depleted buffers retain the smaller IDR allowance.
            let reused = reuse >= 4 && encoder.position == 0 && !encoder.rate.needs_still_credit();
            let frame = head.frame.view();
            let nominal = encoder
                .rate
                .start(&frame, true)
                .saturating_add(feedback_delta)
                .min(51);
            let initial = nominal.saturating_add_signed(offset).min(51);
            offset = encoder.rate.live_idr_qp(&frame, initial, reused) as i8 - nominal as i8;
        }
        if live
            && !idr
            && !flash
            && head.rate.is_none()
            && let Some(feedback) = policy.repeat_feedback
            && (encoder.rate.expects_repeat() || self.repeat_cadence(feedback.min_change))
        {
            if self
                .previous
                .as_ref()
                .is_some_and(|p| p.distance(&head.preview) == 0)
            {
                repeat = true;
                offset = feedback.repeat_qp as i8;
            } else if self.changes(remaining).next() == Some(0) {
                encoder.rate.start_repeat_pair(feedback.recovery_frames);
            }
        }
        // A low preview difference alone also occurs on slow pans. Require
        // two more motion-to-still transitions before the next boundary.
        // Code all three planes normally, but keep the sharper anchor.
        let mut disposable = flash && !idr;
        if recording
            && encoder.reordered
            && !idr
            && !flash
            && head.rate.is_none()
            && let Some(policy) = policy.disposable_repeat
            && self
                .previous
                .as_ref()
                .is_some_and(|p| p.distance(&head.preview) == 0)
            && self.repeat_cadence_within(policy.min_change, remaining)
        {
            disposable = true;
            repeat = true;
            offset = policy.qp_delta as i8;
        }
        let kind = if idr {
            Slice::Idr(encoder.id)
        } else if disposable {
            Slice::Disposable(encoder.next_reference)
        } else {
            Slice::Predicted(encoder.next_reference)
        };
        let stable_band = band_override.filter(|_| still && !repeat);
        if let Some(misses) = stable_band {
            search.stationary_misses = misses;
        }
        if transitions && still && !repeat {
            offset = encoder.rate.still_offset(&head.frame.view());
        }
        let path = (search.temporal_seed && !idr).then(|| MotionPath::new(&self.queue, 0));
        let target = if share && idr && remaining > 0 {
            self.queue
                .get(1)
                .filter(|e| !e.force && e.rate.is_none() && !head.preview.cut(&e.preview))
                .and_then(|e| {
                    self.target.anchor(
                        &head.frame,
                        &e.frame,
                        self.queue
                            .get(2)
                            .filter(|q| {
                                remaining > 1
                                    && !q.force
                                    && q.rate.is_none()
                                    && !head.preview.cut(&q.preview)
                                    && !e.preview.cut(&q.preview)
                            })
                            .map(|q| &q.frame),
                        encoder.rate.crf().expect("Recording CRF"),
                    )
                })
        } else {
            None
        };
        if target.as_ref().is_some_and(|a| a.budget.is_some()) {
            offset += 4;
        }
        let mut packet = match encoder.encode(
            &head.frame,
            &head.analysis.activity,
            kind,
            origin + offset,
            if idr { 0 } else { encoder.position },
            Analysis::Anchor {
                following_b: None,
                target: target.as_ref(),
                search,
                feedback_delta,
                path: path.as_ref(),
                temporal: if disposable {
                    None
                } else {
                    head.analysis.offsets()
                },
                // A still band can also occur inside a moving scene. Only
                // loosen the skip budget for a quiet frame as a whole.
                stationary: (recording && repeat)
                    || live
                        && encoder.reordered
                        && (!adaptive || repeat || stable_band.is_some())
                        && !idr
                        && !flash
                        && self
                            .previous
                            .as_ref()
                            .is_some_and(|p| p.distance(&head.preview) <= 1),
            },
        ) {
            Ok(packet) => packet,
            Err(error) => {
                // Accepted frames are owned by the session. Never advance
                // the queue past an unencodable frame. Reset discards it.
                encoder.rate = prior;
                return Err(error);
            }
        };
        if encoder.reordered {
            packet.timing.dts = head.dts;
        }
        let emitted = self.queue.pop_front().expect("queued input");
        if let Some(tree) = &mut self.tree {
            tree.input.spare = emitted.analysis;
        }
        if idr {
            self.moving_gop = moving;
        }
        if !disposable {
            self.previous = Some(emitted.preview);
        }
        Ok(Output::Ready(packet))
    }
}

impl H264Encoder {
    /// Select buffering on a fresh or reset session. The queue owns at most
    /// `mode.lookahead() + 1` frames. Call finish and receive to drain the tail.
    pub fn set_encoding_mode(&mut self, mode: EncodingMode) -> Result<(), Error> {
        if self.finished || self.last_qp.is_some() || self.in_flight() != 0 {
            return Err(Error::Range);
        }
        if self.pyramid {
            self.set_b_pyramid(false)?;
        }
        if self.reordered && mode == EncodingMode::ZeroLatency {
            self.set_b_frames(false)?;
        }
        if let Some(rate) = self.lookahead.as_ref().and_then(|l| l.next_rate) {
            self.rate.set_bitrate(rate)?;
        }
        self.feedback = Default::default();
        self.rdo = None;
        self.angular = false;
        self.lookahead = (mode != EncodingMode::ZeroLatency).then(|| {
            Box::new(Lookahead {
                mode,
                queue: VecDeque::with_capacity(mode.lookahead() + 1),
                previous: None,
                moving_gop: false,
                next_rate: None,
                pending: None,
                target: temporal::Target::default(),
                max_b: 1,
                tree: None,
                deferred: None,
                last_pts: None,
                earlier_pts: None,
            })
        });
        if self.weighted_p != self.use_weights(self.reordered, self.pyramid) {
            self.publish_layout(self.reordered, self.pyramid, self.p_references)?;
        }
        Ok(())
    }

    /// Search six additional directions in Intra4x4 blocks with CAVLC or
    /// buffered High. High also searches Intra8x8. Requires mode decision.
    /// Set before submitting frames. Selecting an encoding mode clears it.
    pub fn set_directional_intra(&mut self, enabled: bool) -> Result<(), Error> {
        let supported = self.tools.entropy == crate::Entropy::Cavlc || self.buffered_high();
        self.check_search(enabled, supported)?;
        self.angular = enabled;
        Ok(())
    }

    /// Compare shortlisted High-profile I/P modes using reconstructed samples
    /// and CABAC cost. Select Live or Recording first, with mode decision on.
    /// Reset preserves the setting. Selecting an encoding mode clears it.
    pub fn set_rdo(&mut self, enabled: bool) -> Result<(), Error> {
        self.check_search(enabled, self.buffered_high())?;
        self.rdo = enabled.then(|| self.encoding_mode());
        Ok(())
    }

    fn buffered_high(&self) -> bool {
        self.lookahead.is_some() && self.bands[0].high()
    }

    fn check_search(&self, enabled: bool, supported: bool) -> Result<(), Error> {
        if self.finished
            || self.last_qp.is_some()
            || self.in_flight() != 0
            || (enabled && (!self.tools.mode_decision || !supported))
        {
            return Err(Error::Range);
        }
        Ok(())
    }

    /// Enable experimental temporal AQ after selecting Live or Recording.
    /// Requires spatial variance AQ and non-CQP rate control. Selecting a
    /// new encoding mode clears this option. Reset preserves the setting.
    pub fn set_mb_tree(&mut self, enabled: bool) -> Result<(), Error> {
        if self.finished
            || self.last_qp.is_some()
            || self.in_flight() != 0
            || (enabled && (self.rate.fixed_qp() || !self.tools.variance_aq))
        {
            return Err(Error::Range);
        }
        let Some(queue) = &mut self.lookahead else {
            return if enabled { Err(Error::Range) } else { Ok(()) };
        };
        queue.tree = enabled.then(|| tree::Tree::new(self.rate.crf()));
        Ok(())
    }

    /// Allow up to three consecutive disposable B pictures in buffered High
    /// sessions. Zero disables reordering. The decoder still holds just one
    /// future anchor. Selecting a new buffered mode restores a limit of one.
    pub fn set_max_b_frames(&mut self, count: u8) -> Result<(), Error> {
        if count > 3 {
            return Err(Error::Range);
        }
        if self.pyramid && count > 0 && count < 3 {
            self.set_b_pyramid(false)?;
        }
        self.configure_reorder(count > 0)?;
        if let Some(q) = &mut self.lookahead {
            q.max_b = usize::from(count.max(1));
        }
        Ok(())
    }

    /// Opt in to one disposable B picture between High-profile anchors.
    /// Select Live or Recording first. This changes the stream descriptor,
    /// requires strictly increasing input PTS and returns packets in decode
    /// order. The first DTS precedes the first PTS by one nominal frame.
    pub fn set_b_frames(&mut self, enabled: bool) -> Result<(), Error> {
        self.set_max_b_frames(u8::from(enabled))
    }

    fn configure_reorder(&mut self, enabled: bool) -> Result<(), Error> {
        if self.finished || self.last_qp.is_some() || self.in_flight() != 0 {
            return Err(Error::Range);
        }
        if enabled == self.reordered {
            return Ok(());
        }
        if self.lookahead.is_none() || !self.bands[0].high() {
            return Err(Error::Range);
        }
        if enabled
            && self
                .period
                .rescale(1, self.stream.time_base, super::Rounding::Nearest)
                .is_none_or(|t| t <= 0)
        {
            return Err(Error::Range);
        }
        self.publish_layout(enabled, false, self.p_references)
    }

    /// Use a reference midpoint in full three-B groups. Call after
    /// `set_max_b_frames(3)` on a fresh buffered High session. This publishes
    /// a new stream with four decoder slots and two frames of DTS lead,
    /// including short tails. Reset preserves the choice. Changing mode or
    /// reducing the B limit clears it.
    pub fn set_b_pyramid(&mut self, enabled: bool) -> Result<(), Error> {
        if self.finished
            || self.in_flight() != 0
            || self.last_qp.is_some()
            || (enabled
                && (!self.reordered || self.lookahead.as_ref().is_none_or(|l| l.max_b != 3)))
        {
            return Err(Error::Range);
        }
        if self.pyramid != enabled {
            self.publish_layout(true, enabled, self.p_references)?;
        }
        Ok(())
    }

    /// Whether full three-B groups use a reference midpoint.
    pub fn b_pyramid(&self) -> bool {
        self.pyramid
    }

    /// Current software buffering policy.
    pub fn encoding_mode(&self) -> EncodingMode {
        self.lookahead
            .as_ref()
            .map_or(EncodingMode::ZeroLatency, |l| l.mode)
    }

    /// Accepted frames whose packets have not yet been returned.
    pub fn in_flight(&self) -> usize {
        self.lookahead
            .as_ref()
            .map_or(usize::from(self.ready.is_some()), |l| l.queue.len())
    }
}

#[test]
fn accumulated_motion_does_not_bridge_repeats_or_a_positive_floor() {
    let a = Preview {
        luma: [80; W * H],
        hist: [0; 16],
    };
    let mut b = Preview {
        luma: a.luma,
        hist: a.hist,
    };
    let mut c = Preview {
        luma: a.luma,
        hist: a.hist,
    };
    b.luma[..W * H / 2].fill(81);
    c.luma[..W * H / 2].fill(82);
    assert_eq!([a.distance(&b), b.distance(&c), a.distance(&c)], [0, 0, 1]);
    assert!(b.moving_between(&a, &c, 0, true));
    assert!(!b.moving_between(&a, &c, 0, false));
    assert!(!b.moving_between(&a, &c, 1, true));
    assert!(!b.moving_between(&a, &a, 0, true));
    assert!(!a.moving_between(&a, &c, 0, true));
    assert!(!c.moving_between(&a, &c, 0, true));
    c.luma[1..].fill(80);
    assert_eq!(a.distance(&c), 0);
    assert!(b.moving_between(&a, &c, 0, true));
    assert!(!b.moving_between(&a, &c, 0, false));
}

#[test]
fn recording_layout_cut_rejects_translation_exposure_and_continuous_motion() {
    let preview = |sample: fn(usize, usize) -> u8| {
        let mut hist = [0; 16];
        let luma = std::array::from_fn(|i| {
            let value = sample(i % W, i / W);
            hist[usize::from(value / 16)] += 1;
            value
        });
        Preview { luma, hist }
    };
    let old = preview(|x, _| (x % 8) as u8 * 24);
    let pan = preview(|x, _| ((x + 2) % 8) as u8 * 24);
    let exposure = preview(|x, _| (x % 8) as u8 * 24 + 48);
    let new = preview(|_, y| (y % 8) as u8 * 24);
    for candidate in [&pan, &exposure] {
        assert!(old.distance(candidate) >= LARGE_CHANGE);
        assert!(!old.cut(candidate));
        assert!(!old.layout_cut(None, candidate, candidate, None));
    }
    assert!(old.layout_cut(None, &new, &new, None));
    assert!(!old.layout_cut(Some(&pan), &new, &new, None));
    assert!(!old.layout_cut(None, &new, &pan, None));

    let dark = preview(|x, _| 16 + (x % 8) as u8 * 8);
    let bright = preview(|x, _| 132 + (x % 8) as u8 * 12);
    assert!(dark.cut(&bright));
    assert!(dark.exposure_change(&bright));
    assert!(bright.exposure_change(&dark));
    assert!(!dark.exposure_change(&preview(|x, _| 196 - (x % 8) as u8 * 8)));
    assert!(!dark.exposure_change(&preview(|_, y| 132 + (y % 8) as u8 * 12)));
    assert!(!preview(|_, _| 16).exposure_change(&preview(|_, _| 220)));
}

#[test]
fn recording_checks_dim_cuts_and_rejects_preview_aliasing() {
    use wmedia_core::FramePool;
    let size = Video {
        width: (W as u32 * 8).try_into().unwrap(),
        height: (H as u32 * 8).try_into().unwrap(),
    };
    let mut pool = FramePool::<Yuv420p>::new(size, 4).unwrap();
    let mut make = |seed: u32, amplitude: u8, alias: bool| {
        let mut picture = pool.try_acquire().unwrap();
        let (y, stride) = picture.plane_mut(0).unwrap();
        let mut state = seed;
        for i in 0..W * H {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let delta = if state >> 31 == 0 {
                -i16::from(amplitude)
            } else {
                i16::from(amplitude)
            };
            for dy in 0..8 {
                for dx in 0..8 {
                    let pos = (i / W * 8 + dy) * stride + i % W * 8 + dx;
                    let flip =
                        alias && state & 1 != 0 && (4..6).contains(&dx) && (4..6).contains(&dy);
                    y[pos] = (96 + if flip { -delta } else { delta }) as u8;
                }
            }
        }
        picture.freeze()
    };
    let a = make(12, 19, false);
    let b = make(9837, 19, false);
    let old = Preview::new(&a);
    let new = Preview::new(&b);
    assert!((10..LARGE_CHANGE).contains(&old.distance(&new)));
    assert!(!old.layout_cut(Some(&old), &new, &new, None));
    assert!(old.layout_cut(Some(&old), &new, &new, Some((&a, &b))));
    assert!(!old.layout_cut(None, &new, &new, Some((&a, &b))));
    assert!(!old.layout_cut(Some(&old), &new, &old, Some((&a, &b))));
    let faint = make(9837, 5, false);
    assert!(!old.layout_cut(Some(&old), &new, &Preview::new(&faint), Some((&a, &b))));

    // Change only the centered samples. The rest of the frame is still.
    drop(faint);
    let a = make(12, 48, false);
    let old = Preview::new(&a);
    let c = make(12, 48, true);
    let grid = Preview::new(&c);
    assert!(old.layout_cut(Some(&old), &grid, &grid, None));
    assert!(!old.layout_cut(Some(&old), &grid, &grid, Some((&a, &c))));
}

#[test]
fn spatial_detail_limits_the_intra_probe_and_forced_idr_clears_its_history() {
    use wmedia_core::{FramePool, TimeBase};
    let size = wmedia_core::Video {
        width: 256.try_into().unwrap(),
        height: 144.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 60).unwrap();
    let mut enc = H264Encoder::live(size, time, time, 60, crate::RateControl::Crf(27)).unwrap();
    enc.set_encoding_mode(EncodingMode::Live).unwrap();
    let queue = enc.lookahead.as_mut().unwrap();
    let mut pool = FramePool::<Yuv420p>::new(size, 7).unwrap();
    let tuning = crate::Tuning {
        motion: crate::tuning::MotionTuning {
            intra_probe: Some(Default::default()),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut push = |base: u8, force: bool| {
        let mut input = pool.try_acquire().unwrap();
        let (bytes, stride) = input.plane_mut(0).unwrap();
        for row in bytes.chunks_mut(stride).take(144) {
            for (x, p) in row[..256].iter_mut().enumerate() {
                *p = base + ((x / 4) % 2) as u8 * 20;
            }
        }
        queue.push(
            input.freeze().into(),
            force,
            [None; 2],
            &tuning,
            false,
            false,
        );
        queue.queue.back().unwrap().prefer_intra
    };
    // Local detail is 10, averaged over horizontal and vertical gradients.
    assert!(!push(40, false));
    assert!(!push(55, false));
    assert!(push(95, false));
    assert!(!push(95, false));
    assert!(push(110, false));
    assert!(!push(160, true));
    assert!(!push(175, false));
    queue.clear();
    assert!(queue.queue.is_empty());
}

#[test]
fn live_motion_run_obeys_the_floor_and_control_boundaries() {
    use wmedia_core::{FramePool, TimeBase};
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 60).unwrap();
    let mut enc = H264Encoder::live(size, time, time, 60, crate::RateControl::Crf(27)).unwrap();
    enc.set_encoding_mode(EncodingMode::Live).unwrap();
    let look = enc.lookahead.as_mut().unwrap();
    let mut pool = FramePool::<Yuv420p>::new(size, 4).unwrap();
    for luma in [40, 43, 46, 46] {
        let mut frame = pool.try_acquire().unwrap();
        frame.plane_mut(0).unwrap().0.fill(luma);
        look.push(
            frame.freeze().into(),
            false,
            [None; 2],
            &crate::Tuning::default(),
            false,
            false,
        );
    }
    assert!(!look.sustained_still(3));
    let mut groups = crate::tuning::GroupTuning::default();
    assert!(!look.sustained_motion(3, groups));
    groups.live_motion_run = std::num::NonZeroU8::new(3);
    assert!(!look.sustained_motion(3, groups));
    groups.live_motion_run = std::num::NonZeroU8::new(2);
    assert!(look.sustained_motion(2, groups));
    assert!(!look.sustained_motion(1, groups));
    groups.motion_floor = 3;
    assert!(!look.sustained_motion(2, groups));
    groups.motion_floor = 1;
    look.queue[2].force = true;
    assert!(!look.sustained_motion(3, groups));
    look.queue[2].force = false;
    look.queue[2].rate = Some(1_000_000);
    assert!(!look.sustained_motion(3, groups));
    look.queue[2].rate = None;
    look.queue[2].preview.luma.fill(192);
    look.queue[2].preview.hist = [0; 16];
    look.queue[2].preview.hist[12] = (W * H) as u16;
    assert!(!look.sustained_motion(3, groups));
}

#[test]
fn cadence_requires_two_motion_repeat_pairs_inside_one_interval() {
    use wmedia_core::{FramePool, TimeBase};
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 60).unwrap();
    let mut enc = H264Encoder::live(size, time, time, 60, crate::RateControl::Crf(27)).unwrap();
    enc.set_encoding_mode(EncodingMode::Live).unwrap();
    let look = enc.lookahead.as_mut().unwrap();
    let mut pool = FramePool::<Yuv420p>::new(size, 6).unwrap();
    let min = std::num::NonZeroU8::new(6).unwrap();
    for luma in [40, 46, 46, 46, 52, 52] {
        assert!(!look.repeat_cadence(min));
        let mut frame = pool.try_acquire().unwrap();
        frame.plane_mut(0).unwrap().0.fill(luma);
        look.push(
            frame.freeze().into(),
            false,
            [None; 2],
            &crate::Tuning::default(),
            false,
            false,
        );
    }
    assert!(look.repeat_cadence(min));
    use crate::tuning::{GroupTuning, PanLimit};
    let limit = |percent| {
        Some(PanLimit::AnchorPath {
            percent,
            pixels: 24.try_into().unwrap(),
        })
    };
    let groups = GroupTuning {
        pan_limit: limit(6),
        ..Default::default()
    };
    assert_eq!(look.cadence_limits(groups, 1).pan_limit, limit(6));
    assert_eq!(look.cadence_limits(groups, 2).pan_limit, limit(12));
    look.queue[2].rate = Some(500_000);
    assert_eq!(look.cadence_limits(groups, 5).pan_limit, limit(6));
    look.queue[2].rate = None;
    look.queue[2].force = true;
    assert_eq!(look.cadence_limits(groups, 5).pan_limit, limit(6));
    look.queue[2].force = false;
    assert!(!look.repeat_cadence(std::num::NonZeroU8::new(7).unwrap()));
    look.queue[3].force = true;
    assert!(!look.repeat_cadence(min));
    look.queue[3].force = false;
    look.queue[4].rate = Some(1_000_000);
    assert!(!look.repeat_cadence(min));
    look.queue[4].rate = None;
    // The last motion is a cut. A duplicate of the new scene must not
    // complete a pattern begun in the old scene.
    for entry in look.queue.iter_mut().skip(4) {
        entry.preview.hist = [0; 16];
        entry.preview.hist[12] = (W * H) as u16;
        entry.preview.luma.fill(192);
    }
    assert!(!look.repeat_cadence(min));
}

#[test]
fn startup_preserves_texture_unless_motion_is_followed_by_reuse() {
    use wmedia_core::{FramePool, TimeBase};
    let size = Video {
        width: 256.try_into().unwrap(),
        height: 144.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 60).unwrap();
    let mut enc = H264Encoder::live(size, time, time, 60, crate::RateControl::Crf(27)).unwrap();
    enc.set_encoding_mode(EncodingMode::Live).unwrap();
    let look = enc.lookahead.as_mut().unwrap();
    let mut pool = FramePool::<Yuv420p>::new(size, 6).unwrap();
    for base in [40, 55, 70, 70, 85, 85] {
        let mut frame = pool.try_acquire().unwrap();
        let (bytes, stride) = frame.plane_mut(0).unwrap();
        for row in bytes.chunks_mut(stride).take(144) {
            for (x, p) in row[..256].iter_mut().enumerate() {
                *p = base + ((x / 4) % 2) as u8 * 20;
            }
        }
        look.push(
            frame.freeze().into(),
            false,
            [None; 2],
            &crate::Tuning::default(),
            false,
            false,
        );
    }
    let mut policy = crate::tuning::LiveStartup::default();
    // Only the latter two changes precede repeats. The second repeat
    // cannot protect a frame across the periodic IDR boundary.
    assert_eq!(look.startup_delta(policy, 4), 0);
    assert_eq!(look.startup_delta(policy, 5), 1);
    policy.detail_percent = 0;
    assert_eq!(look.startup_delta(policy, 5), 3);
}

#[test]
fn a_repeat_pair_cannot_cross_an_idr_or_rate_change() {
    use crate::{CodingTools, Entropy, RateControl};
    use wmedia_core::{Encoder, FramePool, Session, TimeBase, Timestamp};
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 60).unwrap();
    for (gop, force, rate, paired) in [
        (60, false, false, true),
        (2, false, false, false),
        (60, true, false, false),
        (60, false, true, false),
    ] {
        let mut enc = H264Encoder::high(
            size,
            time,
            time,
            gop,
            RateControl::Abr {
                bitrate: 60_000,
                vbv_buffer: 60_000,
            },
            CodingTools {
                entropy: Entropy::Cabac,
                mode_decision: true,
                ..Default::default()
            },
            1.try_into().unwrap(),
        )
        .unwrap();
        enc.set_encoding_mode(EncodingMode::Live).unwrap();
        enc.set_rdo(true).unwrap();
        enc.set_b_frames(true).unwrap();
        let mut tuning = enc.tuning();
        tuning.repeat_feedback = Some(Default::default());
        enc.set_tuning(tuning).unwrap();
        let mut pool = FramePool::<Yuv420p>::new(size, 7).unwrap();
        for (i, luma) in [40, 56, 56, 72, 72, 88, 88].into_iter().enumerate() {
            if i == 2 {
                if force {
                    enc.request_idr();
                }
                if rate {
                    enc.set_bitrate(50_000).unwrap();
                }
            }
            let mut frame = pool.try_acquire().unwrap();
            frame.plane_mut(0).unwrap().0.fill(luma);
            let mut frame = frame.freeze();
            frame.pts = Some(Timestamp {
                ticks: i as i64,
                time_base: time,
            });
            enc.send(frame).unwrap();
        }
        enc.finish().unwrap();
        let mut anchor = 0;
        for i in 0..7 {
            let Output::Ready(packet) = enc.receive().unwrap() else {
                panic!()
            };
            assert_eq!(packet.timing.pts, Some(i));
            if i == 1 {
                assert_eq!(enc.rate.expects_repeat(), paired);
                anchor = enc.last_qp().unwrap();
            }
            if i == 2 {
                assert!(!enc.rate.expects_repeat());
                if paired {
                    assert_eq!(enc.last_qp(), Some(anchor + 6));
                }
            }
        }
        assert!(matches!(enc.receive(), Ok(Output::End)));
        assert!(!enc.rate.expects_repeat());
    }
}

#[test]
fn still_run_requires_three_future_steps_before_any_boundary() {
    use wmedia_core::{FramePool, TimeBase};
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 60).unwrap();
    let mut enc = H264Encoder::live(
        size,
        time,
        time,
        60,
        crate::RateControl::Abr {
            bitrate: 480_000,
            vbv_buffer: 480_000,
        },
    )
    .unwrap();
    enc.set_encoding_mode(EncodingMode::Live).unwrap();
    let look = enc.lookahead.as_mut().unwrap();
    let mut pool = FramePool::<Yuv420p>::new(size, 4).unwrap();
    for _ in 0..4 {
        let mut frame = pool.try_acquire().unwrap();
        frame.plane_mut(0).unwrap().0.fill(96);
        look.push(
            frame.freeze().into(),
            false,
            [None; 2],
            &crate::Tuning::default(),
            false,
            false,
        );
    }
    assert!(look.sustained_still(3));
    assert!(!look.sustained_still(2));
    look.queue[3].rate = Some(240_000);
    assert!(!look.sustained_still(3));
    look.queue[3].rate = None;
    look.queue[1].force = true;
    assert!(!look.sustained_still(3));
    look.queue[1].force = false;
    look.queue[3].preview.luma.fill(97);
    assert!(!look.sustained_still(3));
    look.queue.pop_back();
    assert!(!look.sustained_still(3));
}

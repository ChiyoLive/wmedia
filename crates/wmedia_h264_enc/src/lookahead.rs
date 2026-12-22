//! Bounded display-order analysis shared by streaming and recording.
use super::{Analysis, Error, Frame, H264Encoder, Output, Packet, Slice, Video, Yuv420p};
use std::collections::VecDeque;
mod repeats;
mod tree;
pub(crate) use tree::MotionPath;
#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
pub(crate) use tree::OwnedMotion;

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

impl Preview {
    fn new(input: &Frame<Yuv420p>) -> Self {
        let frame = input.view();
        let y = frame.plane(0).expect("I420 luma");
        let size = frame.size();
        let width = size.width.get() as usize;
        let height = size.height.get() as usize;
        let mut hist = [0; 16];
        let luma = std::array::from_fn(|i| {
            let x = ((2 * (i % W) + 1) * width / (2 * W)).min(width - 2);
            let row = ((2 * (i / W) + 1) * height / (2 * H)).min(height - 2);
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

    // A new layout can have the same histogram. Require a stable successor
    // in the same control interval to distinguish it from a flash or pan.
    fn settled_cut(&self, current: &Self, next: Option<&Entry>) -> bool {
        self.distance(current) >= 40
            && next
                .is_some_and(|n| !n.force && n.rate.is_none() && current.distance(&n.preview) <= 4)
    }
}

struct Entry {
    repeated: Vec<bool>,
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
    pending: Option<(crate::dpb::Group, usize)>,
    max_b: usize,
    tree: Option<tree::Tree>,
    deferred: Option<tree::AnalysisOptions>,
}

impl Lookahead {
    pub fn full(&self, submitted: usize) -> bool {
        self.queue.len() + submitted > self.mode.lookahead()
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

    pub fn push(
        &mut self,
        frame: Frame<Yuv420p>,
        force: bool,
        [pts, dts]: [Option<i64>; 2],
        tuning: &crate::Tuning,
        plan: bool,
        overlap: bool,
    ) {
        self.earlier_pts = self.last_pts;
        self.last_pts = pts;
        let preview = Preview::new(&frame);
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
                let max_b = if plan && !tuning.groups.full_span {
                    self.max_b
                } else {
                    0
                };
                let options = tree::AnalysisOptions {
                    boundary,
                    max_b,
                    allocation: tree::Allocation::new(tuning, self.mode),
                };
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
            repeated: Vec::new(),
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
        if !encoder.finished && !self.full(encoder.submitted()) {
            return Ok(Output::NeedInput);
        }
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if let Some(pipeline) = &encoder.frames {
            let pool = pipeline.pool.clone();
            pool.install(|| self.schedule(encoder))?;
            let ready = encoder.frames.as_mut().unwrap().take(
                &mut encoder.rate,
                #[cfg(feature = "residual-stats")]
                &mut encoder.stats,
            )?;
            return Ok(if let Some((packet, qp)) = ready {
                encoder.joined.take();
                encoder.last_qp = Some(qp);
                Output::Ready(packet)
            } else {
                Output::End
            });
        }
        if self.queue.is_empty() {
            return Ok(Output::End);
        }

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

    // A small moving object may be invisible to the 32×18 preview.
    // Inspect the motion-compensated residual over one possible group.
    // Zero or nearly zero throughout means an ordinary run of repeats.
    fn sparse_peak(&self, remaining: u32) -> f32 {
        let mut peak = self.queue[0].analysis.prediction_error;
        for (a, b) in self
            .queue
            .iter()
            .zip(self.queue.iter().skip(1))
            .take(self.max_b.min(remaining as usize))
        {
            if b.force || b.rate.is_some() || a.preview.cut(&b.preview) {
                break;
            }
            peak = peak.max(b.analysis.prediction_error);
        }
        peak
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
        let mut samples = 0;
        let mut error = 0.;
        let mut movement = 0;
        while let Some((i, change)) = changes.next() {
            if policy.residual {
                samples += 1;
                error += self.queue[i + 1].analysis.prediction_error;
                movement += change;
            }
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
        let density = (usize::from(policy.max_qp_delta) * count.saturating_sub(1)
            / (EncodingMode::Live.lookahead() - 1)) as u8;
        if samples < 2 {
            return density;
        }
        // A pan can move the fixed preview grid by many levels without
        // needing many residual bits. Discount prediction errors below
        // half that change. Around 1.75 luma levels no reserve is needed.
        let residual = error / samples as f32;
        let change = movement as f32 / samples as f32;
        let signal = residual.min(2. * residual * residual / change.max(0.25));
        let reserve = (7. * (signal / 1.75).max(1.).log2()).round() as u8;
        density.max(reserve.min(policy.max_qp_delta))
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

    fn emit(&mut self, encoder: &mut H264Encoder) -> Result<Output<Packet<Video>>, Error> {
        Ok(Output::Ready(self.dispatch(encoder)?.packet()?))
    }

    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    fn schedule(&mut self, encoder: &mut H264Encoder) -> Result<(), Error> {
        let depth = encoder.frames.as_ref().unwrap().depth;
        while encoder.submitted() < depth && !self.queue.is_empty() {
            // A rate change belongs to its marked input. Repeat-pair
            // reservations travel with the job and are replayed in order
            // on the forecast and again when accepting the actual bytes.
            let abr = encoder.rate.is_abr();
            if abr && encoder.submitted() > 0 && self.pending.is_none() {
                let head = &self.queue[0];
                if encoder.position == 0 || head.force || head.rate.is_some() {
                    break;
                }
            }
            let forecast = abr && encoder.submitted() > 0;
            let saved = encoder.rate;
            if forecast {
                let Some(projected) = encoder.frames.as_ref().unwrap().projected(saved) else {
                    break;
                };
                encoder.rate = projected;
            }
            let result = self.dispatch(encoder);
            if forecast {
                encoder.rate = saved;
            }
            let crate::Dispatch::Scheduled { idr } = result? else {
                return Err(Error::Range);
            };
            if abr && idr {
                break;
            }
        }
        Ok(())
    }

    fn dispatch(&mut self, encoder: &mut H264Encoder) -> Result<crate::Dispatch, Error> {
        let head = self.queue.front().ok_or(Error::Range)?;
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
        let sparse = policy.groups.sparse_groups && self.tree.is_some() && encoder.reordered;
        let recording = encoder.rdo == Some(EncodingMode::Recording) && encoder.rate.is_crf();
        let adaptive_pyramid =
            encoder.pyramid && policy.groups.adaptive_pyramid && self.tree.is_some();
        let layered = |count| encoder.pyramid && (count == 3 || adaptive_pyramid && count == 2);
        if let Some((group, remaining)) = self.pending {
            use crate::Branch;
            // Decode the future P, reference B2, B1 and (when present)
            // B3. Distances count back from the P in display order.
            let (branch, index, distance) = if layered(group.count) {
                if remaining == group.count {
                    (Branch::Middle, 1, group.count - 1)
                } else if remaining + 1 == group.count {
                    (Branch::Left, 0, group.count)
                } else {
                    (Branch::Right, 0, 1)
                }
            } else {
                (Branch::Flat, 0, remaining)
            };
            // Use the same adjustment for an overlapped sibling as for
            // its own eventual dispatch, including the right leaf.
            let adjust = |i: usize, base: i8| {
                if sparse && recording && self.queue[i].analysis.prediction_error < 1.0 {
                    (base + 3).min(51)
                } else {
                    base
                }
            };
            let offset = adjust(
                index,
                if branch == Branch::Middle {
                    policy.qp.reference_offset(group.count)
                } else {
                    policy.qp.disposable_offset(group.count, distance)
                },
            );
            let sibling = if remaining == 2
                && branch != Branch::Middle
                && !encoder.pipelined()
                && encoder.parallel_b
                && encoder.feedback.target.is_none()
                && encoder.executor.supports_pair()
            {
                let layered = branch == Branch::Left;
                Some(crate::Sibling {
                    frame: &self.queue[1].frame,
                    display: group.future.0 - 1,
                    branch: if layered { Branch::Right } else { Branch::Flat },
                    offset: origin + adjust(1, policy.qp.disposable_offset(group.count, 1)),
                })
            } else {
                None
            };
            let packet = encoder.encode(
                &self.queue[index].frame,
                head.dts,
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
                        self.queue[index].analysis.local_offsets()
                    },
                    sibling,
                ),
            )?;
            if index == 1 {
                self.queue[0].dts = self.queue[1].dts;
            }
            if let Some(entry) = self.queue.remove(index)
                && let Some(tree) = &mut self.tree
            {
                tree.input.spare = entry.analysis;
            }
            self.pending = (remaining > 1).then_some((group, remaining - 1));
            return Ok(packet);
        }
        let future = self.queue.get(1);
        let live = encoder.rdo == Some(EncodingMode::Live) && encoder.rate.is_abr();
        let transitions = live && policy.live_transitions;
        let changed = self.previous.as_ref().is_some_and(|p| {
            p.cut(&head.preview) || (transitions && p.settled_cut(&head.preview, future))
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
        let peak = if sparse {
            self.sparse_peak(remaining)
        } else {
            1.0
        };
        let localized = peak > 0.05 && peak < 1.0;
        // Usually both sides must move. For localized changes, one side
        // may be a repeat that supplies an accurate one-sided prediction.
        // Never exchange pictures across an IDR, flash, cut or rate step.
        if encoder.reordered
            && !encoder.rate.expects_repeat()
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
            && (localized || head.preview.distance(&next.preview) > motion_floor)
            && !head.preview.cut(&next.preview)
            && let Some(old) = &self.previous
            && (localized || old.distance(&head.preview) > motion_floor)
            && !old.cut(&next.preview)
            && (!transitions
                || (old.distance(&head.preview) < LARGE_CHANGE
                    && head.preview.distance(&next.preview) < LARGE_CHANGE))
            && let limit = tree::group_limit(&self.queue, self.max_b, remaining, policy.groups)
            && limit > 0
        {
            let mut count = 1;
            // A future anchor moves ahead of its disposable pictures.
            // Never span a rate change, forced cut or flash.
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
                    || (!localized && current.distance(&later.preview) <= motion_floor)
                {
                    break;
                }
                count += 1;
            }
            if adaptive_pyramid && count == 3 {
                let cols = (head.frame.view().size().width.get() as usize).div_ceil(16);
                if MotionPath::new(&self.queue, count).loses_motion(cols) {
                    count = 2;
                }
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
            let anchor_offset = if recording && peak < 1.0 {
                2
            } else if recording && self.moving_gop {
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
                    layered(count),
                ))
            } else {
                next.analysis.anchor_offsets()
            };
            let path = search
                .temporal_seed
                .then(|| MotionPath::new(&self.queue, count));
            let packet = encoder.encode(
                &next.frame,
                self.queue[0].dts,
                Slice::Predicted(encoder.next_reference),
                origin + anchor_offset,
                group.future.0,
                Analysis::Anchor {
                    following_b: (!encoder.pipelined()
                        && encoder.parallel_b
                        && encoder.feedback.target.is_none()
                        && encoder.executor.supports_pair())
                    .then(|| &self.queue[usize::from(layered(count))].frame),
                    search,
                    temporal,
                    repeated: &[],
                    path: path.as_ref(),
                    stationary: false,
                    feedback_delta: 0,
                },
            )?;
            // After dispatch, decode slots follow submission order
            // even for irregular PTS and partial groups at the end of a GOP.
            for i in 0..count {
                self.queue[i].dts = self.queue[i + 1].dts;
            }
            let anchor = self.queue.remove(count).expect("future anchor");
            if let Some(tree) = &mut self.tree {
                tree.input.spare = anchor.analysis;
            }
            self.previous = Some(anchor.preview);
            self.pending = Some((group, count));
            return Ok(packet);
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
        // Reserve the second P in the same control interval. Even when
        // localized updates allow B groups, the reserved P stays in order.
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
        let mut compare_pair = false;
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
                compare_pair = encoder.reordered && feedback.disposable;
            }
        }
        // A low preview difference alone also occurs on slow pans. Require
        // two more motion-to-still transitions before the next boundary.
        // Code all three planes normally, but keep the sharper anchor.
        let mut disposable = (flash && !idr)
            || (repeat
                && encoder.reordered
                && policy.repeat_feedback.is_some_and(|p| p.disposable));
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
        if recording && peak < 1.0 && !idr && !flash {
            offset = (offset + 2).min(51);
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
        let packet = match encoder.encode(
            &head.frame,
            head.dts,
            kind,
            origin + offset,
            if idr { 0 } else { encoder.position },
            Analysis::Anchor {
                following_b: None,
                search,
                feedback_delta,
                path: path.as_ref(),
                repeated: if disposable && repeat {
                    &head.repeated
                } else {
                    &[]
                },
                temporal: if disposable {
                    None
                } else {
                    head.analysis.anchor_offsets()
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
                // A failed dispatch must leave the input and its control queued.
                encoder.rate = prior;
                return Err(error);
            }
        };
        let emitted = self.queue.pop_front().expect("queued input");
        if let Some(tree) = &mut self.tree {
            tree.input.spare = emitted.analysis;
        }
        if idr {
            self.moving_gop = moving;
        }
        // Only a successfully dispatched anchor can start a pair. The
        // next entry owns the mask so neither a retry nor a control change
        // can accidentally apply it to a different source.
        if compare_pair && let Some(next) = self.queue.front_mut() {
            next.repeated = repeats::compare(&emitted.frame, &next.frame);
        }
        if !disposable {
            self.previous = Some(emitted.preview);
        }
        Ok(packet)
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
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        {
            self.frame_depth = 0;
        }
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
                max_b: 1,
                tree: None,
                deferred: None,
                last_pts: None,
                earlier_pts: None,
            })
        });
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
        self.publish_layout(enabled, false, self.p_references)?;
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if !enabled {
            self.frame_depth = 0;
        }
        Ok(())
    }

    /// Use a reference B in full three-B groups and, with adaptive
    /// pyramids and temporal AQ, in two-B groups as well. Call after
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
            .map_or(usize::from(self.ready.is_some()), |l| {
                l.queue.len() + self.submitted()
            })
    }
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
        queue.push(input.freeze(), force, [None; 2], &tuning, false, false);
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
            frame.freeze(),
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
            frame.freeze(),
            false,
            [None; 2],
            &crate::Tuning::default(),
            false,
            false,
        );
    }
    assert!(look.repeat_cadence(min));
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
            frame.freeze(),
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

    // The residual test follows the same control boundaries, even if
    // the density threshold cannot fire. A lone jump is insufficient.
    policy.min_change = 255;
    for entry in &mut look.queue {
        entry.analysis.prediction_error = 14.;
    }
    assert_eq!(look.startup_delta(policy, 5), 0);
    policy.residual = true;
    assert_eq!(look.startup_delta(policy, 1), 0);
    assert_eq!(look.startup_delta(policy, 5), policy.max_qp_delta);
    look.queue[2].force = true;
    assert_eq!(look.startup_delta(policy, 5), 0);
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
            frame.freeze(),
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

#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
#[test]
fn live_can_queue_both_halves_of_multiple_repeat_pairs() {
    use crate::{CodingTools, Entropy, RateControl};
    use wmedia_core::{Encoder, FramePool, Session, TimeBase, Timestamp};
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 60).unwrap();
    let mut encoder = H264Encoder::high(
        size,
        time,
        time,
        60,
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
    encoder.set_encoding_mode(EncodingMode::Live).unwrap();
    encoder.set_rdo(true).unwrap();
    encoder.set_b_frames(true).unwrap();
    let mut tuning = encoder.tuning();
    tuning.repeat_feedback = Some(crate::tuning::RepeatFeedback {
        disposable: true,
        ..Default::default()
    });
    encoder.set_tuning(tuning).unwrap();
    encoder.set_slice_pool(Some(std::sync::Arc::new(
        rayon_core::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap(),
    )));
    encoder.set_frame_pipeline(5).unwrap();
    let mut pool = FramePool::<Yuv420p>::new(size, 11).unwrap();
    let mut peak = 0;
    for n in 0..35usize {
        if n < 25 {
            let mut frame = pool.try_acquire().unwrap();
            frame
                .plane_mut(0)
                .unwrap()
                .0
                .fill(if n.div_ceil(2) % 2 == 0 { 48 } else { 60 });
            let mut frame = frame.freeze();
            frame.pts = Some(Timestamp {
                ticks: n as i64,
                time_base: time,
            });
            encoder.send(frame).unwrap();
        } else if n == 25 {
            encoder.finish().unwrap();
        }
        let output = encoder.receive().unwrap();
        if n < 10 {
            assert!(matches!(output, Output::NeedInput));
            continue;
        }
        let Output::Ready(packet) = output else {
            panic!()
        };
        let index = n - 10;
        assert_eq!(packet.timing.pts, Some(index as i64));
        if (1..=12).contains(&index) {
            assert_eq!(encoder.rate.expects_repeat(), index % 2 == 1);
            let disposable = packet.data.windows(4).any(|p| p == [0, 0, 1, 1]);
            assert_eq!(disposable, index % 2 == 0);
            peak = peak.max(encoder.submitted());
        }
    }
    assert!(peak >= 3);
    assert!(matches!(encoder.receive(), Ok(Output::End)));
    assert!(!encoder.rate.expects_repeat());
}

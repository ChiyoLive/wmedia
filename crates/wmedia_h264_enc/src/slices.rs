//! Each band owns its entropy state, neighbours and active reference buffers.
//! Only complete, budget-approved access units advance the reference pictures.
use crate::{
    CodingTools, Entropy, Error, Picture, References, Trial,
    headers::{AnchorGaps, Slice},
    lookahead::{PanEstimate, PanRows},
    picture::PredictionWeight,
};
use std::borrow::Cow;
use wmedia_core::{FrameRef, Plane, Video, Yuv420p};
use wmedia_h264::{ParameterSets, bits::BitWriter};

#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
pub(crate) mod frames;

enum Display {
    Anchor,
    Intermediate,
    Middle,
    Last,
}

pub(super) struct Band {
    pub work: Work,
    reference: Picture,
    past: Option<Box<Picture>>,
    // Extra anchors are allocated lazily, only for deep P prediction.
    archive: [Option<Box<Picture>>; 2],
    display: Display,
    intermediate: Option<Box<Picture>>,
    middle: Option<Box<Picture>>,
    sibling: Option<Box<Work>>,
}

#[derive(Clone, Copy)]
struct Layout {
    top: usize,
    size: Video,
    first: u32,
    neighbours: [usize; 2],
    high: bool,
    independent: bool,
}

impl Layout {
    fn picture(self) -> Picture {
        let mut p = Picture::band(
            self.size,
            wmedia_dsp::h264::DspFns::detect(),
            self.neighbours,
        );
        p.independent = self.independent;
        p.high = self.high;
        p
    }

    fn allocate(self) -> Work {
        Work {
            layout: self,
            current: self.picture(),
            scratch: Default::default(),
            rbsp: Vec::with_capacity(self.size.width.get() as usize),
            all_skip: None,
        }
    }
}

// One exclusive destination. References may be borrowed by many pictures.
pub(super) struct Work {
    layout: Layout,
    current: Picture,
    scratch: crate::picture::Scratch,
    pub rbsp: Vec<u8>,
    all_skip: Option<bool>,
}

#[derive(Clone, Copy)]
struct Inputs<'a> {
    reference: Option<&'a Picture>,
    history: [Option<&'a Picture>; 3],
    middle: Option<&'a Picture>,
}

#[derive(Clone, Copy)]
pub(super) struct Plan<'a> {
    pub sets: &'a ParameterSets,
    pub activity: &'a [crate::picture::Activity],
    pub following_b: Option<&'a wmedia_core::Frame<Yuv420p>>,
    pub repeated: &'a [bool],
    pub temporal: Option<&'a [i8]>,
    pub path: Option<&'a crate::lookahead::MotionPath<'a>>,
    pub frame: &'a FrameRef<'a, Yuv420p>,
    pub job: Job,
}

/// All picture decisions are independent of the lifetime of the input
/// and its preview. A frame worker can retain this part of a plan.
#[derive(Clone, Copy)]
pub(super) struct Job {
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub full_history: bool,
    pub paired_anchor: bool,
    pub weighted_p: bool,
    pub references: References,
    pub branch: crate::Branch,
    pub gaps: Option<AnchorGaps>,
    pub kind: Slice,
    pub poc: Option<u8>,
    pub anchor_spans: [u8; 4],
    pub tools: CodingTools,
    pub contrast_aq: bool,
    pub temporal_model: crate::tuning::TemporalModel,
    pub retain_spatial: bool,
    pub rdo: Option<crate::EncodingMode>,
    pub refine_live: bool,
    pub pan: Option<[i32; 2]>,
    pub stationary: bool,
    pub min_skip_mse: u32,
    pub inter4_rdo: crate::tuning::Inter4Rdo,
    pub inter8_rate: u8,
    pub inter4_trellis: bool,
    pub local_trellis: bool,
    pub chroma_discount: bool,
    pub game_detail: bool,
    pub intra_trellis: bool,
    pub structural_rdo: u8,
    pub search: crate::tuning::MotionTuning,
    pub b_prediction: crate::tuning::BPrediction,
    pub angular: bool,
    pub intra_satd: bool,
    pub qp: u8,
    pub limit: usize,
    pub filter: bool,
    pub prepare: bool,
    pub split: bool,
}

impl Job {
    // Both the slice header and the macroblock search must make this
    // choice on every retry. A flash can extend even a single-B interval.
    pub(super) fn temporal_scale(&self) -> Option<i32> {
        if self.qp < self.b_prediction.temporal_direct_min_qp?
            || !matches!(self.branch, crate::Branch::Flat | crate::Branch::Middle)
        {
            return None;
        }
        let References::Bidirectional(distances) = self.references else {
            return None;
        };
        let recording = self.rdo? == crate::EncodingMode::Recording;
        if self.branch == crate::Branch::Middle {
            // Only an evenly spaced midpoint has the same list 0
            // reference and half the forward displacement.
            return (distances == [2, 2]).then_some(128);
        }
        if (!recording || !self.weighted_p) && distances != [1, 1] {
            return None;
        }
        // H.264 §8.4.1.2.3, DistScaleFactor in Q8. Picture order counts
        // advance by two per display frame. Limit the table to one, two
        // or three intervening B pictures with known short-term anchors.
        match distances {
            [1, 1] | [2, 2] => Some(128),
            [1, 2] => Some(85),
            [2, 1] => Some(171),
            [1, 3] => Some(64),
            [3, 1] => Some(192),
            _ => None,
        }
    }
}

impl Band {
    #[cfg(feature = "residual-stats")]
    pub(super) fn collect_stats(&self, stats: &mut crate::PictureStats) {
        self.work.current.collect_stats(stats);
    }

    #[cfg(test)]
    pub fn split(size: Video, count: std::num::NonZeroU8, high: bool) -> Result<Vec<Self>, Error> {
        Self::split_rows(size, count, high, false)
    }

    pub fn split_rows(
        size: Video,
        count: std::num::NonZeroU8,
        high: bool,
        leading: bool,
    ) -> Result<Vec<Self>, Error> {
        let rows = size.height.get().div_ceil(16);
        let n = u32::from(count.get());
        if n > rows || n > 16 || (cfg!(target_arch = "wasm32") && n > 1) {
            return Err(Error::Internal);
        }
        let cuts: Vec<_> = (0..=n)
            .map(|i| {
                if leading {
                    (rows * i).div_ceil(n)
                } else {
                    rows * i / n
                }
            })
            .collect();
        Self::from_rows(size, high, &cuts)
    }

    // Estimate per-row coding work at an independent refresh. Sample 16
    // horizontal differences per macroblock, with a floor for prediction
    // and a cap so a few strong edges cannot dominate the partition.
    pub fn balanced(
        bands: &[Self],
        frame: &FrameRef<'_, Yuv420p>,
        first: bool,
    ) -> Result<Option<Vec<Self>>, Error> {
        let size = frame.size();
        let n = bands.len();
        let rows = size.height.get().div_ceil(16) as usize;
        let width = size.width.get() as usize;
        let height = size.height.get() as usize;
        if n < 2 || rows < n * 4 || width < 16 {
            return Ok(None);
        }
        let y = frame.plane(0).ok_or(Error::Internal)?;
        let mut cost = Vec::with_capacity(rows + 1);
        cost.push(0u64);
        for row in 0..rows {
            let mut total = cost[row];
            for x in (0..=width - 16).step_by(16) {
                let mut activity = 0u32;
                for j in (0..16).step_by(4) {
                    let start = (16 * row + j).min(height - 1) * y.stride + x;
                    let block = &y.data[start..start + 16];
                    for i in (0..16).step_by(4) {
                        activity += u32::from(block[i].abs_diff(block[i + 2]));
                    }
                }
                total += u64::from(32 + activity.min(48));
            }
            cost.push(total);
        }
        let mut cuts = Vec::with_capacity(n + 1);
        cuts.push(0);
        for i in 1..n {
            let target = cost[rows] * i as u64 / n as u64;
            let hi = cost.partition_point(|&c| c < target);
            let closest = if target - cost[hi - 1] < cost[hi] - target {
                hi - 1
            } else {
                hi
            };
            cuts.push(closest.clamp(cuts[i - 1] as usize + 1, rows - (n - i)) as u32);
        }
        cuts.push(rows as u32);
        // A one-row shift rarely pays for replacing every reference
        // buffer. Ignore that jitter within a session. The first IDR
        // after reset must be independent of any retained layout.
        let tolerance = if first { 0 } else { 16 };
        if bands
            .iter()
            .zip(&cuts)
            .all(|(band, &row)| band.work.layout.top.abs_diff(row as usize * 16) <= tolerance)
        {
            return Ok(None);
        }
        Self::from_rows(size, bands[0].high(), &cuts).map(Some)
    }

    fn from_rows(size: Video, high: bool, cuts: &[u32]) -> Result<Vec<Self>, Error> {
        let n = cuts.len() - 1;
        let height = |i: usize| (16 * (cuts[i + 1] - cuts[i])) as usize;
        (0..n)
            .map(|i| {
                let first_row = cuts[i];
                let bottom = (16 * cuts[i + 1]).min(size.height.get());
                let band = Video {
                    width: size.width,
                    height: (bottom - 16 * first_row)
                        .try_into()
                        .map_err(|_| Error::Internal)?,
                };
                let neighbours = [
                    if i > 0 { height(i - 1) } else { 0 },
                    if i + 1 < n { height(i + 1) } else { 0 },
                ];
                let layout = Layout {
                    top: first_row as usize * 16,
                    size: band,
                    first: first_row * size.width.get().div_ceil(16),
                    neighbours,
                    high,
                    independent: n > 1,
                };
                Ok(Self {
                    work: layout.allocate(),
                    past: None,
                    archive: [None, None],
                    sibling: None,
                    display: Display::Anchor,
                    intermediate: None,
                    middle: None,
                    reference: layout.picture(),
                })
            })
            .collect()
    }

    // Always take the committed anchor, even if the last output was a B.
    pub fn anchor_luma(&self) -> (Plane<'_>, usize) {
        (
            self.reference.planes()[0],
            self.work.layout.size.height.get() as usize,
        )
    }

    pub fn high(&self) -> bool {
        self.work.current.high
    }

    const SCROLL_COST_PERCENT: u8 = 40;

    // Search in reverse. The current input is a continuous plane. The
    // central strip of the last filtered anchor can be read as one band,
    // even when independent slices have different heights.
    fn vertical_shift(bands: &[Self], input: &FrameRef<'_, Yuv420p>) -> i32 {
        let width = input.size().width.get() as usize;
        let height = input.size().height.get() as usize;
        if width < 96 || height < 160 {
            return 0;
        }
        let current = input.plane(0).expect("I420 luma");
        let band = &bands[bands.partition_point(|b| b.work.layout.top <= height / 2) - 1];
        let (anchor, h) = band.anchor_luma();
        let top = band.work.layout.top;
        // Leave two thirds of the picture in common and keep both
        // signs in bounds, even on an unpadded final source row.
        let margin = (height / 3).min(256);
        let first = top.max(margin);
        let last = (top + h).min(height - margin);
        let previous = Plane {
            data: &anchor.data[(first - top) * anchor.stride..],
            stride: anchor.stride,
        };
        let policy = crate::tuning::ScrollSearch {
            distance: margin as u16,
            min_change: 5,
            max_cost_percent: Self::SCROLL_COST_PERCENT,
            ..Default::default()
        };
        // Ignore small motion in reach of the ordinary strip search.
        -policy.scroll_from(
            current,
            previous,
            [width / 8, first],
            [width * 3 / 4, last - first],
            25,
        )
    }

    // A diagonal pan can resemble a vertical shift within one narrow
    // band. Before replacing a nonzero pan, check the winning shift
    // across the full overlap. Read only visible, committed rows.
    fn supports_scroll(bands: &[Self], input: &FrameRef<'_, Yuv420p>, delta: i32) -> bool {
        let current = input.plane(0).expect("I420 luma");
        let width = input.size().width.get() as usize;
        let overlap = input.size().height.get() as usize - delta.unsigned_abs() as usize;
        let first = delta.max(0) as usize;
        let shifted = (-delta).max(0) as usize;
        let mut still = 0u32;
        let mut moved = 0u32;
        for i in 0..16 {
            let row = (2 * i + 1) * overlap / 32;
            let y = first + row;
            let band = &bands[bands.partition_point(|b| b.work.layout.top <= y) - 1];
            let (anchor, _) = band.anchor_luma();
            let offset = (y - band.work.layout.top) * anchor.stride;
            let other = shifted + row;
            for j in 0..8 {
                let x = (j * 16 + (i * 7 + j * 3) % 16) * width / 128;
                let sample = anchor.data[offset + x];
                still += u32::from(sample.abs_diff(current.data[y * current.stride + x]));
                moved += u32::from(sample.abs_diff(current.data[other * current.stride + x]));
            }
        }
        moved * 100 < still * u32::from(Self::SCROLL_COST_PERCENT)
    }

    pub fn scroll(bands: &mut [Self], input: &FrameRef<'_, Yuv420p>, pan: PanEstimate) -> [i32; 2] {
        // During a fast scroll a similar texture can win the short vertical
        // range of the pan search. Keep a pan that halves the error. A
        // weaker one yields only to a scroll saving more than 60%.
        let mut delta = if pan.savings < 512 {
            Self::vertical_shift(bands, input)
        } else {
            0
        };
        if delta != 0 && pan.shift != [0; 2] && !Self::supports_scroll(bands, input, delta) {
            delta = 0;
        }
        // An earlier rejected attempt may have left extended margins on
        // the same anchor. Rebuild them from the committed pixels only.
        // Even a short shift can cross more than one thin band.
        if delta != 0 || bands[0].reference.scroll_reach != 0 {
            Self::extend_scroll(bands, delta);
        }
        if delta == 0 {
            pan.shift
        } else {
            [0, 4 * delta]
        }
    }

    fn extend_scroll(bands: &mut [Self], delta: i32) {
        let end =
            |layout: Layout| layout.top + (layout.size.height.get() as usize).next_multiple_of(16);
        let height = end(bands.last().expect("at least one slice").work.layout);
        for i in 0..bands.len() {
            let (above, rest) = bands.split_at_mut(i);
            let (band, below) = rest.split_first_mut().unwrap();
            let layout = band.work.layout;
            let rows = band.reference.scroll_margins(
                &mut band.work.current,
                layout.neighbours,
                [layout.top, height - end(layout)],
                delta,
            );
            let mut copy = |sources: &[Self], top: bool, count: usize| {
                let mut filled = 0;
                for j in 0..sources.len() {
                    if filled == count {
                        break;
                    }
                    let k = if top { sources.len() - j - 1 } else { j };
                    filled += band
                        .reference
                        .borrow_rows(&sources[k].reference, top, filled);
                }
                debug_assert_eq!(filled, count);
            };
            copy(above, true, rows[0]);
            copy(below, false, rows[1]);
        }
    }

    // Before the first use of two anchors, the older one still occupies
    // current. Move it out once, before any trial can overwrite it.
    // Subsequent rotation happens exclusively in commit.
    fn preserve_past(&mut self) {
        if self.past.is_none() {
            let work = self.work.layout.picture();
            self.past = Some(Box::new(std::mem::replace(&mut self.work.current, work)));
        }
    }
}

impl Inputs<'_> {
    fn render(
        self,
        current: &mut Picture,
        scratch: &mut crate::picture::Scratch,
        rbsp: &mut Vec<u8>,
        layout: Layout,
        plan: Plan<'_>,
    ) -> Result<Trial, Error> {
        let mut job = plan.job;
        let [Some(y), Some(u), Some(v)] = [0, 1, 2].map(|i| plan.frame.plane(i)) else {
            return Err(Error::Internal);
        };
        let planes = [
            Plane {
                data: &y.data[layout.top * y.stride..],
                stride: y.stride,
            },
            Plane {
                data: &u.data[(layout.top / 2) * u.stride..],
                stride: u.stride,
            },
            Plane {
                data: &v.data[(layout.top / 2) * v.stride..],
                stride: v.stride,
            },
        ];
        let frame = FrameRef::new(layout.size, &planes).ok_or(Error::Internal)?;
        let b = matches!(job.kind, Slice::Bidirectional(_));
        let reference = if b || matches!(job.kind, Slice::Idr(_)) {
            None
        } else {
            Some(self.reference.ok_or(Error::Internal)?)
        };
        if job.prepare {
            // A reference B can reuse a buffer from a P with a different
            // search radius. Its children must see the same margin no
            // matter which worker released storage first.
            if !b || job.branch == crate::Branch::Middle {
                current.prepare_anchor(layout.neighbours, job.search);
            }
            current.inter8_rate = job.inter8_rate;
            current.inter4_trellis = job.inter4_trellis;
            current.local_trellis = job.local_trellis;
            current.chroma_discount = job.chroma_discount;
            current.game_detail = job.game_detail;
            current.pan = job.pan;
            current.recording_rdo =
                job.rdo == Some(crate::EncodingMode::Recording) && job.tools.mode_decision;
            current.intra_trellis = job.intra_trellis;
            current.structural_rdo = job.structural_rdo;
            current.mode_decision = job.tools.mode_decision;
            current.search_policy = job.search;
            if job.rdo.is_none() {
                // The immediate path has no lookahead to evaluate a
                // transition or cadence. Its normal CAVLC mode decision
                // still chooses between Intra4x4 and Intra16x16.
                current.search_policy.intra_probe = job.search.intra_probe.filter(|p| {
                    job.tools.entropy == Entropy::Cavlc
                        && job.tools.mode_decision
                        && !p.rdo
                        && p.change_percent == 0
                        && p.cadence_min_change.is_none()
                });
            }
            current.weights = [PredictionWeight::IDENTITY; 3];
            if !b && let Some(r) = reference {
                current.prepare_motion(planes[0], r, job.stationary);
                if job.weighted_p && current.recording_rdo {
                    current.weights = current.estimate_weights(planes, r);
                }
                scratch.anchor_guides(current, planes[0], r);
            }
            if job.tools.variance_aq {
                if b && scratch.prepared {
                    current.use_spatial(scratch.spatial());
                } else if !plan.activity.is_empty() {
                    current.use_activity(&plan.activity[layout.first as usize..], job.contrast_aq);
                } else {
                    current.prepare_aq(planes[0], job.contrast_aq);
                }
                if let Some(map) = plan.temporal {
                    current.apply_temporal(
                        &map[layout.first as usize..],
                        job.temporal_model,
                        job.retain_spatial,
                    );
                }
            }
        }
        // Decide once per band and retry, before writing the slice header.
        // Both the header and the block search consume this copy of the job.
        if b && job.temporal_scale().is_some() {
            let future = self.reference.ok_or(Error::Internal)?;
            if (job.weighted_p && current.recording_rdo && !future.prefers_temporal())
                || job
                    .b_prediction
                    .temporal_min_coverage
                    .is_some_and(|minimum| !future.local_midpoints(minimum))
            {
                job.b_prediction.temporal_direct_min_qp = None;
            }
        }
        let mut writer = BitWriter::with_buffer(std::mem::take(rbsp));
        let mut history = self.history;
        let count = match job.references {
            References::History(n) => n,
            _ => 0,
        };
        if history[..count].iter().any(Option::is_none) {
            return Err(Error::Internal);
        }
        // Inactive slots can still hold allocations from the preceding GOP.
        history[count..].fill(None);
        let initial = current.slice_qp(job);
        job.header(
            &mut writer,
            plan.sets,
            layout.first,
            initial,
            current.weights,
        )?;
        #[cfg(feature = "residual-stats")]
        current.reset_search_stats();
        let trial = if b {
            let past = if job.branch == crate::Branch::Right {
                self.middle
            } else {
                self.history[0]
            };
            let future = if job.branch == crate::Branch::Left {
                self.middle.ok_or(Error::Internal)?
            } else {
                self.reference.ok_or(Error::Internal)?
            };
            current.encode_b(
                &mut writer,
                planes,
                past.ok_or(Error::Internal)?,
                future,
                job,
                scratch,
            )?
        } else {
            // Preparation is shared across VBV retries. Start every
            // attempt from the same band policy, even after an early exit.
            let prepared = current.search_policy;
            current.search_policy = prepared.for_slice(job.qp, job.paired_anchor);
            let result = current.encode(
                &mut writer,
                &frame,
                reference,
                history,
                plan,
                layout.first as usize,
            );
            current.search_policy = prepared;
            result?
        };
        *rbsp = writer.finish_rbsp();
        if job.filter && matches!(trial, Trial::Complete { all_skip: false }) {
            current.filter();
        }
        Ok(trial)
    }
}

/// The worker's reconstruction can already be in use when the last slice
/// finishes. Join the immutable payloads in raster order. Only runs of two
/// or more skipped slices need new bytes.
pub(super) struct Payload<'a> {
    // Immediate mode normally has one slice and the CLI uses four.
    // Keep the slice descriptors on the stack for both cases.
    inline: [Cow<'a, [u8]>; 4],
    used: usize,
    extra: Vec<Cow<'a, [u8]>>,
    pub len: usize,
}

impl<'a> Payload<'a> {
    fn new(bands: usize) -> Self {
        let inline = std::array::from_fn(|_| Cow::Borrowed(&[][..]));
        Self {
            extra: Vec::with_capacity(bands.saturating_sub(inline.len())),
            inline,
            used: 0,
            len: 0,
        }
    }

    fn push(&mut self, bytes: Cow<'a, [u8]>) {
        self.len += bytes.len();
        if let Some(slot) = self.inline.get_mut(self.used) {
            *slot = bytes;
            self.used += 1;
        } else {
            self.extra.push(bytes);
        }
    }

    pub fn collect(
        bands: impl ExactSizeIterator<Item = &'a Work>,
        sets: &ParameterSets,
        job: Job,
        merge: bool,
    ) -> Result<Self, Error> {
        let b = matches!(job.kind, Slice::Bidirectional(_));
        // A band may override temporal Direct with spatial Direct. If
        // temporal is available at all, the bands can disagree and the
        // original headers must survive.
        let pack = merge
            && job.split
            && match job.kind {
                Slice::Predicted(_) | Slice::Disposable(_) => true,
                Slice::Bidirectional(_) => job.temporal_scale().is_none(),
                Slice::Idr(_) => false,
            };
        let mut payload = Self::new(bands.len());
        let mut pending = bands.peekable();
        while let Some(first) = pending.next() {
            let mut bytes = Cow::Borrowed(first.rbsp.as_slice());
            if pack && first.all_skip == Some(true) {
                // The first spatial B_Skip infers both lists at reference
                // zero with zero vectors. Each successor inherits zeros
                // from the same run, just like P_Skip on its single list.
                // The removed edge has zero filter strength.
                let mut extra = 0;
                // Only P predictions can have explicit per-slice weights.
                while let Some(next) = pending.next_if(|band| {
                    band.all_skip == Some(true)
                        && (b || band.current.weights == first.current.weights)
                }) {
                    extra += next.layout.size.height.get().div_ceil(16);
                }
                if extra != 0 {
                    let size = first.layout.size;
                    let rows = size.height.get().div_ceil(16) + extra;
                    let count = rows * size.width.get().div_ceil(16);
                    let mut w = BitWriter::with_buffer(Vec::new());
                    let qp = first.current.slice_qp(job);
                    job.header(&mut w, sets, first.layout.first, qp, first.current.weights)?;
                    match job.tools.entropy {
                        Entropy::Cavlc => w.ue(count),
                        Entropy::Cabac => crate::picture::write_skips(&mut w, qp, count, b),
                    }
                    bytes = Cow::Owned(w.finish_rbsp());
                }
            }
            payload.push(bytes);
        }
        Ok(payload)
    }

    pub fn append(&self, dst: &mut Vec<u8>, prefix: &[u8], header: u8) -> Result<(), Error> {
        // Include the IDR parameter sets in the initial reservation.
        dst.reserve_exact(prefix.len() + self.len + 5 * (self.used + self.extra.len()));
        dst.extend_from_slice(prefix);
        for rbsp in self.inline[..self.used].iter().chain(&self.extra) {
            wmedia_h264::nal::append_annex_b(dst, header, rbsp)?;
        }
        Ok(())
    }
}

#[test]
fn payload_preserves_order_across_inline_and_extra_slices() {
    for count in [1, 3, 4, 5, 9] {
        let mut payload = Payload::new(count);
        let mut bytes = Vec::new();
        let mut expected = Vec::new();
        let prefix = [0, 0, 0, 1, 0x67, 0x80];
        expected.extend_from_slice(&prefix);
        for i in 0..count {
            // Include an emulation prevention byte in the owned slices.
            let rbsp = if i % 2 == 0 {
                Cow::Owned(vec![0, 0, 1, i as u8, 128])
            } else {
                Cow::Borrowed(&[0x80][..])
            };
            wmedia_h264::nal::append_annex_b(&mut expected, 0x65, &rbsp).unwrap();
            payload.push(rbsp);
        }
        assert_eq!(payload.extra.len(), count.saturating_sub(4));
        if count <= 4 {
            assert_eq!(payload.extra.capacity(), 0);
        }
        payload.append(&mut bytes, &prefix, 0x65).unwrap();
        assert_eq!(bytes, expected);
    }
}

impl Work {
    fn encode(&mut self, inputs: Inputs<'_>, plan: Plan<'_>) -> Result<Trial, Error> {
        let trial = inputs.render(
            &mut self.current,
            &mut self.scratch,
            &mut self.rbsp,
            self.layout,
            plan,
        )?;
        self.all_skip = match trial {
            Trial::Complete { all_skip } => Some(all_skip),
            Trial::OverBudget { .. } => None,
        };
        Ok(trial)
    }
}

impl Band {
    fn encode(&mut self, plan: Plan<'_>, peer: Option<Plan<'_>>) -> Result<Trial, Error> {
        if plan.job.prepare && !matches!(plan.job.kind, Slice::Bidirectional(_)) {
            // Also invalidate analysis from an uncommitted anchor after
            // a failed trial. Retries keep the original pending B input.
            self.work.scratch.prepared = false;
        }
        let inputs = Inputs {
            reference: Some(&self.reference),
            history: [
                self.past.as_deref(),
                self.archive[0].as_deref(),
                self.archive[1].as_deref(),
            ],
            middle: self.middle.as_deref(),
        };
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if plan.job.prepare
            && let Some(next) = plan.following_b
        {
            let view = next.view();
            let y = view.plane(0).ok_or(Error::Internal)?;
            let plane = Plane {
                data: &y.data[self.work.layout.top * y.stride..],
                stride: y.stride,
            };
            let (result, ()) = rayon_core::join(
                || {
                    inputs.render(
                        &mut self.work.current,
                        &mut Default::default(),
                        &mut self.work.rbsp,
                        self.work.layout,
                        plan,
                    )
                },
                || self.work.scratch.prepare(&self.reference, plane, &plan.job),
            );
            self.work.all_skip = match result {
                Ok(Trial::Complete { all_skip }) => Some(all_skip),
                _ => None,
            };
            return result;
        }
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if let Some(other) = peer {
            let sibling = self
                .sibling
                .get_or_insert_with(|| Box::new(self.work.layout.allocate()));
            let (result, speculative) = rayon_core::join(
                || self.work.encode(inputs, plan),
                || sibling.encode(inputs, other),
            );
            if speculative.is_err() {
                sibling.all_skip = None;
            }
            return result;
        }
        let _ = peer;
        self.work.encode(inputs, plan)
    }

    // Check every slice before replacing any working buffer. A changed QP
    // or a tighter VBV budget simply takes the ordinary encoding path.
    pub fn take_sibling(bands: &mut [Self], limit: usize) -> Option<Trial> {
        let mut all_skip = true;
        let mut bytes = 0usize;
        for band in bands.iter() {
            let s = band.sibling.as_ref()?;
            all_skip &= s.all_skip?;
            bytes = bytes.checked_add(s.rbsp.len())?;
        }
        if bytes > limit {
            return None;
        }
        for band in bands {
            let s = band.sibling.as_mut().unwrap();
            std::mem::swap(&mut band.work, s);
            s.all_skip = None;
        }
        Some(Trial::Complete { all_skip })
    }

    // Only the last B in single-reference mode can retire the old
    // anchor. Otherwise keep a separate slot for the displayed result.
    pub fn present_b(&mut self, keep_anchors: bool) {
        let slot = if keep_anchors {
            self.display = Display::Intermediate;
            self.intermediate
                .get_or_insert_with(|| Box::new(self.work.layout.picture()))
        } else {
            self.display = Display::Last;
            self.past.as_mut().expect("B reference pair")
        };
        std::mem::swap(&mut self.work.current, slot.as_mut());
    }

    pub fn commit_middle(bands: &mut [Self]) {
        for band in &mut *bands {
            band.present_b(true);
            std::mem::swap(&mut band.middle, &mut band.intermediate);
            band.display = Display::Middle;
        }
        for i in 1..bands.len() {
            let (above, below) = bands.split_at_mut(i);
            Picture::link_rows(
                above[i - 1].middle.as_mut().unwrap(),
                below[0].middle.as_mut().unwrap(),
            );
        }
    }
    pub fn commit(bands: &mut [Self], retained: usize) {
        for band in &mut *bands {
            band.display = Display::Anchor;
            std::mem::swap(&mut band.work.current, &mut band.reference);
            if let Some(past) = band.past.as_deref_mut() {
                std::mem::swap(&mut band.work.current, past);
            } else if retained != 0 {
                band.preserve_past();
            }
            // A successful P displaced the previous oldest anchor into
            // current. Rotate it down the history and reuse the last buffer
            // as work space. B pictures and failed trials never rotate it.
            for slot in band.archive.iter_mut().take(retained.saturating_sub(1)) {
                let next = slot.get_or_insert_with(|| Box::new(band.work.layout.picture()));
                std::mem::swap(&mut band.work.current, next.as_mut());
            }
        }
        for i in 1..bands.len() {
            let (above, below) = bands.split_at_mut(i);
            Picture::link_rows(&mut above[i - 1].reference, &mut below[0].reference);
        }
    }

    pub fn displayed(&self) -> &Picture {
        match self.display {
            Display::Anchor => &self.reference,
            Display::Middle => self.middle.as_deref().expect("reference B"),
            Display::Last => self.past.as_deref().expect("last B picture"),
            Display::Intermediate => self.intermediate.as_deref().expect("intermediate B"),
        }
    }

    pub fn planes(&self, disposable: bool) -> [Plane<'_>; 3] {
        if disposable {
            self.work.current.planes()
        } else {
            self.displayed().planes()
        }
    }
}

fn merge(a: Trial, b: Trial) -> Trial {
    match (a, b) {
        (Trial::Complete { all_skip: a }, Trial::Complete { all_skip: b }) => {
            Trial::Complete { all_skip: a && b }
        }
        (Trial::OverBudget { early }, _) | (_, Trial::OverBudget { early }) => {
            Trial::OverBudget { early }
        }
    }
}

#[derive(Default)]
pub(super) struct Executor {
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub pool: Option<std::sync::Arc<rayon_core::ThreadPool>>,
}

// Always entered through pool.install. The leftmost failure or over-budget
// trial wins regardless of which worker finishes first.
#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
fn split_work(
    bands: &mut [Band],
    job: Plan<'_>,
    peer: Option<Plan<'_>>,
    preview: Option<PanRows<'_>>,
) -> Result<Trial, Error> {
    if let [band] = bands {
        if let Some(rows) = preview {
            rows.fill(job.frame);
        }
        return band.encode(job, peer);
    }
    let (a, b) = bands.split_at_mut(bands.len() / 2);
    // A balanced IDR can move the cut away from the middle row.
    let (upper, lower) = preview.map_or((None, None), |rows| {
        let (upper, lower) = rows.split_at(b[0].work.layout.top);
        (Some(upper), Some(lower))
    });
    let (left, right) = rayon_core::join(
        || split_work(a, job, peer, upper),
        || split_work(b, job, peer, lower),
    );
    Ok(merge(left?, right?))
}

impl Executor {
    #[allow(unused_variables)]
    pub fn new(threads: &wmedia_core::Threads) -> Self {
        Self {
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            pool: threads.pool.clone(),
        }
    }

    pub fn supports_pair(&self) -> bool {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        {
            self.pool
                .as_ref()
                .is_some_and(|p| p.current_num_threads() > 1)
        }
        #[cfg(not(all(feature = "rayon", not(target_arch = "wasm32"))))]
        {
            false
        }
    }

    pub fn encode(
        &self,
        bands: &mut [Band],
        job: Plan<'_>,
        peer: Option<Plan<'_>>,
        preview: Option<PanRows<'_>>,
    ) -> Result<Trial, Error> {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if (bands.len() > 1 || peer.is_some() || job.following_b.is_some())
            && let Some(pool) = &self.pool
        {
            return pool.install(|| split_work(bands, job, peer, preview));
        }
        debug_assert!(preview.is_none());
        debug_assert!(job.following_b.is_none());
        let (first, others) = bands.split_first_mut().ok_or(Error::Internal)?;
        if others.is_empty() {
            return first.encode(job, peer);
        }
        std::thread::scope(|scope| {
            let mut workers = Vec::with_capacity(others.len());
            for band in others {
                workers.push(
                    std::thread::Builder::new()
                        .spawn_scoped(scope, move || band.encode(job, peer))
                        .map_err(|_| Error::Threads)?,
                );
            }
            let mut result = first.encode(job, peer)?;
            for worker in workers {
                let next = worker.join().expect("slice worker panicked")?;
                result = merge(result, next);
            }
            Ok(result)
        })
    }
}

#[test]
fn first_b_trial_retains_both_anchors_across_retries() {
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let mut bands = Band::split(size, 2.try_into().unwrap(), true).unwrap();
    let pixels = |p: &Picture| p.planes()[0].data.as_ptr();
    Band::commit(&mut bands, 0);
    let past = pixels(&bands[0].reference);
    let future = pixels(&bands[0].work.current);
    assert!(bands[0].past.is_none());
    Band::commit(&mut bands, 1);
    let band = &mut bands[0];
    let work = pixels(&band.work.current);
    assert_ne!(work, past);
    assert_ne!(work, future);
    band.preserve_past();
    assert_eq!(pixels(&band.work.current), work);
    assert_eq!(pixels(band.past.as_ref().unwrap()), past);
    assert_eq!(pixels(&band.reference), future);
    band.present_b(true);
    assert_eq!(band.planes(false)[0].data.as_ptr(), work);
    band.preserve_past();
    assert_eq!(pixels(band.past.as_ref().unwrap()), past);
    assert_eq!(pixels(&band.reference), future);
    let last = pixels(&band.work.current);
    assert_ne!(last, work);
    band.present_b(false);
    assert_eq!(band.planes(false)[0].data.as_ptr(), last);
}

#[test]
fn dual_references_survive_final_b_and_rotate_only_on_commit() {
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let mut bands = Band::split(size, 1.try_into().unwrap(), true).unwrap();
    let pixels = |p: &Picture| p.planes()[0].data.as_ptr();
    Band::commit(&mut bands, 0);
    let idr = pixels(&bands[0].reference);
    Band::commit(&mut bands, 1);
    let recent = pixels(&bands[0].reference);
    let b = &mut bands[0];
    b.preserve_past();
    let display = pixels(&b.work.current);
    b.present_b(true);
    for _ in 0..2 {
        b.preserve_past();
        assert_eq!(pixels(b.past.as_deref().unwrap()), idr);
        assert_eq!(pixels(&b.reference), recent);
        assert_eq!(b.planes(false)[0].data.as_ptr(), display);
    }
    Band::commit(&mut bands, 1);
    assert_eq!(pixels(bands[0].past.as_deref().unwrap()), recent);
    Band::commit(&mut bands, 0);
    assert_ne!(pixels(&bands[0].reference), recent);
}

#[test]
fn archive_rotates_the_oldest_buffer_back_to_work_space() {
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let mut bands = Band::split(size, 1.try_into().unwrap(), true).unwrap();
    let pixels = |p: &Picture| p.planes()[0].data.as_ptr();
    let mut anchors = Vec::new();
    for i in 0usize..8 {
        let work = pixels(&bands[0].work.current);
        Band::commit(&mut bands, i.min(3));
        let band = &mut bands[0];
        assert_eq!(pixels(&band.reference), work);
        anchors.push(work);
        for (k, slot) in band.archive.iter().enumerate() {
            assert_eq!(
                slot.as_deref().map(pixels),
                i.checked_sub(k + 2).map(|j| anchors[j])
            );
        }
        if i >= 4 {
            assert_eq!(pixels(&band.work.current), anchors[i - 4]);
        }
        if i == 3 {
            band.present_b(true);
        }
    }
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn vertical_scroll_uses_committed_rows_and_checks_competing_pans() {
    use crate::{EncodingMode, H264Config, H264Encoder, RateControl};
    use wmedia_core::{Encoder, FramePool, Output, Session, TimeBase};

    let size = Video {
        width: 162.try_into().unwrap(),
        height: 318.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 60).unwrap();
    let mut config = H264Config::preset(EncodingMode::ZeroLatency, RateControl::Cqp(22));
    config.slices = 8;
    let mut enc = H264Encoder::new(config, size, time, time).unwrap();
    assert!(enc.allow_scroll);
    let mut pool = FramePool::<Yuv420p>::new(size, 2).unwrap();
    let mut first = pool.try_acquire().unwrap();
    let mut seed = 41u32;
    for sample in first.plane_mut(0).unwrap().0 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *sample = (seed >> 24) as u8;
    }
    enc.send(first.freeze()).unwrap();
    assert!(matches!(enc.receive(), Ok(Output::Ready(_))));
    let luma = |bands: &[Band]| {
        bands
            .iter()
            .flat_map(|b| b.anchor_luma().0.data.iter().copied())
            .collect::<Vec<_>>()
    };
    let reference = luma(&enc.bands);
    let pitch = enc.bands[0].anchor_luma().0.stride;
    for delta in [79i32, -79, 31, -31, 0] {
        let mut image = pool.try_acquire().unwrap();
        let (data, stride) = image.plane_mut(0).unwrap();
        for (y, row) in data.chunks_mut(stride).take(318).enumerate() {
            let src = (y as i32 + delta).rem_euclid(318) as usize * pitch;
            row[..162].copy_from_slice(&reference[src..src + 162]);
        }
        let frame = image.freeze();
        for _ in 0..2 {
            assert_eq!(
                Band::scroll(&mut enc.bands, &frame.view(), PanEstimate::default()),
                [0, 4 * delta]
            );
            assert_eq!(luma(&enc.bands), reference);
        }
        let shift = [480, 8];
        let pan = |savings| PanEstimate { shift, savings };
        assert_eq!(
            Band::scroll(&mut enc.bands, &frame.view(), pan(511)),
            if delta == 0 { shift } else { [0, 4 * delta] }
        );
        assert_eq!(Band::scroll(&mut enc.bands, &frame.view(), pan(512)), shift);
        assert!(enc.bands.iter().all(|b| b.reference.scroll_reach == 0));
        assert_eq!(luma(&enc.bands), reference);
    }
    // Only the central slice moved. The local match must not replace
    // a competing pan when the rest of the image contradicts it.
    let mut image = pool.try_acquire().unwrap();
    let (data, stride) = image.plane_mut(0).unwrap();
    let centre = &enc.bands[enc.bands.partition_point(|b| b.work.layout.top <= 159) - 1];
    let top = centre.work.layout.top;
    let rows = top..top + centre.anchor_luma().1;
    for (y, row) in data.chunks_mut(stride).take(318).enumerate() {
        let source = if rows.contains(&(y + 31)) { y + 31 } else { y };
        row[..162].copy_from_slice(&reference[source * pitch..][..162]);
    }
    let frame = image.freeze();
    assert_eq!(Band::vertical_shift(&enc.bands, &frame.view()), 31);
    let pan = PanEstimate {
        shift: [144, 32],
        savings: 256,
    };
    assert_eq!(Band::scroll(&mut enc.bands, &frame.view(), pan), pan.shift);
    assert!(enc.bands.iter().all(|b| b.reference.scroll_reach == 0));
    assert_eq!(luma(&enc.bands), reference);
    enc.reset().unwrap();
    enc.change(|c| c.search.motion.scroll = Some(Default::default()))
        .unwrap();
    assert!(!enc.allow_scroll);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn leading_rows_follow_tuning_and_keep_the_cropped_last_row() {
    use crate::{H264Encoder, RateControl, SearchTuning};
    use wmedia_core::{Session, TimeBase};
    let size = Video {
        width: 34.try_into().unwrap(),
        height: 130.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 60).unwrap();
    let mut encoder = H264Encoder::new(
        crate::H264Config {
            keyframe_interval: Some(60),
            slices: 4,
            ..crate::H264Config::basic(RateControl::Cqp(24))
        },
        size,
        time,
        time,
    )
    .unwrap();
    let layout = |e: &H264Encoder| {
        e.bands
            .iter()
            .map(|b| b.work.layout)
            .map(|b| (b.first, b.top, b.size.height.get(), b.neighbours))
            .collect::<Vec<_>>()
    };
    let original = layout(&encoder);
    assert_eq!(original[3], (18, 96, 34, [32, 0]));
    encoder
        .change(|c| c.search = SearchTuning::zero_fast())
        .unwrap();
    assert_eq!(
        layout(&encoder),
        [
            (0, 0, 48, [0, 32]),
            (9, 48, 32, [48, 32]),
            (15, 80, 32, [32, 32]),
            (21, 112, 18, [32, 0])
        ]
    );
    encoder.reset().unwrap();
    assert_eq!(layout(&encoder)[0].2, 48);
    encoder
        .change(|c| c.search = SearchTuning::zero_realtime())
        .unwrap();
    assert_eq!(layout(&encoder), original);
}

#[test]
fn balancing_is_transactional_and_reset_can_restore_uniform_slices() {
    use crate::{H264Encoder, RateControl};
    use wmedia_core::{Encoder, FramePool, Output, Session, SubmitError, TimeBase};

    let size = Video {
        width: 66.try_into().unwrap(),
        height: 254.try_into().unwrap(),
    };
    let tb = TimeBase::new(1, 30).unwrap();
    let make = |rate| {
        H264Encoder::new(
            crate::H264Config {
                keyframe_interval: Some(60),
                slices: 2,
                ..crate::H264Config::basic(rate)
            },
            size,
            tb,
            tb,
        )
        .unwrap()
    };
    let mut pool = FramePool::<Yuv420p>::new(size, 2).unwrap();
    let mut image = pool.try_acquire().unwrap();
    let (data, stride) = image.plane_mut(0).unwrap();
    let mut rng = 42u32;
    for row in data.chunks_mut(stride).skip(128) {
        for pixel in row {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            *pixel = (rng >> 24) as u8;
        }
    }
    let textured = image.freeze();
    let mut enc = make(RateControl::Cqp(28));
    let mut tuning = enc.config().search;
    tuning.balance_slices = true;
    enc.change(|c| c.search = tuning).unwrap();
    enc.send(textured.clone()).unwrap();
    assert!(matches!(enc.receive(), Ok(Output::Ready(_))));
    assert_eq!(enc.bands.len(), 2);
    assert!(enc.bands[1].work.layout.top > 128);
    assert_eq!(
        enc.bands[1].work.layout.top + enc.bands[1].work.layout.size.height.get() as usize,
        254
    );
    enc.reset().unwrap();
    enc.change(|c| c.search = Default::default()).unwrap();
    assert_eq!(enc.bands[1].work.layout.top, 128);
    let mut uniform = make(RateControl::Cqp(28));
    let packet = |e: &mut H264Encoder| {
        e.send(textured.clone()).unwrap();
        let Output::Ready(p) = e.receive().unwrap() else {
            panic!()
        };
        p.data
    };
    assert_eq!(packet(&mut enc), packet(&mut uniform));

    let mut limited = make(RateControl::Cbr {
        bitrate: 192_000,
        vbv_size: 6400,
    });
    limited.change(|c| c.search = tuning).unwrap();
    limited.send(pool.try_acquire().unwrap().freeze()).unwrap();
    assert!(matches!(limited.receive(), Ok(Output::Ready(_))));
    let before = limited.reconstruction().unwrap()[0].data.to_vec();
    limited.request_idr();
    assert!(matches!(
        limited.send(textured),
        Err(SubmitError::Failed(_, Error::BufferExceeded))
    ));
    assert_eq!(limited.bands[1].work.layout.top, 128);
    assert_eq!(limited.reconstruction().unwrap()[0].data, before);
}

#[test]
fn small_boundary_changes_reuse_buffers_only_within_a_session() {
    use wmedia_core::FramePool;
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 128.try_into().unwrap(),
    };
    let mut pool = FramePool::<Yuv420p>::new(size, 1).unwrap();
    let flat = pool.try_acquire().unwrap().freeze();
    let bands = Band::from_rows(size, true, &[0, 5, 8]).unwrap();
    assert!(
        Band::balanced(&bands, &flat.view(), false)
            .unwrap()
            .is_none()
    );
    let fresh = Band::balanced(&bands, &flat.view(), true).unwrap().unwrap();
    assert_eq!(fresh[1].work.layout.top, 64);
    assert!(
        Band::balanced(&fresh, &flat.view(), true)
            .unwrap()
            .is_none()
    );
}

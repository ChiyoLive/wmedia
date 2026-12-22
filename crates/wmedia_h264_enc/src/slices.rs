//! Each band owns its entropy state, neighbours and two reference buffers.
//! Only complete, budget-approved access units advance the reference pictures.
use crate::{CodingTools, Entropy, Error, Picture, References, Trial};
use wmedia_core::{FrameRef, Plane, Video, Yuv420p};
use wmedia_h264::{Slice, bits::BitWriter, independent_header, progressive_header};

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
    past: Option<&'a Picture>,
    middle: Option<&'a Picture>,
}

#[derive(Clone, Copy)]
pub(super) struct Plan<'a> {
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
    pub paired_anchor: bool,
    pub references: References,
    pub branch: crate::Branch,
    pub role: Option<wmedia_h264::PyramidRole>,
    pub kind: Slice,
    pub poc: Option<u8>,
    pub tools: CodingTools,
    pub contrast_aq: bool,
    pub temporal_model: crate::tuning::TemporalModel,
    pub rdo: Option<crate::EncodingMode>,
    pub stationary: bool,
    pub min_skip_mse: u32,
    pub inter8_rate: u8,
    pub inter4_trellis: bool,
    pub local_trellis: bool,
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
    pub(super) fn temporal_direct(&self) -> bool {
        self.b_prediction
            .temporal_direct_min_qp
            .is_some_and(|min| self.qp >= min)
            && self.rdo.is_some()
            // Only these midpoints have the same list 0 anchor as their
            // collocated P. Both distances double in a three-B pyramid.
            && matches!((self.branch, self.references),
                (crate::Branch::Flat, References::Bidirectional([1, 1]))
                | (crate::Branch::Middle, References::Bidirectional([2, 2])))
    }

    fn header(&self, writer: &mut BitWriter, first: u32) -> Result<(), Error> {
        let cabac = self.tools.entropy == Entropy::Cabac;
        if let Some(role) = self.role {
            wmedia_h264::pyramid_header(
                writer,
                self.kind,
                self.qp,
                first,
                self.split,
                self.poc.ok_or(Error::Range)?,
                role,
            )?;
        } else if let (References::Both, Slice::Predicted(num)) = (self.references, self.kind) {
            wmedia_h264::two_reference_p_header(writer, num, self.qp, first, self.split, self.poc)?;
        } else if let Slice::Bidirectional(num) = self.kind {
            wmedia_h264::BSlice {
                temporal_direct: self.temporal_direct(),
                reference: self.branch == crate::Branch::Middle,
                deblock: self.b_prediction.deblock,
            }
            .header(
                writer,
                num,
                self.qp,
                first,
                self.split,
                self.poc.ok_or(Error::Range)?,
            )?;
        } else if let Some(poc) = self.poc {
            wmedia_h264::reordered_header(writer, self.kind, self.qp, first, self.split, poc)?;
        } else if self.split {
            independent_header(writer, self.kind, self.qp, cabac, first)?;
        } else {
            progressive_header(writer, self.kind, self.qp, self.filter, cabac)?;
        }
        Ok(())
    }
}

impl Band {
    #[cfg(feature = "residual-stats")]
    pub(super) fn collect_stats(&self, stats: &mut crate::PictureStats) {
        self.work.current.collect_stats(stats);
    }

    pub fn split(size: Video, count: std::num::NonZeroU8, high: bool) -> Result<Vec<Self>, Error> {
        let rows = size.height.get().div_ceil(16);
        let n = u32::from(count.get());
        if n > rows || n > 16 || (cfg!(target_arch = "wasm32") && n > 1) {
            return Err(Error::Range);
        }
        let cuts: Vec<_> = (0..=n).map(|i| rows * i / n).collect();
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
        let y = frame.plane(0).ok_or(Error::Range)?;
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
                        .map_err(|_| Error::Range)?,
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

    pub fn clear_reorder(&mut self) {
        self.display = Display::Anchor;
        self.middle = None;
        self.sibling = None;
        self.intermediate = None;
        self.work.scratch = Default::default();
        self.past = None;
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
            return Err(Error::Range);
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
        let frame = FrameRef::new(layout.size, &planes).ok_or(Error::Range)?;
        let b = matches!(job.kind, Slice::Bidirectional(_));
        let reference = if b || matches!(job.kind, Slice::Idr(_)) {
            None
        } else {
            Some(self.reference.ok_or(Error::Range)?)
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
            if !b && let Some(r) = reference {
                current.prepare_motion(planes[0], r, job.stationary);
                scratch.anchor_guides(current, planes[0], r);
            }
            if job.tools.variance_aq {
                if b && scratch.prepared {
                    current.use_spatial(scratch.spatial());
                } else {
                    current.prepare_aq(planes[0], job.contrast_aq);
                }
                if let Some(map) = plan.temporal {
                    current.apply_temporal(&map[layout.first as usize..], job.temporal_model);
                }
            }
        }
        // Decide once per band and retry, before writing the slice header.
        // Both the header and the block search consume this copy of the job.
        if b && job.temporal_direct()
            && let Some(minimum) = job.b_prediction.temporal_min_coverage
            && !self.reference.ok_or(Error::Range)?.local_midpoints(minimum)
        {
            job.b_prediction.temporal_direct_min_qp = None;
        }
        let mut writer = BitWriter::with_buffer(std::mem::take(rbsp));
        let older = if job.references == References::Both {
            Some(self.past.ok_or(Error::Range)?)
        } else {
            None
        };
        job.header(&mut writer, layout.first)?;
        #[cfg(feature = "residual-stats")]
        current.reset_search_stats();
        let trial = if b {
            let past = if job.branch == crate::Branch::Right {
                self.middle
            } else {
                self.past
            };
            let future = if job.branch == crate::Branch::Left {
                self.middle.ok_or(Error::Range)?
            } else {
                self.reference.ok_or(Error::Range)?
            };
            current.encode_b(
                &mut writer,
                planes,
                past.ok_or(Error::Range)?,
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
                older,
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
    chunks: Vec<std::borrow::Cow<'a, [u8]>>,
    pub len: usize,
}

impl<'a> Payload<'a> {
    pub fn collect(
        bands: impl ExactSizeIterator<Item = &'a Work>,
        job: Job,
        merge: bool,
    ) -> Result<Self, Error> {
        use std::borrow::Cow;
        let pack =
            merge && job.split && matches!(job.kind, Slice::Predicted(_) | Slice::Disposable(_));
        let mut chunks = Vec::with_capacity(bands.len());
        let mut pending = bands.peekable();
        let mut len = 0;
        while let Some(first) = pending.next() {
            let mut bytes = Cow::Borrowed(first.rbsp.as_slice());
            if pack && first.all_skip == Some(true) {
                // Every P_Skip in such a run has reference zero and zero
                // motion by induction from the top and left. Removing an
                // edge changes neither prediction nor deblocking. B Direct
                // does not have that property.
                let mut extra = 0;
                while let Some(next) = pending.next_if(|b| b.all_skip == Some(true)) {
                    extra += next.layout.size.height.get().div_ceil(16);
                }
                if extra != 0 {
                    let size = first.layout.size;
                    let rows = size.height.get().div_ceil(16) + extra;
                    let count = rows * size.width.get().div_ceil(16);
                    let mut w = BitWriter::with_buffer(Vec::new());
                    job.header(&mut w, first.layout.first)?;
                    match job.tools.entropy {
                        Entropy::Cavlc => w.ue(count),
                        Entropy::Cabac => crate::picture::write_skips(&mut w, job.qp, count),
                    }
                    bytes = Cow::Owned(w.finish_rbsp());
                }
            }
            len += bytes.len();
            chunks.push(bytes);
        }
        Ok(Self { chunks, len })
    }

    pub fn append(&self, dst: &mut Vec<u8>, header: u8) -> Result<(), Error> {
        dst.reserve_exact(self.len + 5 * self.chunks.len());
        for rbsp in &self.chunks {
            wmedia_h264::nal::append_annex_b(dst, header, rbsp)?;
        }
        Ok(())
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
            past: self.past.as_deref(),
            middle: self.middle.as_deref(),
        };
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if plan.job.prepare
            && let Some(next) = plan.following_b
        {
            let view = next.view();
            let y = view.plane(0).ok_or(Error::Range)?;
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
    pub fn commit(bands: &mut [Self], keep_previous: bool) {
        for band in &mut *bands {
            band.display = Display::Anchor;
            std::mem::swap(&mut band.work.current, &mut band.reference);
            if let Some(past) = band.past.as_deref_mut() {
                std::mem::swap(&mut band.work.current, past);
            } else if keep_previous {
                band.preserve_past();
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
fn split_work(bands: &mut [Band], job: Plan<'_>, peer: Option<Plan<'_>>) -> Result<Trial, Error> {
    if let [band] = bands {
        return band.encode(job, peer);
    }
    let (a, b) = bands.split_at_mut(bands.len() / 2);
    let (left, right) = rayon_core::join(|| split_work(a, job, peer), || split_work(b, job, peer));
    Ok(merge(left?, right?))
}

impl Executor {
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
    ) -> Result<Trial, Error> {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if (bands.len() > 1 || peer.is_some() || job.following_b.is_some())
            && let Some(pool) = &self.pool
        {
            return pool.install(|| split_work(bands, job, peer));
        }
        debug_assert!(job.following_b.is_none());
        let (first, others) = bands.split_first_mut().ok_or(Error::Range)?;
        if others.is_empty() {
            return first.encode(job, peer);
        }
        std::thread::scope(|scope| {
            let mut workers = Vec::with_capacity(others.len());
            for band in others {
                workers.push(
                    std::thread::Builder::new()
                        .spawn_scoped(scope, move || band.encode(job, peer))
                        .map_err(|_| Error::Range)?,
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
    Band::commit(&mut bands, false);
    let past = pixels(&bands[0].reference);
    let future = pixels(&bands[0].work.current);
    assert!(bands[0].past.is_none());
    Band::commit(&mut bands, true);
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
    band.clear_reorder();
    assert!(band.intermediate.is_none());
    assert!(band.past.is_none());
    assert_eq!(band.planes(false)[0].data.as_ptr(), future);
}

#[test]
fn dual_references_survive_final_b_and_rotate_only_on_commit() {
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let mut bands = Band::split(size, 1.try_into().unwrap(), true).unwrap();
    let pixels = |p: &Picture| p.planes()[0].data.as_ptr();
    Band::commit(&mut bands, false);
    let idr = pixels(&bands[0].reference);
    Band::commit(&mut bands, true);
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
    Band::commit(&mut bands, true);
    assert_eq!(pixels(bands[0].past.as_deref().unwrap()), recent);
    Band::commit(&mut bands, false);
    assert_ne!(pixels(&bands[0].reference), recent);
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
        H264Encoder::with_slices(
            size,
            tb,
            tb,
            60,
            rate,
            Default::default(),
            2.try_into().unwrap(),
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
    let mut tuning = enc.tuning();
    tuning.balance_slices = true;
    enc.set_tuning(tuning).unwrap();
    enc.send(textured.clone()).unwrap();
    assert!(matches!(enc.receive(), Ok(Output::Ready(_))));
    assert_eq!(enc.bands.len(), 2);
    assert!(enc.bands[1].work.layout.top > 128);
    assert_eq!(
        enc.bands[1].work.layout.top + enc.bands[1].work.layout.size.height.get() as usize,
        254
    );
    enc.reset().unwrap();
    enc.set_tuning(Default::default()).unwrap();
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
        vbv_buffer: 6400,
    });
    limited.set_tuning(tuning).unwrap();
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

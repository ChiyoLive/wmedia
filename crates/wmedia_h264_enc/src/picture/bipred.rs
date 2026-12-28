//! Partitioned forward, backward, bidirectional and direct prediction, one active reference per list.
use super::{
    BitWriter, Coding, Error, LumaTrial, Meta, Picture, Plan, Plane, Quant, Trial, cabac, decision,
    motion::{Mv, Prediction, Shape},
};
use crate::slices::Job;
use crate::tuning::{BChallengers, MotionSearch};

mod projected;
mod search;

/// Weight of the future anchor, in units of 1/64. Both lists have a
/// single short-term picture and the current picture lies between them.
#[derive(Clone, Copy)]
pub(super) struct Mix(u16);

impl Mix {
    pub(super) const EVEN: Self = Self(32);

    // H.264 §8.4.2.3.2. One display frame spans two picture order counts.
    // Retain both rounding steps for unequal thirds. The weighted PPS
    // also applies when direct motion itself is predicted spatially.
    fn implicit([left, right]: [usize; 2]) -> Self {
        let td = ((left + right) * 2).min(127);
        let tb = (left * 2).min(127);
        let tx = (16384 + td / 2) / td;
        let scale = (tb * tx + 32) >> 6;
        Self((scale >> 2) as u16)
    }

    #[inline]
    pub(super) fn sample(self, a: u8, b: u8) -> u8 {
        ((u16::from(a) * (64 - self.0) + u16::from(b) * self.0 + 32) >> 6) as u8
    }

    fn blend<const N: usize>(self, a: &mut [[u8; N]; N], b: &[[u8; N]; N]) {
        for (v, &other) in a.as_flattened_mut().iter_mut().zip(b.as_flattened()) {
            *v = self.sample(*v, other);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Blend<'a>(&'a Picture, [Motion; 4], Mix);
impl<'a> Blend<'a> {
    pub(super) fn chroma(self, i: usize) -> (&'a super::Component, [Motion; 4], Mix) {
        (&self.0.uv[i], self.1, self.2)
    }
}

pub(super) type Motion = [Option<Mv>; 2];

#[derive(Clone, Copy, Default)]
struct Block {
    mv: [Motion; 4],
    delta: [Motion; 4],
}

impl Block {
    fn backward(&self) -> [Mv; 4] {
        self.mv.map(|[past, future]| {
            past.unwrap_or_else(|| Mv::default().minus(future.expect("inter prediction")))
        })
    }
}

// Each entry denotes one 8x8 quadrant in raster order. Missing list
// entries differ from unavailable neighbours for the top-right fallback.
#[derive(Clone, Copy)]
struct Edges {
    left: Block,
    top: Block,
    right: Motion,
    narrow_right: Motion,
}
impl Edges {
    fn candidates(&self, shape: Shape, part: usize, done: &[Motion; 4]) -> [Motion; 3] {
        let a = if part & 1 == 0 {
            self.left.mv[part + 1]
        } else {
            done[part - 1]
        };
        let b = if part < 2 {
            self.top.mv[part + 2]
        } else {
            done[part - 2]
        };
        let c = match part {
            0 if matches!(shape, Shape::Vertical | Shape::Quads) => self.top.mv[3],
            0 => self.right,
            1 => self.narrow_right,
            2 if shape == Shape::Quads => done[1],
            2 => self.left.mv[1],
            3 => done[0],
            _ => unreachable!(),
        };
        [a, b, c]
    }

    fn predict(&self, shape: Shape, part: usize, done: &[Motion; 4]) -> [Mv; 2] {
        let candidates = self.candidates(shape, part, done);
        let preferred = match (shape, part) {
            (Shape::Horizontal, 0) => candidates[1],
            (Shape::Horizontal, 2) | (Shape::Vertical, 0) => candidates[0],
            (Shape::Vertical, 1) => self.narrow_right,
            _ => [None; 2],
        };
        [0, 1].map(|l| preferred[l].unwrap_or_else(|| Mv::median(candidates.map(|v| v[l]))))
    }
}

#[derive(Clone, Copy)]
struct MotionCost<'a> {
    prices: Option<&'a cabac::MotionPrices<'a>>,
    metric: Metric,
    tuning: crate::tuning::BPrediction,
    predictor: [Mv; 2],
    direct: Option<Motion>,
    price: u32,
    distances: [usize; 2],
    mix: Mix,
}

impl MotionCost<'_> {
    // Approximate signalling in SAD units. Direct motion can become a
    // skip once quantization has removed the residual. An explicit second
    // list costs more even when both vector differences are zero.
    fn direction(self, motion: Motion) -> u32 {
        if self.direct == Some(motion) {
            0
        } else if motion.iter().all(Option::is_some) {
            self.price * u32::from(self.tuning.bidirectional)
        } else {
            self.price * u32::from(self.tuning.single)
        }
    }
}

#[derive(Default)]
pub(crate) struct Scratch {
    search: search::Search,
    row: Vec<Block>,
    filter_row: Vec<[Motion; 4]>,
    hints: Vec<[Mv; 2]>,
    spatial: Vec<i8>,
    pub(crate) prepared: bool,
}

impl Scratch {
    // The past anchor is still the committed reference while the future
    // anchor is being encoded. Only use data independent of the new P QP,
    // reconstruction, packet budget and reference rotation.
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub(crate) fn prepare(&mut self, past: &Picture, plane: Plane<'_>, job: &Job) {
        if job.tools.variance_aq {
            super::aq::spatial(
                &mut self.spatial,
                plane,
                past.y.width,
                past.y.height,
                past.y.dsp,
                job.contrast_aq,
            );
        }
        self.hints.clear();
        for x in (0..past.y.width).step_by(super::motion::STRIP) {
            let width = (past.y.width - x).min(super::motion::STRIP);
            self.hints
                .push([past.y.b_shift(plane, x, width, job), Mv::default()]);
        }
        self.prepared = true;
    }

    pub(crate) fn spatial(&self) -> &[i8] {
        &self.spatial
    }
}

// Scale once, rounding half steps toward positive infinity. Derive the
// reverse vector by subtraction so the full displacement is preserved.
fn midpoint(seed: Mv) -> [Mv; 2] {
    temporal_vectors(seed, 128)
}

fn temporal_vectors(seed: Mv, scale: i32) -> [Mv; 2] {
    let project = |v| (v * scale + 128) >> 8;
    let past = Mv(project(seed.0), project(seed.1));
    [past, past.minus(seed)]
}

// A split can use either list even if the whole block chose the other.
// Keep the predictions from motion search to avoid interpolating again.
struct Pair {
    // Present only after the explicit list search on this macroblock.
    hints: Option<[Mv; 2]>,
    mv: [Mv; 2],
    pixels: [super::Luma16; 3],
    // Scoped to one macroblock and metric. Temporal direct initially
    // prices only the blend. The explicit search prices all directions.
    errors: [Option<[u32; 4]>; 3],
}

impl Pair {
    fn new(mv: [Mv; 2], [a, b]: [super::Luma16; 2], mix: Mix) -> Self {
        let mut avg = a;
        mix.blend(&mut avg, &b);
        Self {
            mv,
            hints: None,
            pixels: [a, b, avg],
            errors: [None; 3],
        }
    }
}

// Reuse pixels and distortion only within this search and its local
// retry. Projected vectors may leave the reference at band edges.
impl Pair {
    // A retry changes only the hint immediately after the predictor.
    // Keep the first winner if its vector survives. No other retained
    // vector can beat it, and the new hint must keep its original order
    // relative to the winner for ties and the early exit.
    fn retry(&self, list: usize, predictor: Mv, hint: Mv) -> Option<[Mv; 2]> {
        let old = self.hints?[list];
        let winner = self.mv[list];
        if old == hint {
            Some([winner; 2])
        } else if winner == predictor {
            Some([winner, hint])
        } else if winner == old {
            None
        } else {
            Some([hint, winner])
        }
    }

    fn quadrants(&self, dir: usize, src: &super::Luma16, metric: Metric) -> [u32; 4] {
        self.errors[dir].unwrap_or_else(|| metric.quadrants(src, &self.pixels[dir]))
    }

    // The whole-block search already interpolated both directions and
    // their blend. Select at most one unused explicit prediction close
    // enough to compete after quantization and chroma reconstruction.
    fn alternate_direction(
        &self,
        src: &super::Luma16,
        chosen: Motion,
        direct: Option<Motion>,
        rates: MotionCost,
        cost: u32,
    ) -> Option<(Block, usize)> {
        let candidates = [
            [Some(self.mv[0]), None],
            [None, Some(self.mv[1])],
            self.mv.map(Some),
        ];
        let mut limit = cost + rates.price * 36 + 1;
        let mut best = None;
        for (i, mv) in candidates.into_iter().enumerate() {
            if mv == chosen || Some(mv) == direct {
                continue;
            }
            let delta = [0, 1].map(|j| mv[j].map(|v| v.minus(rates.predictor[j])));
            let bits = delta
                .iter()
                .flatten()
                .map(|&v| decision::bits(v) - 2)
                .sum::<u32>();
            let penalty = rates.price * bits + rates.direction(mv);
            if penalty >= limit {
                continue;
            }
            let error = self
                .quadrants(i, src, rates.metric)
                .into_iter()
                .sum::<u32>()
                + penalty;
            if error < limit {
                limit = error;
                best = Some((
                    Block {
                        mv: [mv; 4],
                        delta: [delta; 4],
                    },
                    i,
                ));
            }
        }
        best
    }

    fn spatial_prediction(
        cache: Option<&Self>,
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        direct: Motion,
        mix: Mix,
    ) -> Option<super::Luma16> {
        let mut prediction = None;
        for (l, r) in refs.into_iter().enumerate() {
            let Some(v) = direct[l] else { continue };
            let mut buf = [[0; 16]; 16];
            let pixels = if let Some(pair) = cache.filter(|p| v == p.mv[l]) {
                &pair.pixels[l]
            } else {
                let rx = x as i32 * 4 + v.0;
                let ry = (y + r.y.origin) as i32 * 4 + v.1;
                r.project_direct([rx, ry], &mut buf)?;
                &buf
            };
            if let Some(first) = &mut prediction {
                mix.blend(first, pixels);
            } else {
                prediction = Some(*pixels);
            }
        }
        prediction
    }
}

// A short-term colocated vector for reference zero can force spatial
// direct to zero. Only use a whole prediction if every quadrant agrees.
fn spatial_motion(
    predictor: [Mv; 2],
    active: [bool; 2],
    field: Option<[Mv; 4]>,
    older: bool,
    coarse: bool,
    probe: bool,
) -> Option<Motion> {
    let zero = Mv::default();
    let mut vectors = predictor;
    if predictor != [zero; 2] {
        if !coarse {
            return None;
        }
        // Reference index one never triggers the zero-vector rule.
        if let Some(mv) = field
            && !(probe && older)
        {
            let near_zero = mv.map(|v| v.0.abs() <= 1 && v.1.abs() <= 1);
            if probe && near_zero == [true; 4] {
                vectors = [zero; 2];
            } else if near_zero.contains(&true) {
                return None;
            }
        }
    }
    Some([0, 1].map(|l| (active[l] || active == [false; 2]).then_some(vectors[l])))
}

struct TemporalCandidate {
    pair: Pair,
    cost: u32,
}

impl LumaTrial {
    // With direct_8x8_inference_flag, each quadrant derives its own
    // pair. Do not cache these as single-vector search candidates.
    fn midpoint_quadrants(
        &self,
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        idx: usize,
        metric: Metric,
    ) -> Option<(Block, super::Luma16, u32)> {
        let future = refs[1];
        let field = future.motion[idx]?;
        if field == [field[0]; 4] || future.meta[idx].reference != 0 || future.meta[idx].fine != 0 {
            return None;
        }
        let vectors = field.map(midpoint);
        let mut pred = [[0; 16]; 16];
        for (q, mv) in vectors.into_iter().enumerate() {
            let (dx, dy) = (q % 2 * 8, q / 2 * 8);
            for (l, r) in refs.into_iter().enumerate() {
                let rx = ((x + dx) as i32) * 4 + mv[l].0;
                let ry = ((y + dy + r.y.origin) as i32) * 4 + mv[l].1;
                // The two extra luma taps on the left/top and three on
                // the right/bottom must avoid internal band replication.
                // The corresponding chroma position must also fit.
                if !(0..=(r.y.stride as i32 - 8) * 4).contains(&rx)
                    || !(0..=(r.y.rows as i32 - 8) * 4).contains(&ry)
                    || !r.valid_phase_for(ry, 8)
                {
                    return None;
                }
                let pixels = r.y.dsp.luma_8x8(r.y.coded(), [rx as usize, ry as usize])?;
                for (line, src) in pred[dy..dy + 8].iter_mut().zip(pixels) {
                    let dst = &mut line[dx..dx + 8];
                    if l == 0 {
                        dst.copy_from_slice(&src);
                    } else {
                        for (v, w) in dst.iter_mut().zip(src) {
                            *v = (u16::from(*v) + u16::from(w)).div_ceil(2) as u8;
                        }
                    }
                }
            }
        }
        let block = Block {
            mv: vectors.map(|pair| pair.map(Some)),
            delta: [[Some(Mv::default()); 2]; 4],
        };
        Some((block, pred, metric.error(&self.src, &pred)))
    }

    fn temporal_prediction(
        &self,
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        idx: usize,
        metric: Metric,
        scale: i32,
        mix: Mix,
    ) -> Option<TemporalCandidate> {
        let future = refs[1];
        // An older reference has no matching entry in this slice. Only
        // use a single pair when every 8×8 derives the same motion.
        // An intra collocated block infers two zero vectors.
        let field = future.motion[idx].unwrap_or_default();
        if future.meta[idx].reference != 0 || future.meta[idx].fine != 0 || field != [field[0]; 4] {
            return None;
        }
        let mv = temporal_vectors(field[0], scale);
        let mut pixels = [[[0; 16]; 16]; 2];
        for (l, r) in refs.into_iter().enumerate() {
            let ry = (y + r.y.origin) as i32 * 4 + mv[l].1;
            r.project_direct([x as i32 * 4 + mv[l].0, ry], &mut pixels[l])?;
        }
        let mut pair = Pair::new(mv, pixels, mix);
        let blend = metric.quadrants(&self.src, &pair.pixels[2]);
        pair.errors[2] = Some(blend);
        Some(TemporalCandidate {
            cost: blend.iter().sum(),
            pair,
        })
    }
}

// Temporal direct with direct_8x8_inference_flag set. For each distinct
// collocated vector interpolate the two lists once, then copy all quadrants
// that share that motion. A boundary failure rejects the complete candidate.
fn projected_quadrants(
    refs: [&Picture; 2],
    [x, y]: [usize; 2],
    field: [Mv; 4],
    scale: i32,
    mix: Mix,
) -> Option<([Motion; 4], super::Luma16)> {
    let vectors = field.map(|v| temporal_vectors(v, scale));
    let mut pred = [[0; 16]; 16];
    for (i, &pair) in vectors.iter().enumerate() {
        if vectors[..i].contains(&pair) {
            continue;
        }
        let mut pixels = [[[0; 16]; 16]; 2];
        for (l, r) in refs.into_iter().enumerate() {
            let v = pair[l];
            let pos = [x as i32 * 4 + v.0, (y + r.y.origin) as i32 * 4 + v.1];
            r.project_luma(pos, &mut pixels[l])?;
        }
        for (q, &motion) in vectors.iter().enumerate() {
            if motion != pair {
                continue;
            }
            let (dx, dy) = (q % 2 * 8, q / 2 * 8);
            for j in dy..dy + 8 {
                for k in dx..dx + 8 {
                    pred[j][k] = mix.sample(pixels[0][j][k], pixels[1][j][k]);
                }
            }
        }
    }
    Some((vectors.map(|pair| pair.map(Some)), pred))
}

impl Picture {
    // A nonzero projection may save motion syntax. An older reference or
    // fine partition has no supported projection. Stationary blocks are
    // neutral, since spatial direct can also represent the zero vector.
    pub(crate) fn prefers_temporal(&self) -> bool {
        let mut balance = 0i32;
        for (&motion, meta) in self.motion.iter().zip(&self.meta) {
            if meta.reference != 0 || meta.fine != 0 {
                balance -= 1;
            } else if motion.is_some_and(|m| m != [Mv::default(); 4]) {
                balance += 1;
            }
        }
        balance > 0
    }

    // Restrict temporal prediction to bands with enough unambiguous, local
    // projections. One macroblock of combined travel is 64 quarter samples.
    // Skips already have a cheap spatial predictor. Intra implies zero motion.
    pub(crate) fn local_midpoints(&self, minimum: u8) -> bool {
        let mut needed = (self.motion.len() * usize::from(minimum)).div_ceil(100);
        for (i, (&field, meta)) in self.motion.iter().zip(&self.meta).enumerate() {
            if needed == 0 || needed > self.motion.len() - i {
                break;
            }
            let mv = field.unwrap_or_default();
            if !meta.skip
                && meta.reference == 0
                && meta.fine == 0
                && mv == [mv[0]; 4]
                && mv[0].0.unsigned_abs() + mv[0].1.unsigned_abs() <= 64
            {
                needed -= 1;
            }
        }
        needed == 0
    }
}

impl Picture {
    // A coded Direct block has the same predictors as B_Skip. Compare
    // the actual bit difference with the SSE saved by its residual.
    // Only copy pixels after all three planes have passed the test.
    fn prefer_b_skip(
        &mut self,
        planes: [Plane<'_>; 3],
        refs: [&Picture; 2],
        at: [usize; 2],
        prediction: &super::Luma16,
        blend: Blend<'_>,
        limit: u64,
    ) -> bool {
        let Some((_, uv)) = self.direct_error(planes, refs, at, prediction, blend, limit) else {
            return false;
        };
        self.store_prediction(at, prediction, &uv);
        true
    }

    // Squared error of an uncropped prediction over all three planes and
    // its chroma samples, or None as soon as the error exceeds the limit.
    fn direct_error(
        &self,
        planes: [Plane<'_>; 3],
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        prediction: &super::Luma16,
        blend: Blend<'_>,
        limit: u64,
    ) -> Option<(u64, [[[u8; 8]; 8]; 2])> {
        let error = |src: Plane<'_>, samples: &[u8], side: usize| {
            let origin = Plane {
                data: &src.data[y * side / 16 * src.stride + x * side / 16..],
                stride: src.stride,
            };
            let pred = Plane {
                data: samples,
                stride: side,
            };
            let sse = if side == 16 {
                self.y.dsp.block_error::<16>(origin, pred, None, u32::MAX)
            } else {
                self.y.dsp.block_error::<8>(origin, pred, None, u32::MAX)
            };
            u64::from(sse.expect("uncropped Direct prediction"))
        };
        let mut sse = error(planes[0], prediction.as_flattened(), 16);
        if sse > limit {
            return None;
        }
        let uv = [0, 1].map(|i| {
            super::ChromaRef {
                past: &refs[0].uv[i],
                mv: blend.1.map(|m| m[0].unwrap_or_default()),
                future: Some(blend.chroma(i)),
                sub: None,
                weight: super::PredictionWeight::IDENTITY,
            }
            .predict(x / 2, y / 2)
        });
        for (plane, samples) in planes[1..].iter().zip(&uv) {
            sse += error(*plane, samples.as_flattened(), 8);
            if sse > limit {
                return None;
            }
        }
        Some((sse, uv))
    }

    fn store_prediction(
        &mut self,
        [x, y]: [usize; 2],
        prediction: &super::Luma16,
        uv: &[[[u8; 8]; 8]; 2],
    ) {
        fn copy<const N: usize>(
            dst: &mut super::Component,
            x: usize,
            y: usize,
            src: &[[u8; N]; N],
        ) {
            for (j, row) in src.iter().enumerate() {
                let start = (y + j) * dst.stride + x;
                dst.pixels[start..start + N].copy_from_slice(row);
            }
            dst.clear_counts(x, y, N);
        }
        copy(&mut self.y, x, y, prediction);
        for (c, src) in self.uv.iter_mut().zip(uv) {
            copy(c, x / 2, y / 2, src);
        }
    }

    fn probe_direct(
        &mut self,
        planes: [Plane<'_>; 3],
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        motion: Motion,
        mix: Mix,
        limit: u32,
    ) -> bool {
        if x + 16 > self.y.width || y + 16 > self.y.height {
            return false;
        }
        let mut pred = [[0; 16]; 16];
        for l in 0..2 {
            let Some(mv) = motion[l] else { continue };
            let r = refs[l];
            let rx = x as i32 * 4 + mv.0;
            let ry = (y + r.y.origin) as i32 * 4 + mv.1;
            if rx < 0 || ry < 0 || !r.valid_phase(ry) {
                return false;
            }
            let mut tmp = [[0; 16]; 16];
            let blend = l == 1 && motion[0].is_some();
            if r.y
                .dsp
                .luma_16x16(
                    r.y.coded(),
                    [rx as usize, ry as usize],
                    if blend { &mut tmp } else { &mut pred },
                )
                .is_none()
            {
                return false;
            }
            if blend {
                for j in 0..16 {
                    for i in 0..16 {
                        pred[j][i] = mix.sample(pred[j][i], tmp[j][i]);
                    }
                }
            }
        }
        if !self.y.probe_rows(planes[0], x, y, &pred, limit) {
            return false;
        }
        for i in 0..2 {
            let pred = super::Component::predict_b_chroma(
                &refs[0].uv[i],
                &refs[1].uv[i],
                x / 2,
                y / 2,
                motion,
                mix,
            );
            if !self.uv[i].probe_rows(planes[i + 1], x / 2, y / 2, &pred, limit / 4) {
                return false;
            }
        }
        self.y.clear_counts(x, y, 16);
        for plane in &mut self.uv {
            plane.clear_counts(x / 2, y / 2, 8);
        }
        true
    }

    pub(crate) fn encode_b(
        &mut self,
        w: &mut BitWriter,
        planes: [Plane<'_>; 3],
        past: &Picture,
        future: &Picture,
        job: Job,
        scratch: &mut Scratch,
    ) -> Result<Trial, Error> {
        let crate::References::Bidirectional(distances) = job.references else {
            return Err(Error::Range);
        };
        let cols = self.y.stride / 16;
        let mut prior = self.slice_qp(job);
        let mut cabac = cabac::State::new(prior, true);
        // Only the previous row and the current left neighbour are needed.
        let Scratch {
            row,
            filter_row,
            hints,
            search,
            prepared,
            ..
        } = scratch;
        row.resize(cols, Block::default());
        row.fill(Block::default());
        let check_intra = job.b_prediction.intra8x8 && job.rdo.is_some();
        let filter = job.b_prediction.deblock;
        if check_intra {
            self.y.angular = job.angular;
            self.y.intra_satd = job.intra_satd;
            // Inter neighbours supply DC for most-probable mode prediction.
            self.y.modes.fill(2);
            if filter {
                filter_row.resize(cols, [Default::default(); 4]);
            }
        }
        let mut pending = [Default::default(); 4];
        let translation = if job.search.strategy == MotionSearch::Coupled && job.qp < 51 {
            future.translation().map(|v| {
                // The right child starts at the midpoint, but the future
                // P picture describes the full anchor interval.
                if job.branch == crate::Branch::Right {
                    midpoint(v)[0]
                } else {
                    v
                }
            })
        } else {
            None
        };
        let mut corner = [None; 2];
        if job.prepare {
            self.local_hints.fill(None);
            let ready = std::mem::take(prepared);
            hints.resize(self.hints.len(), [Mv::default(); 2]);
            for (i, (slot, pair)) in self.hints.iter_mut().zip(hints.iter_mut()).enumerate() {
                let x = i * super::motion::STRIP;
                let width = (self.y.width - x).min(super::motion::STRIP);
                let shift = |r: &Picture| r.y.b_shift(planes[0], x, width, &job);
                if !ready {
                    pair[0] = shift(past);
                }
                // A coupled search derives its backward seed from list 0.
                pair[1] = if job.search.strategy == MotionSearch::Coupled
                    && (job.branch != crate::Branch::Middle || translation.is_some())
                {
                    Mv::default()
                } else {
                    shift(future)
                };
                *slot = pair[0];
            }
            self.guides.clear();
            search.prepare(self, planes[0], [past, future], job.branch, distances);
        }
        // A reference midpoint carries list-0 motion to its past
        // anchor. Clear the previous spans when a buffer changes role.
        self.anchor_spans = [distances[0].clamp(1, 64) as u8; 4];
        let mix = if job.weighted_p {
            Mix::implicit(distances)
        } else {
            Mix::EVEN
        };
        let temporal_scale = job.temporal_scale();
        let temporal = temporal_scale.is_some();
        let independent = job.search.strategy != MotionSearch::Local;
        let fast = job.search.strategy.projected();
        let strategy = match job.search.strategy {
            MotionSearch::Coupled
                if job.branch == crate::Branch::Middle && translation.is_none() =>
            {
                MotionSearch::Projected
            }
            other => other,
        };
        let coupled = strategy == MotionSearch::Coupled;
        // With flat, implicitly weighted B pictures we can use the
        // CABAC motion prices and residual gate of Thorough without
        // paying for its second P search on each anchor.
        let b_costs = match job.search.strategy {
            MotionSearch::Hierarchical if job.weighted_p && self.recording_rdo => {
                MotionSearch::Thorough
            }
            other => other,
        };
        let price_motion =
            job.rdo.is_some() && matches!(b_costs, MotionSearch::Thorough | MotionSearch::Coupled);
        let metric = if job.search.paired_rms {
            Metric::Rms(self.y.dsp)
        } else {
            Metric::Sad(self.y.dsp)
        };
        let probe = job
            .b_prediction
            .spatial_probe_percent
            .filter(|_| !temporal && job.rdo.is_some());
        let mut changed = false;
        let mut quant = None;
        let mut trial = LumaTrial::default();
        let mut all_skip = true;
        let challengers = if job.rdo.is_some() {
            job.b_prediction.challengers
        } else {
            BChallengers::One
        };
        let wide = challengers != BChallengers::One;
        let full = challengers == BChallengers::All;
        // Extensive intra coding in the anchor means this whole area is
        // hard to predict. Another flat predictor will not change that.
        let saturated = job.search.intra_clusters.is_some_and(|c| {
            let n = future.motion.iter().filter(|m| m.is_none()).count();
            n * 100 > future.motion.len() * usize::from(c.max_percent)
        });
        let mut choices = Vec::with_capacity(5);
        for idx in 0..self.motion.len() {
            let (x, y) = (idx % cols * 16, idx / cols * 16);
            if x == 0 && cabac.bit_len(w) / 8 + 1 > job.limit {
                return Ok(Trial::OverBudget {
                    early: idx * 2 <= self.motion.len(),
                });
            }
            let neighbours = [
                (x > 0).then(|| self.meta[idx - 1]),
                (y > 0).then(|| self.meta[idx - cols]),
            ];

            if idx != 0 {
                cabac.writer(w).terminate(false);
            }
            let qp = if job.tools.variance_aq {
                self.target_qp(idx, job.qp)
            } else {
                job.qp
            };
            let price = decision::lambda(qp).max(1);
            let col = idx % cols;
            let left = if col > 0 {
                row[col - 1]
            } else {
                Block::default()
            };
            let top = row[col];
            let right = row.get(col + 1).map(|n| n.mv[2]);
            let edges = Edges {
                left,
                top,
                right: right.unwrap_or(if col > 0 { corner } else { [None; 2] }),
                narrow_right: right.unwrap_or(top.mv[2]),
            };
            corner = top.mv[3];
            let candidates = edges.candidates(Shape::Whole, 0, &[[None; 2]; 4]);
            let predictor = [0, 1].map(|l| Mv::median(candidates.map(|v| v[l])));
            let active = [0, 1].map(|l| candidates.iter().any(|v| v[l].is_some()));
            let colocated = future.motion[idx];
            // For the right child the P motion spans both halves. The
            // child's list 0 starts at the midpoint instead. Only scale
            // the search seed. Spatial direct needs the original field.
            let seed = colocated.map(|field| {
                if job.branch == crate::Branch::Right {
                    midpoint(field[0])[0]
                } else {
                    field[0]
                }
            });
            let mut direct = if temporal {
                None
            } else {
                spatial_motion(
                    predictor,
                    active,
                    colocated,
                    future.meta[idx].reference != 0,
                    future.fine(idx).is_none(),
                    probe.is_some(),
                )
            };
            let scale = u32::from(job.b_prediction.direct_skip);
            if scale != 0
                && !filter
                && !check_intra
                && !temporal
                && probe.is_none()
                && job.branch != crate::Branch::Middle
                && let Some(mv) = direct
                && self.probe_direct(
                    planes,
                    [past, future],
                    [x, y],
                    mv,
                    mix,
                    (price * price * scale).min(256 * 36),
                )
            {
                cabac.writer(w).b_skip(neighbours, true);
                self.meta[idx] = Meta {
                    skip: true,
                    qp: prior,
                    ..Meta::default()
                };
                self.motion[idx] = mv[0].map(|v| [v; 4]);
                row[col] = Block {
                    mv: [mv; 4],
                    ..Block::default()
                };
                changed = false;
                continue;
            }
            let prices = price_motion
                .then(|| cabac.motion_prices(neighbours, [left.delta[1], top.delta[2]], price));
            let rates = MotionCost {
                prices: prices.as_ref(),
                metric,
                predictor,
                direct,
                tuning: job.b_prediction,
                // Near the QP ceiling a B picture can spend its entire
                // budget on explicit motion alone. Give inferred motion
                // its full advantage where little residual can survive.
                price: price.min(if temporal && qp >= 48 { 40 } else { 12 }),
                distances,
                mix,
            };
            trial.load(&self.y, planes[0], x, y);
            let inferred = temporal_scale.and_then(|scale| {
                trial.temporal_prediction([past, future], [x, y], idx, metric, scale, mix)
            });
            // A cheap inferred vector can end both list searches. It
            // is still tested for residual energy in every component.
            let mut spatial_direct = None;
            let quick = if fast {
                let [a, b] = predictor;
                let reversible = (a.0 + b.0).abs() + (a.1 + b.1).abs() <= 3;
                let limit = if job.search.strategy == MotionSearch::Coupled && job.qp == 51 {
                    // AQ has no headroom left anywhere in the picture.
                    // Explicit motion now competes with the entire residual
                    // budget. Reserve the tighter bound for reference B.
                    let allowance = match (coupled, reversible) {
                        (true, true) => 112,
                        (true, false) => 80,
                        (false, true) => 70,
                        (false, false) => 50,
                    };
                    price.min(80) * allowance
                } else if coupled {
                    // For a disposable residual, use the actual quantization
                    // step. Allow more error when the two predictors cancel.
                    price * if reversible { 80 } else { 44 }
                } else {
                    // Round the capped allowance down to whole bits.
                    price * (44 * rates.price / price)
                };
                // Cap the extra Direct allowance at the motion bit price.
                // Using the full quantizer here can wipe out weak motion
                // at low rates. Reference B has a tighter residual bound.
                let limit = if translation.is_some() {
                    let allowance = match (job.branch == crate::Branch::Middle, reversible) {
                        (true, true) => 120,
                        (true, false) => 67,
                        (false, true) => 160,
                        (false, false) => 90,
                    };
                    limit.max(price.min(12) * allowance)
                } else {
                    limit
                };
                let limit = if challengers == BChallengers::Intra {
                    limit * 80 / 100
                } else {
                    limit
                };
                if let Some(p) = &inferred {
                    (p.cost <= limit).then_some((p.pair.mv.map(Some), p.cost, p.pair.pixels[2]))
                } else {
                    direct.and_then(|mv| {
                        let pixels =
                            Pair::spatial_prediction(None, [past, future], [x, y], mv, mix)?;
                        let cost = metric.error(&trial.src, &pixels);
                        spatial_direct = Some((pixels, cost));
                        (cost <= limit).then_some((mv, cost, pixels))
                    })
                }
            } else {
                None
            };
            let (mut selected, mut cost, pair) = if let Some((mv, cost, pixels)) = quick {
                trial.pred = pixels;
                direct = Some(mv);
                (mv, cost, None)
            } else if inferred
                .as_ref()
                .is_some_and(|probe| probe.cost <= rates.price * u32::from(rates.tuning.early_exit))
            {
                let probe = inferred.unwrap();
                trial.pred = probe.pair.pixels[2];
                direct = Some(probe.pair.mv.map(Some));
                (probe.pair.mv.map(Some), probe.cost, Some(probe.pair))
            } else {
                let cached = inferred.as_ref().map(|p| &p.pair);
                let (mut selected, mut cost, mut pair) = if independent {
                    search.choose(
                        &mut trial,
                        search::BlockSearch {
                            refs: [past, future],
                            xy: [x, y],
                            translation,
                            seed: seed.unwrap_or_default(),
                            strategy,
                            rates,
                            hints,
                        },
                        cached,
                    )
                } else {
                    trial.choose(
                        [past, future],
                        [x, y],
                        seed.unwrap_or_default(),
                        hints[x / super::motion::STRIP],
                        rates,
                        cached,
                    )
                };
                // A strip cannot describe a turning object. When the score
                // exceeds the per-sample threshold, search list 0 and use the
                // anchor displacement to infer a corresponding list 1 candidate.
                if !independent
                    && cost > u32::from(job.b_prediction.local_search) * 256
                    && (!self.recording_rdo || cost > 128 * rates.price)
                {
                    let mv = self
                        .search(past, planes[0], [x, y], job.tools.subpixel.into(), qp, None)
                        .mv[0];
                    let other = if self.recording_rdo {
                        // PictureStats counts only forward searches. Keep
                        // the search of list 1 out of all four counters.
                        #[cfg(feature = "residual_stats")]
                        let forward = std::mem::take(&mut self.search_stats);
                        let backward = self
                            .search(
                                future,
                                planes[0],
                                [x, y],
                                job.tools.subpixel.into(),
                                qp,
                                None,
                            )
                            .mv[0];
                        #[cfg(feature = "residual_stats")]
                        {
                            self.search_stats = forward;
                        }
                        backward
                    } else {
                        seed.map_or(predictor[1], |v| mv.minus(v))
                    };
                    let saved = trial.pred;
                    let (candidate, revised, local_pair) = trial.choose(
                        [past, future],
                        [x, y],
                        seed.unwrap_or_default(),
                        [mv, other],
                        rates,
                        Some(&pair),
                    );
                    if revised < cost {
                        selected = candidate;
                        pair = local_pair;
                        cost = revised;
                    } else {
                        trial.pred = saved;
                    }
                }
                if let Some(probe) = inferred
                    && probe.cost <= cost
                {
                    trial.pred = probe.pair.pixels[2];
                    selected = probe.pair.mv.map(Some);
                    cost = probe.cost;
                    direct = Some(selected);
                }
                (selected, cost, Some(pair))
            };
            // A jointly good average may lose both single-list searches.
            // Keep their pixels available for the later split trial.
            if let (Some(percent), Some(motion)) = (probe, direct)
                && motion != selected
                && cost > 0
                && let Some((pixels, error)) = spatial_direct.or_else(|| {
                    let pixels = Pair::spatial_prediction(
                        pair.as_ref(),
                        [past, future],
                        [x, y],
                        motion,
                        mix,
                    )?;
                    Some((pixels, metric.error(&trial.src, &pixels)))
                })
                && error * 100 <= cost * u32::from(percent)
            {
                selected = motion;
                cost = error;
                trial.pred = pixels;
            }
            // Direct and skipped blocks contribute zero MVD to CABAC
            // contexts, while motion prediction still needs both vectors.
            let delta = [0, 1].map(|i| {
                selected[i].map(|v| {
                    if direct == Some(selected) {
                        Mv::default()
                    } else {
                        v.minus(predictor[i])
                    }
                })
            });
            let mut block = Block {
                mv: [selected; 4],
                delta: [delta; 4],
            };
            let mut whole_direct = direct == Some(selected);
            // A temporal slice can signal four distinct vector pairs with
            // one Direct or Skip. A partition trial would reuse different
            // single-vector pixels, so keep only the better whole candidate.
            let mut projected = false;
            if let Some(scale) = temporal_scale
                && job.weighted_p
                && (self.recording_rdo || rates.tuning.temporal_8x8)
                && cost > 0
                && let Some(field) = colocated
                && field != [field[0]; 4]
                && future.meta[idx].reference == 0
                && future.meta[idx].fine == 0
                && let Some((mv, pixels)) =
                    projected_quadrants([past, future], [x, y], field, scale, mix)
            {
                let error = metric.error(&trial.src, &pixels);
                if error <= cost {
                    cost = error;
                    trial.pred = pixels;
                    whole_direct = true;
                    projected = true;
                    block = Block {
                        mv,
                        delta: [[Some(Mv::default()); 2]; 4],
                    };
                }
            } else if temporal
                && !job.weighted_p
                && rates.tuning.temporal_8x8
                && !whole_direct
                && let Some((tiles, pixels, score)) =
                    trial.midpoint_quadrants([past, future], [x, y], idx, metric)
                && score <= cost
            {
                trial.pred = pixels;
                block = tiles;
                cost = score;
                whole_direct = true;
                projected = true;
            }
            let mut shape = Shape::Whole;
            choices.clear();
            // Reserve the split and spatial RDO trials for predictions
            // whose residual is large at this block's quantizer.
            let threshold = if wide { 100 } else { 150 };
            let contested = !coupled || cost > price * threshold;
            if contested
                && !projected
                && let Some(pair) = &pair
                && let Some(extra) = rates.tuning.partition_cost
                && cost > rates.price * (u32::from(extra) + u32::from(rates.tuning.single))
            {
                let search = SplitSearch {
                    edges,
                    rates,
                    extra,
                };
                let saved = trial.pred;
                if let Some((split, winner)) = search.choose(&mut trial, pair, cost) {
                    if job.rdo.is_some() {
                        choices.push(Choice {
                            shape: split,
                            block: winner,
                            intra: None,
                            pixels: trial.pred,
                        });
                        trial.pred = saved;
                    } else {
                        block = winner;
                        shape = split;
                    }
                }
            }
            if quant != Some(qp) {
                self.luma = Quant::new(qp);
                self.chroma = Quant::new(Quant::chroma_qp(qp));
                quant = Some(qp);
            }
            // Without the wide search keep at most one challenger. If there
            // is no split, compare spatial and inter activity in the same
            // SATD units. The four means only screen the trial. Intra uses
            // reconstructed edges.
            let intra_rate = u32::from(crate::tuning::IntraProbe::default().bits) * price;
            if contested
                && check_intra
                && pair.is_some()
                && qp >= 12
                && (wide || choices.is_empty())
                && cost > intra_rate
            {
                let inter = self
                    .y
                    .dsp
                    .satd_16x16(&trial.src, &trial.pred)
                    .into_iter()
                    .sum::<u32>();
                let mut add = |basis| {
                    choices.push(Choice {
                        shape: Shape::Whole,
                        block: Block::default(),
                        intra: Some(basis),
                        pixels: trial.pred,
                    });
                };
                let spatial = self.y.dsp.spatial_satd_16x16(&trial.src);
                if spatial + intra_rate < inter {
                    add(super::Basis::Large);
                    if full && trial.edge_strength() > 12 {
                        add(super::Basis::Small);
                    }
                }
                if wide
                    && !saturated
                    && spatial * 3 < inter * 4
                    && self.y.intra16_satd(&trial.src, [x, y]) + 4 * price < inter
                {
                    add(super::Basis::Intra16);
                }
            }
            // Only fill a free trial slot. Keep explicit motion separate
            // from direct even if the original prediction could skip.
            if self.recording_rdo
                && let Some(pair) = &pair
                && (full || choices.is_empty())
                && cost > rates.price * 48
                && let Some((other, i)) =
                    pair.alternate_direction(&trial.src, block.mv[0], direct, rates, cost)
            {
                choices.push(Choice {
                    shape: Shape::Whole,
                    block: other,
                    intra: None,
                    pixels: pair.pixels[i],
                });
            }
            // Compare reconstructed YUV and the CABAC interval from the
            // same committed neighbours. Replay the challenger only on a win.
            let empty = !projected
                && shape == Shape::Whole
                && choices.is_empty()
                && projected::Limit::for_block(
                    b_costs,
                    job.branch == crate::Branch::Middle,
                    cost,
                    qp,
                )
                .is_some_and(|limit| {
                    self.accept_prediction(
                        [past, future],
                        planes,
                        [x, y],
                        &trial,
                        (selected, mix),
                        limit,
                    )
                });
            let compete = |picture: &Picture, bits: u64| {
                if picture.recording_rdo {
                    // Recording applies a positive QP offset to B pictures.
                    // Use half the normal bit price in this final comparison.
                    picture.rd_cost(planes, [x, y], qp, 0)
                        + ((super::rdo::price_q8(qp) * bits) >> 1)
                } else {
                    picture.rd_cost(planes, [x, y], qp, bits)
                }
            };
            // The decoder's Direct prediction without a residual competes
            // with every coded mode, even when explicit motion matched
            // the source more closely before quantization.
            let inherited = if full
                && !empty
                && !projected
                && !whole_direct
                && !temporal
                && self.structural_rdo == 0
                && x + 16 <= self.y.width
                && y + 16 <= self.y.height
                && let Some(motion) = direct
            {
                spatial_direct
                    .map(|(pixels, _)| pixels)
                    .or_else(|| {
                        Pair::spatial_prediction(pair.as_ref(), [past, future], [x, y], motion, mix)
                    })
                    .and_then(|pixels| {
                        let blend = Blend(future, [motion; 4], mix);
                        let (sse, uv) = self.direct_error(
                            planes,
                            [past, future],
                            [x, y],
                            &pixels,
                            blend,
                            u64::MAX,
                        )?;
                        let bits = cabac.b_skip_bits(neighbours);
                        let price = super::rdo::price_q8(qp) * bits;
                        let price = price >> u32::from(self.recording_rdo);
                        Some(((sse << 16) + price, motion, pixels, uv))
                    })
            } else {
                None
            };
            let mut best = inherited.as_ref().map(|v| (v.0, None));
            let measure = !choices.is_empty() || best.is_some();
            // The 8×8 inverse transform writes reconstructed samples over
            // the prediction. Every replay needs its original predictor.
            let whole = (block, shape, measure.then_some(trial.pred));
            let start = if measure { cabac.position(w) } else { 0 };
            let saved = (measure || whole_direct && !empty).then(|| cabac.clone());
            let mut next = 0;
            let mut replay = false;
            let mut dirty = false;
            loop {
                if empty {
                    let mut syntax = cabac.writer(w);
                    syntax.b_skip(neighbours, whole_direct);
                    if !whole_direct {
                        syntax.b_inter(
                            neighbours,
                            shape,
                            &block.delta,
                            [&left.delta, &top.delta],
                            false,
                        );
                        syntax.pattern(neighbours, 0);
                        all_skip = false;
                    }
                    self.meta[idx] = Meta {
                        skip: whole_direct,
                        ..Default::default()
                    };
                    break;
                }
                let choice = choices.get(next);
                let intra = choice.and_then(|c| c.intra);
                if let Some(c) = choice {
                    (shape, block, trial.pred) = (c.shape, c.block, c.pixels);
                } else if let Some(pixels) = whole.2 {
                    (block, shape, trial.pred) = (whole.0, whole.1, pixels);
                }
                if dirty && intra.is_none() {
                    // The last trial populated prediction modes. Restore
                    // the DC values an inter winner contributes.
                    self.y.clear_modes([x, y]);
                }
                dirty = intra.is_some();
                let probing = choice.is_some() && !replay;
                let can_skip = choice.is_none() && shape == Shape::Whole && whole_direct;
                let inferred = can_skip && job.rdo.is_some();
                self.meta[idx] = Meta {
                    b_intra: intra.is_some(),
                    ..Default::default()
                };
                let mut score = 0;
                let mut skip = false;
                let uncoded = (inferred
                    && self.recording_rdo
                    && self.structural_rdo == 0
                    && job.gaps.is_none()
                    && x + 16 <= self.y.width
                    && y + 16 <= self.y.height)
                    .then(|| (trial.pred, cabac.position(w)));
                let coded = w.try_bounded(usize::MAX, |writer| {
                    cabac.writer(writer).b_skip(neighbours, false);
                    if intra.is_none() {
                        cabac.writer(writer).b_inter(
                            neighbours,
                            shape,
                            &block.delta,
                            [&left.delta, &top.delta],
                            inferred,
                        );
                    }
                    let result = self.macroblock(
                        writer,
                        planes,
                        idx,
                        Plan {
                            trial: &mut trial,
                            inter4_rdo: crate::tuning::Inter4Rdo::Off,
                            basis: intra.unwrap_or(super::Basis::Auto),
                            refine: intra.is_none()
                                && job.rdo.is_some()
                                && job.b_prediction.inter_trellis,
                            qp,
                            p_slice: false,
                            neighbours,
                            b_prediction: intra.is_none().then_some(Blend(future, block.mv, mix)),
                            sub: None,
                            price: Some(price),
                            inter: intra.is_none().then_some(Prediction {
                                index: super::motion::Reference::Implicit,
                                reference: past,
                                mv: block.mv.map(|v| v[0].unwrap_or_default()),
                                // B list contexts live in the rolling row.
                                mvd: [Mv::default(); 4],
                                shape,
                                skip: Mv::default(),
                                simple: false,
                                exact_luma: false,
                            }),
                            delta: qp as i8 - prior as i8,
                            previous_delta: changed,
                        },
                        Some(&mut cabac),
                    )?;
                    if matches!(result, Coding::Pcm) && probing {
                        // A DC level outside the residual range.
                        score = u64::MAX;
                        return Ok(false);
                    }
                    if !matches!(result, Coding::Residual) {
                        return Err(Error::Range);
                    }
                    skip = can_skip && self.meta[idx].pattern == 0;
                    if skip {
                        return Ok(false);
                    }
                    if let Some((raw, initial)) = &uncoded {
                        let bits = cabac.position(writer) - initial;
                        let price = super::rdo::price_q8(qp) * 10;
                        let coded_cost = (self.rd_cost(planes, [x, y], qp, 0) << 4) + price * bits;
                        let overhead = price
                            * saved
                                .as_ref()
                                .expect("Direct checkpoint")
                                .b_skip_bits(neighbours);
                        if let Some(available) = coded_cost.checked_sub(overhead)
                            && self.prefer_b_skip(
                                planes,
                                [past, future],
                                [x, y],
                                raw,
                                Blend(future, block.mv, mix),
                                available >> 20,
                            )
                        {
                            self.meta[idx] = Meta::default();
                            skip = true;
                            return Ok(false);
                        }
                    }
                    if measure && !replay {
                        score = compete(self, cabac.position(writer) - start);
                    }
                    Ok(!probing && (replay || best.is_none_or(|(cost, _)| score <= cost)))
                })?;
                if !coded {
                    cabac.clone_from(saved.as_ref().expect("trial checkpoint"));
                }
                if probing {
                    if best.is_none_or(|(cost, _)| score < cost) {
                        best = Some((score, Some(next)));
                    }
                    next += 1;
                    continue;
                }
                if !replay && let Some((cost, winner)) = best {
                    if skip {
                        // The trial has rolled back. A skip changes exactly
                        // one bin from this interval, with no other syntax.
                        debug_assert_eq!(cabac.position(w), start);
                        score = compete(self, cabac.b_skip_bits(neighbours));
                    }
                    if cost < score {
                        if let Some(index) = winner {
                            next = index;
                            replay = true;
                            continue;
                        }
                        let (_, motion, pixels, uv) = inherited.as_ref().expect("Direct winner");
                        self.store_prediction([x, y], pixels, uv);
                        block = Block {
                            mv: [*motion; 4],
                            delta: [motion.map(|v| v.map(|_| Mv::default())); 4],
                        };
                        self.meta[idx] = Meta::default();
                        skip = true;
                    }
                }
                if skip {
                    cabac.writer(w).b_skip(neighbours, true);
                    self.meta[idx].skip = true;
                } else {
                    self.meta[idx].direct = inferred;
                    all_skip = false;
                }
                break;
            }
            // A reference B may use different lists in each quadrant.
            // Preserve the collocated zero test for its left child. A
            // list 1-only vector points forward, so reverse it when
            // seeding backward search. Its absolute components are exact.
            self.motion[idx] = if job.branch == crate::Branch::Middle {
                (!self.meta[idx].b_intra).then(|| block.backward())
            } else {
                block.mv[0][0].map(|_| block.mv.map(|m| m[0].unwrap_or_default()))
            };
            row[col] = block;
            // Intra16x16 signals a QP difference even without residual.
            let signalled = self.meta[idx].pattern != 0 || self.meta[idx].intra16;
            changed = signalled && qp != prior;
            if changed {
                prior = qp;
            }
            self.meta[idx].qp = prior;
            if filter {
                if check_intra {
                    // The top-left macroblock can be filtered only after
                    // this block has read its last unfiltered corner. Drain
                    // the last column here and the last row after the loop.
                    if idx >= cols && col > 0 {
                        self.filter_b_delayed(idx - cols - 1, col - 1, filter_row, &pending);
                    }
                    if idx >= cols && col + 1 == cols {
                        self.filter_b_delayed(idx - cols, col, filter_row, &top.mv);
                    }
                    pending = top.mv;
                } else {
                    self.filter_b(idx, &left.mv, &top.mv, &block.mv);
                }
            }
        }
        if filter && check_intra {
            for (col, block) in row.iter().enumerate() {
                self.filter_b_delayed(self.motion.len() - cols + col, col, filter_row, &block.mv);
            }
        }
        #[cfg(feature = "residual_stats")]
        {
            self.residual_q8 = cabac.residual_q8;
        }
        cabac.writer(w).terminate(true);
        Ok(Trial::Complete { all_skip })
    }
}

// One complete coding choice, in the order the trials visit them.
struct Choice {
    shape: Shape,
    block: Block,
    intra: Option<super::Basis>,
    pixels: super::Luma16,
}

struct SplitSearch<'a> {
    edges: Edges,
    rates: MotionCost<'a>,
    extra: u8,
}

impl SplitSearch<'_> {
    // Reuse both list winners, even if the whole block chose one direction.
    // Measure the three directions once per quadrant and reuse for all shapes.
    fn choose(
        &self,
        trial: &mut LumaTrial,
        choices: &Pair,
        mut best: u32,
    ) -> Option<(Shape, Block)> {
        let pair = choices.mv;
        let pixels = &choices.pixels;
        let errors = [0, 1, 2].map(|dir| choices.quadrants(dir, &trial.src, self.rates.metric));
        let price = self.rates.price;
        let base = price * u32::from(self.rates.tuning.single);
        let extra = price * u32::from(self.extra);
        let bound = (0..4)
            .map(|i| errors.iter().map(|e| e[i]).min().unwrap())
            .sum::<u32>();
        if bound + base + extra >= best {
            return None;
        }
        let mut result = None;
        let vectors = [[Some(pair[0]), None], [None, Some(pair[1])], pair.map(Some)];
        for shape in [Shape::Horizontal, Shape::Vertical, Shape::Quads] {
            let mut cost = base + extra * (shape.starts().len() as u32 - 1);
            let mut block = Block::default();
            let mut choices = [0; 4];
            for &part in shape.starts() {
                let covers = |k: usize| match shape {
                    Shape::Horizontal => k / 2 == part / 2,
                    Shape::Vertical => k % 2 == part % 2,
                    _ => k == part,
                };
                let pred = self.edges.predict(shape, part, &block.mv);
                let diffs = [0, 1].map(|l| pair[l].minus(pred[l]));
                let rate = diffs.map(|d| {
                    price
                        * 2
                        * ((2 * d.0.unsigned_abs() + 1).ilog2()
                            + (2 * d.1.unsigned_abs() + 1).ilog2())
                });
                let prices = [
                    rate[0],
                    rate[1],
                    rate[0]
                        + rate[1]
                        + price
                            * u32::from(
                                self.rates
                                    .tuning
                                    .bidirectional
                                    .saturating_sub(self.rates.tuning.single),
                            ),
                ];
                let (value, dir) = (0..3)
                    .map(|l| {
                        (
                            prices[l]
                                + (0..4)
                                    .filter(|&k| covers(k))
                                    .map(|k| errors[l][k])
                                    .sum::<u32>(),
                            l,
                        )
                    })
                    .min()
                    .unwrap();
                cost += value;
                if cost >= best {
                    break;
                }
                for (k, choice) in choices.iter_mut().enumerate() {
                    if covers(k) {
                        *choice = dir;
                        block.mv[k] = vectors[dir];
                        block.delta[k] = [0, 1].map(|l| vectors[dir][l].map(|_| diffs[l]));
                    }
                }
            }
            if cost < best && choices.iter().any(|&d| d != choices[0]) {
                best = cost;
                result = Some((shape, block, choices));
            }
        }
        let (shape, block, choices) = result?;
        for (k, d) in choices.into_iter().enumerate() {
            let i = k % 2 * 8;
            let y = k / 2 * 8;
            for (dst, src) in trial.pred[y..y + 8].iter_mut().zip(&pixels[d][y..y + 8]) {
                dst[i..i + 8].copy_from_slice(&src[i..i + 8]);
            }
        }
        Some((shape, block))
    }
}

impl LumaTrial {
    fn choose(
        &mut self,
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        seed: Mv,
        hint: [Mv; 2],
        rates: MotionCost<'_>,
        cached: Option<&Pair>,
    ) -> (Motion, u32, Pair) {
        let mut pred = [[[0u8; 16]; 16]; 2];
        let mut vectors = [Mv::default(); 2];
        let mut best = [u32::MAX; 2];
        let mut rate = [0; 2];
        let MotionCost {
            metric,
            price,
            distances,
            mix,
            predictor,
            direct,
            tuning,
            ..
        } = rates;
        let mut errors = [None; 2];
        let mut scores = [0; 2];
        for l in 0..2 {
            let r = refs[l];
            let div = (distances[0] + distances[1]) as i32;
            let factor = if l == 0 {
                distances[0] as i32
            } else {
                -(distances[1] as i32)
            };
            let idx = y / 16 * (r.y.stride / 16) + x / 16;
            let mut candidates = [Mv::default(); 12];
            candidates[..4].copy_from_slice(&[
                predictor[l],
                hint[l],
                Mv::default(),
                Mv(seed.0 * factor / div, seed.1 * factor / div),
            ]);
            // Keep the original candidates first, including their tie
            // order. Each reference can supply up to four motion hints.
            let mut count = 4;
            let recording = refs[0].recording_rdo && refs[1].recording_rdo;
            if recording
                && let Some(short) = cached.and_then(|pair| pair.retry(l, predictor[l], hint[l]))
            {
                candidates[..2].copy_from_slice(&short);
                count = 2;
            } else if recording {
                for reference in refs {
                    if let Some(field) = reference.motion[idx] {
                        let slot = usize::from(reference.meta[idx].reference);
                        let span = reference.anchor_spans[slot];
                        let mut previous = Mv::default();
                        for mv in field {
                            if mv != previous {
                                previous = mv;
                                candidates[count] = mv.projected(span, factor.clamp(-64, 64));
                                count += 1;
                            }
                        }
                    }
                }
            }
            for (i, &v) in candidates[..count].iter().enumerate() {
                if candidates[..i].contains(&v) {
                    continue;
                }
                let rx = x as i32 * 4 + v.0;
                let ry = (y + r.y.origin) as i32 * 4 + v.1;
                let diff = v.minus(predictor[l]);
                let bias = price
                    * 2
                    * ((2 * diff.0.unsigned_abs() + 1).ilog2()
                        + (2 * diff.1.unsigned_abs() + 1).ilog2());
                let penalty = if direct.is_some_and(|m| m[l] == Some(v)) {
                    0
                } else {
                    price * u32::from(tuning.non_direct)
                };
                // Distortion is nonnegative and ties retain the earlier
                // vector. Avoid interpolation when rate alone loses.
                if bias + penalty >= best[l] {
                    continue;
                }
                let mut buf = [[0; 16]; 16];
                let (pixels, quadrants) = if let Some(pair) = cached
                    && v == pair.mv[l]
                {
                    // Direct prediction can admit a fractional position on
                    // the last integer origin. Reusing its pixels must not
                    // enlarge the explicit search's vector range.
                    if !r.contains_luma([rx, ry]) && !r.can_extend([rx, ry]) {
                        continue;
                    }
                    (&pair.pixels[l], pair.quadrants(l, &self.src, metric))
                } else {
                    if r.project_luma([rx, ry], &mut buf).is_none() {
                        continue;
                    }
                    (&buf, metric.quadrants(&self.src, &buf))
                };
                let score = quadrants.iter().sum::<u32>() + bias;
                let cost = score + penalty;
                if cost < best[l] {
                    pred[l] = *pixels;
                    vectors[l] = v;
                    best[l] = cost;
                    errors[l] = Some(quadrants);
                    scores[l] = score;
                    rate[l] = bias;
                }
                if best[l] <= price * u32::from(tuning.early_exit) {
                    break;
                }
            }
        }
        let mut pair = Pair::new(vectors, pred, mix);
        pair.hints = Some(hint);
        let blend = match cached {
            Some(prev) if prev.mv == vectors => prev.quadrants(2, &self.src, metric),
            _ => metric.quadrants(&self.src, &pair.pixels[2]),
        };
        pair.errors = [errors[0], errors[1], Some(blend)];
        self.combine(rates, pair, scores, rate)
    }

    // Compare the three directions of one given vector pair. Reuse the
    // interpolation of a list whose search already ended on its vector.
    fn price_pair(
        &mut self,
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        vectors: [Mv; 2],
        rates: MotionCost<'_>,
        known: &Pair,
    ) -> Option<(Motion, u32, Pair)> {
        let mut pixels = [[[0; 16]; 16]; 2];
        let mut errors = [None; 3];
        let mut scores = [0; 2];
        let mut rate = [0; 2];
        for l in 0..2 {
            let (r, v) = (refs[l], vectors[l]);
            let at = [x as i32 * 4 + v.0, (y + r.y.origin) as i32 * 4 + v.1];
            let error = if known.mv[l] == v {
                pixels[l] = known.pixels[l];
                known.quadrants(l, &self.src, rates.metric)
            } else {
                r.project_luma(at, &mut pixels[l])?;
                rates.metric.quadrants(&self.src, &pixels[l])
            };
            rate[l] = rates.price * decision::bits(v.minus(rates.predictor[l]));
            scores[l] = error.iter().sum::<u32>() + rate[l];
            errors[l] = Some(error);
        }
        let mut pair = Pair::new(vectors, pixels, rates.mix);
        pair.errors = errors;
        Some(self.combine(rates, pair, scores, rate))
    }

    fn combine(
        &mut self,
        rates: MotionCost<'_>,
        pair: Pair,
        scores: [u32; 2],
        rate: [u32; 2],
    ) -> (Motion, u32, Pair) {
        let vectors = pair.mv;
        self.pred = pair.pixels[2];
        let single = [[Some(vectors[0]), None], [None, Some(vectors[1])]];
        let both = vectors.map(Some);
        let modes = [single[0], single[1], both];
        // Replace the independent searches' proxy vector costs. An
        // exact Direct match needs neither a list nor motion deltas.
        let syntax = if let Some(prices) = rates.prices {
            let mut bits = prices.estimate([0, 1].map(|i| vectors[i].minus(rates.predictor[i])));
            for (cost, mode) in bits.iter_mut().zip(modes) {
                if Some(mode) == rates.direct {
                    *cost = 0;
                }
            }
            bits
        } else {
            let [a, b] = rate;
            [
                a + rates.direction(single[0]),
                b + rates.direction(single[1]),
                a + b + rates.direction(both),
            ]
        };
        let cost = [0, 1].map(|i| scores[i] - rate[i] + syntax[i]);
        let uni = usize::from(cost[1] < cost[0]);
        let bi = pair
            .quadrants(2, &self.src, rates.metric)
            .iter()
            .sum::<u32>()
            + syntax[2];
        if bi <= cost[uni] {
            (both, bi, pair)
        } else {
            self.pred = pair.pixels[uni];
            (single[uni], cost[uni], pair)
        }
    }
}

// Keep the inferred, explicit and split candidates in the same units.
#[derive(Clone, Copy)]
enum Metric {
    Sad(&'static super::DspFns),
    Rms(&'static super::DspFns),
}

impl Metric {
    fn quadrants(self, a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
        match self {
            Self::Sad(dsp) => dsp.sad_16x16(a, b),
            Self::Rms(dsp) => dsp.scaled_rms_16x16(a, b),
        }
    }

    fn error(self, a: &super::Luma16, b: &super::Luma16) -> u32 {
        self.quadrants(a, b).iter().sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmedia_core::Video;
    use wmedia_dsp::h264::DspFns;

    #[test]
    fn local_retry_preserves_predictor_priority_and_early_exit() {
        let [p, old, new, a, b] = std::array::from_fn(|i| Mv(i as i32, 0));
        let mut pair = Pair::new([a, b], [[[0; 16]; 16]; 2], Mix::EVEN);
        assert_eq!(pair.retry(0, p, new), None);
        pair.hints = Some([old, old]);
        // Prices span a zero cost, the early exit, larger values and
        // an out-of-bounds vector. Include ties and repeated candidates.
        for mut code in 0..5usize.pow(5) {
            let costs: [usize; 5] = std::array::from_fn(|_| {
                let n = code % 5;
                code /= 5;
                n
            });
            let choose = |list: &[Mv]| {
                let mut result = None;
                let mut best = 4;
                for &v in list {
                    let score = costs[v.0 as usize];
                    if score < best {
                        best = score;
                        result = Some(v);
                        if best <= 1 {
                            break;
                        }
                    }
                }
                result
            };
            let Some(winner) = choose(&[p, old, a, b]) else {
                continue;
            };
            pair.mv[0] = winner;
            for hint in [p, old, new, a, b] {
                if let Some(short) = pair.retry(0, p, hint) {
                    assert_eq!(
                        choose(&short),
                        choose(&[p, hint, a, b]),
                        "{costs:?} {short:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn alternate_direction_preserves_deltas_and_excludes_direct() {
        let mv = [Mv(2, -3), Mv(-1, 0)];
        let first = [Some(mv[0]), None];
        let second = [None, Some(mv[1])];
        let both = mv.map(Some);
        let mut pair = Pair::new(mv, [[[0; 16]; 16]; 2], Mix::EVEN);
        let rates = MotionCost {
            prices: None,
            metric: Metric::Sad(DspFns::portable()),
            tuning: Default::default(),
            predictor: [Mv(1, 2), Mv(-1, 1)],
            direct: Some(both),
            price: 1,
            distances: [1, 1],
            mix: Mix::EVEN,
        };
        let src = [[0; 16]; 16];
        let (block, index) = pair
            .alternate_direction(&src, first, Some(both), rates, 50)
            .unwrap();
        assert_eq!(index, 1);
        assert_eq!(block.mv, [second; 4]);
        assert_eq!(block.delta, [[None, Some(Mv(0, -1))]; 4]);
        pair.errors[1] = Some([128; 4]);
        assert!(
            pair.alternate_direction(&src, first, Some(both), rates, 50)
                .is_none()
        );
        let (block, index) = pair
            .alternate_direction(&src, second, Some(both), rates, 50)
            .unwrap();
        assert_eq!(index, 0);
        assert_eq!(block.delta, [[Some(Mv(1, -5)), None]; 4]);
    }

    #[test]
    fn direct_skip_checks_both_chroma_planes_and_reference_bounds() {
        let size = Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let make = |value| {
            let mut p = Picture::new(size, DspFns::portable());
            p.y.pixels.fill(value);
            for plane in &mut p.uv {
                plane.pixels.fill(value);
            }
            p
        };
        let (past, future) = (make(20), make(141));
        let mut src = make(81);
        let mut dst = make(0);
        let refs = [&past, &future];
        let both = [Some(Mv::default()); 2];
        assert!(dst.probe_direct(src.planes(), refs, [0, 0], both, Mix::EVEN, 0));
        for plane in dst.planes() {
            assert!(plane.data.iter().all(|&v| v == 81));
        }
        for i in 0..2 {
            src.uv[i].pixels[0] = 83;
            assert!(!dst.probe_direct(src.planes(), refs, [0, 0], both, Mix::EVEN, 15));
            assert!(dst.probe_direct(src.planes(), refs, [0, 0], both, Mix::EVEN, 16));
            src.uv[i].pixels[0] = 81;
            let mut single = [None; 2];
            single[i] = Some(Mv::default());
            assert!(dst.probe_direct(refs[i].planes(), refs, [0, 0], single, Mix::EVEN, 0));
            for mv in [Mv(-1, 0), Mv(0, 4)] {
                single[i] = Some(mv);
                assert!(!dst.probe_direct(refs[i].planes(), refs, [0, 0], single, Mix::EVEN, 0));
            }
        }
    }

    #[test]
    fn whole_chroma_matches_four_interpolated_blocks() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let make = |factor| {
            let mut p = Picture::new(size, DspFns::detect());
            for (i, v) in p.uv[0].pixels.iter_mut().enumerate() {
                *v = (i * factor + i / 13) as u8;
            }
            p
        };
        let (past, future) = (make(73usize), make(37usize));
        let (p, f) = (&past.uv[0], &future.uv[0]);
        for a in 0..8 {
            for b in 0..8 {
                let first = Mv(a, b);
                let second = Mv(-b, -a);
                let whole = super::super::Component::predict_b_chroma(
                    p,
                    f,
                    8,
                    8,
                    [Some(first), Some(second)],
                    Mix::EVEN,
                );
                for (x, y) in super::super::CHROMA {
                    let left = p.predict(8 + x, 8 + y, first, true);
                    let right = f.predict(8 + x, 8 + y, second, true);
                    for i in 0..16 {
                        assert_eq!(
                            whole[y + i / 4][x + i % 4],
                            ((left[i] + right[i] + 1) >> 1) as u8
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn temporal_votes_ignore_still_blocks_and_charge_unsupported_projections() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let mut anchor = Picture::new(size, DspFns::portable());
        anchor.motion.fill(Some([Mv::default(); 4]));
        assert!(!anchor.prefers_temporal());
        anchor.motion[0].as_mut().unwrap()[2] = Mv(-4, 2);
        assert!(anchor.prefers_temporal());
        anchor.meta[1].reference = 1;
        assert!(!anchor.prefers_temporal());
        anchor.motion[2] = Some([Mv(4, 0); 4]);
        assert!(anchor.prefers_temporal());
        anchor.meta[2].fine = 1;
        assert!(!anchor.prefers_temporal());
    }

    #[test]
    fn temporal_coverage_counts_only_supported_whole_projections() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let mut anchor = Picture::new(size, DspFns::portable());
        anchor.motion.fill(Some([Mv(4, 0); 4]));
        assert!(anchor.local_midpoints(100));
        anchor.meta[0].reference = 1;
        anchor.meta[1].fine = 1;
        anchor.motion[2].as_mut().unwrap()[1] = Mv(2, -1);
        anchor.motion[3] = Some([Mv(48, -17); 4]);
        anchor.motion[4] = Some([Mv(-48, 16); 4]);
        // Five of nine qualify. Round the required count upwards.
        assert!(anchor.local_midpoints(55));
        assert!(!anchor.local_midpoints(56));
        anchor.meta[5].skip = true;
        assert!(!anchor.local_midpoints(55));
        anchor.motion[6] = None;
        assert!(anchor.local_midpoints(44));
    }

    #[test]
    fn reference_midpoint_preserves_direction_per_quadrant() {
        let block = Block {
            mv: [
                [Some(Mv(1, -1)), None],
                [None, Some(Mv(1, 1))],
                [Some(Mv(0, 0)), Some(Mv(8, 0))],
                [None, Some(Mv(-5, 2))],
            ],
            ..Block::default()
        };
        let field = block.backward();
        assert_eq!(field, [Mv(1, -1), Mv(-1, -1), Mv(0, 0), Mv(5, -2)]);
        // The bottom-right motion rules out a whole-block zero override.
        assert_eq!(
            spatial_motion([Mv(4, 0); 2], [true; 2], Some(field), false, true, true),
            None
        );
    }

    #[test]
    fn spatial_motion_preserves_list_availability_and_checks_all_quadrants() {
        let predicted = [Mv(8, 0), Mv(-4, 2)];
        let small = [Mv(-1, 1); 4];
        let infer = |field, older, probe| {
            spatial_motion(predicted, [true, false], Some(field), older, true, probe)
        };
        assert_eq!(infer(small, false, false), None);
        assert_eq!(infer(small, false, true), Some([Some(Mv::default()), None]));
        assert_eq!(infer(small, true, true), Some([Some(predicted[0]), None]));
        let mut mixed = small;
        mixed[2] = Mv(0, -2);
        assert_eq!(infer(mixed, false, true), None);
        assert_eq!(
            spatial_motion(predicted, [true; 2], None, false, false, true),
            None
        );
        assert_eq!(
            spatial_motion(
                [Mv::default(); 2],
                [false; 2],
                Some(mixed),
                false,
                true,
                true
            ),
            Some([Some(Mv::default()); 2])
        );
    }

    #[test]
    fn spatial_probe_can_reuse_one_list_and_reject_an_invalid_reverse_vector() {
        let size = Video {
            width: 32.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let mut past = Picture::new(size, DspFns::portable());
        let mut future = Picture::new(size, DspFns::portable());
        past.y.pixels.fill(10);
        future.y.pixels.fill(111);
        let pair = Pair::new([Mv(0, 0); 2], [[[10; 16]; 16], [[111; 16]; 16]], Mix::EVEN);
        let predict = |a, b| {
            Pair::spatial_prediction(Some(&pair), [&past, &future], [0, 0], [a, b], Mix::EVEN)
        };
        assert_eq!(
            predict(Some(Mv(0, 0)), Some(Mv(4, 0))),
            Some([[61; 16]; 16])
        );
        assert_eq!(predict(None, Some(Mv(0, 0))), Some([[111; 16]; 16]));
        assert_eq!(predict(Some(Mv(0, 0)), Some(Mv(-1, 0))), None);
        assert_eq!(predict(Some(Mv(68, 0)), None), None);
    }

    #[test]
    fn midpoint_rounds_signed_odd_displacements_toward_positive_infinity() {
        let midpoint = |v| temporal_vectors(v, 128);
        assert_eq!(midpoint(Mv(3, -3)), [Mv(2, -1), Mv(-1, 2)]);
        assert_eq!(midpoint(Mv(-1, 1)), [Mv(0, 1), Mv(1, 0)]);
        assert_eq!(midpoint(Mv(0, 0)), [Mv::default(); 2]);
        for x in -256..=256 {
            let seed = Mv(x, 15 - x);
            let [past, future] = midpoint(seed);
            assert_eq!(past.minus(future), seed);
            assert_eq!(past, Mv((128 * x + 128) >> 8, (128 * (15 - x) + 128) >> 8));
        }
    }

    #[test]
    fn implicit_mix_uses_poc_distance_on_both_sides_of_the_midpoint() {
        for (distances, future) in [
            ([1, 1], 32),
            ([1, 3], 16),
            ([3, 1], 48),
            ([1, 2], 21),
            ([2, 1], 42),
            ([2, 2], 32),
        ] {
            let mix = Mix::implicit(distances);
            assert_eq!(mix.sample(0, 64), future);
            assert_eq!(mix.sample(64, 0), 64 - future);
            assert_eq!(mix.sample(255, 255), 255);
        }
    }

    #[test]
    fn asymmetric_direct_rounds_once_and_preserves_anchor_displacement() {
        let seed = Mv(14, -14);
        for (scale, expected) in [
            (64, Mv(4, -3)),
            (85, Mv(5, -5)),
            (171, Mv(9, -9)),
            (192, Mv(11, -10)),
        ] {
            let [past, future] = temporal_vectors(seed, scale);
            assert_eq!(past, expected);
            assert_eq!(past.minus(future), seed);
        }
    }

    #[test]
    fn midpoint_uses_only_uniform_motion_between_available_anchors() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let mut past = Picture::new(size, DspFns::portable());
        let mut future = Picture::new(size, DspFns::portable());
        past.y.pixels.fill(10);
        future.y.pixels.fill(111);
        let trial = LumaTrial {
            src: [[61; 16]; 16],
            ..Default::default()
        };
        let probe = |r: &Picture| {
            trial.temporal_prediction(
                [&past, r],
                [16, 16],
                4,
                Metric::Sad(DspFns::detect()),
                128,
                Mix::EVEN,
            )
        };
        // Intra blocks imply zero displacement even with unequal anchors.
        let intra = probe(&future).unwrap();
        assert_eq!(intra.pair.mv, [Mv::default(); 2]);
        assert_eq!(intra.cost, 0);
        future.motion[4] = Some([Mv(5, -3); 4]);
        let inter = probe(&future).unwrap();
        assert_eq!(inter.pair.mv, [Mv(3, -1), Mv(-2, 2)]);
        assert_eq!(inter.pair.pixels[2], trial.src);
        future.meta[4].reference = 1;
        assert!(probe(&future).is_none());
        future.meta[4].reference = 0;
        future.meta[4].fine = 1;
        assert!(probe(&future).is_none());
        future.meta[4].fine = 0;
        future.motion[4].as_mut().unwrap()[2] = Mv(6, -3);
        assert!(probe(&future).is_none());
        // At the left edge the reverse projection is outside the picture.
        future.motion[0] = Some([Mv(8, 0); 4]);
        assert!(
            trial
                .temporal_prediction(
                    [&past, &future],
                    [0, 0],
                    0,
                    Metric::Sad(DspFns::detect()),
                    128,
                    Mix::EVEN
                )
                .is_none()
        );
    }

    #[test]
    fn mixed_midpoint_projects_each_quadrant_and_guards_reference_margins() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let mut past = Picture::new(size, DspFns::portable());
        let mut future = Picture::new(size, DspFns::portable());
        for (i, v) in past.y.pixels.iter_mut().enumerate() {
            *v = (2 * (i % 48) + 2 * (i / 48)) as u8;
        }
        future.y.pixels.fill(1);
        let trial = LumaTrial::default();
        let field = [Mv(8, 0), Mv(0, -8), Mv(-16, 0), Mv(0, 16)];
        future.motion[4] = Some(field);
        let probe = |r: &Picture| {
            trial.midpoint_quadrants([&past, r], [16, 16], 4, Metric::Sad(DspFns::detect()))
        };
        let (block, pixels, cost) = probe(&future).unwrap();
        assert_eq!(block.mv, field.map(|mv| midpoint(mv).map(Some)));
        assert_eq!(block.delta, [[Some(Mv::default()); 2]; 4]);
        let expected = std::array::from_fn(|y| {
            std::array::from_fn(|x| {
                let shift = [1, -1, -2, 2][y / 8 * 2 + x / 8];
                (33 + (x + y) as i32 + shift) as u8
            })
        });
        assert_eq!(pixels, expected);
        assert_eq!(
            cost,
            Metric::Sad(DspFns::detect()).error(&trial.src, &expected)
        );
        future.meta[4].reference = 1;
        assert!(probe(&future).is_none());
        future.meta[4].reference = 0;
        future.meta[4].fine = 1;
        assert!(probe(&future).is_none());
        future.meta[4].fine = 0;
        future.motion[4] = Some([Mv::default(); 4]);
        assert!(probe(&future).is_none());
        future.motion[0] = Some([Mv(1, 0), Mv::default(), Mv::default(), Mv::default()]);
        let corner = |r: &Picture| {
            trial.midpoint_quadrants([&past, r], [0, 0], 0, Metric::Sad(DspFns::detect()))
        };
        assert!(corner(&future).is_some());
        future.motion[0].as_mut().unwrap()[0] = Mv(2, 0);
        assert!(corner(&future).is_none());
        future.motion[0].as_mut().unwrap()[0] = Mv(0, -1);
        assert!(corner(&future).is_some());
        future.independent = true;
        assert!(corner(&future).is_none());
    }

    #[test]
    fn rms_weights_localized_errors_more_than_uniform_residuals() {
        let rms = Metric::Rms(DspFns::detect());
        let blank = [[0; 16]; 16];
        let uniform = [[1; 16]; 16];
        let mut spot = blank;
        spot[0][0] = 64;
        assert_eq!(rms.error(&blank, &uniform), 256);
        assert_eq!(Metric::Sad(DspFns::detect()).error(&blank, &spot), 64);
        assert_eq!(rms.error(&blank, &spot), 512);
    }

    #[test]
    fn split_prediction_preserves_each_quadrants_direction_and_pixels() {
        let pair = Pair::new(
            [Mv::default(); 2],
            [[[20; 16]; 16], [[140; 16]; 16]],
            Mix::EVEN,
        );
        let zero = Mv::default();
        let edges = Edges {
            left: Block::default(),
            top: Block::default(),
            right: [None; 2],
            narrow_right: [None; 2],
        };
        let search = SplitSearch {
            edges,
            extra: 8,
            rates: MotionCost {
                prices: None,
                metric: Metric::Sad(DspFns::detect()),
                predictor: [zero; 2],
                direct: None,
                distances: [1, 1],
                mix: Mix::EVEN,
                price: 3,
                tuning: Default::default(),
            },
        };
        for (want, values) in [
            (Shape::Horizontal, [20, 20, 140, 140]),
            (Shape::Vertical, [140, 20, 140, 20]),
            (Shape::Quads, [80, 140, 20, 80]),
        ] {
            let mut trial = LumaTrial::default();
            for (j, row) in trial.src.iter_mut().enumerate() {
                for (i, v) in row.iter_mut().enumerate() {
                    *v = values[j / 8 * 2 + i / 8];
                }
            }
            let (shape, b) = search.choose(&mut trial, &pair, 10000).unwrap();
            assert_eq!(shape, want);
            assert_eq!(trial.src, trial.pred);
            for (mv, value) in b.mv.into_iter().zip(values) {
                assert_eq!(
                    mv,
                    [
                        (value != 140).then_some(zero),
                        (value != 20).then_some(zero)
                    ]
                );
            }
            assert!(search.choose(&mut trial, &pair, 0).is_none());
        }
    }

    #[test]
    fn cached_direct_samples_keep_the_explicit_motion_bounds() {
        let size = Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let anchor = Picture::new(size, DspFns::portable());
        let refs = [&anchor, &anchor];
        let phase = Mv(1, 0);
        let rates = MotionCost {
            prices: None,
            metric: Metric::Sad(DspFns::portable()),
            predictor: [phase; 2],
            direct: None,
            tuning: Default::default(),
            price: 1,
            distances: [1, 1],
            mix: Mix::EVEN,
        };
        let mut pixels = [[0; 16]; 16];
        anchor.project_direct([1, 0], &mut pixels).unwrap();
        let cached = Pair::new([phase; 2], [pixels; 2], Mix::EVEN);
        let mut trial = LumaTrial::default();
        let choose = |trial: &mut LumaTrial, cache| {
            trial
                .choose(refs, [0, 0], Mv::default(), [phase; 2], rates, cache)
                .2
                .mv
        };
        assert_eq!(choose(&mut trial, None), [Mv::default(); 2]);
        assert_eq!(choose(&mut trial, Some(&cached)), [Mv::default(); 2]);
    }

    #[test]
    fn rate_bound_keeps_first_tie_and_prices_direct_before_pruning() {
        let size = Video {
            width: 32.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let mut anchor = Picture::new(size, DspFns::portable());
        anchor.y.pixels.fill(0);
        // Moving one pixel right saves six SAD units and costs six
        // vector bits. A direct discount on list 0 breaks just that tie.
        for y in 0..6 {
            anchor.y.pixels[y * anchor.y.stride] = 1;
        }
        let refs = [&anchor, &anchor];
        let zero = Mv::default();
        let right = Mv(4, 0);
        let mut trial = LumaTrial::default();
        let mut rates = MotionCost {
            prices: None,
            metric: Metric::Sad(DspFns::detect()),
            predictor: [zero; 2],
            direct: None,
            tuning: Default::default(),
            price: 1,
            distances: [1, 1],
            mix: Mix::EVEN,
        };
        rates.tuning.early_exit = 0;
        rates.tuning.non_direct = 1;
        let (_, _, tied) = trial.choose(refs, [0, 0], Mv::default(), [right; 2], rates, None);
        assert_eq!(tied.mv, [zero; 2]);
        rates.direct = Some([Some(right), None]);
        let (_, _, direct) =
            trial.choose(refs, [0, 0], Mv::default(), [right; 2], rates, Some(&tied));
        assert_eq!(direct.mv, [right, zero]);

        for metric in [Metric::Sad(DspFns::detect()), Metric::Rms(DspFns::detect())] {
            rates.metric = metric;
            let (selected, cost, pair) =
                trial.choose(refs, [0, 0], Mv::default(), [right; 2], rates, None);
            let saved = trial.pred;
            for (dir, pixels) in pair.pixels.iter().enumerate() {
                assert_eq!(pair.errors[dir], Some(metric.quadrants(&trial.src, pixels)));
            }
            let (again, price, reused) =
                trial.choose(refs, [0, 0], Mv::default(), [right; 2], rates, Some(&pair));
            assert_eq!((again, price, reused.mv), (selected, cost, pair.mv));
            assert_eq!(trial.pred, saved);
            assert_eq!(reused.errors, pair.errors);
        }
    }

    #[test]
    fn prefer_direct_on_a_tie_but_keep_distinct_predictions() {
        let size = Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let mut past = Picture::new(size, DspFns::portable());
        let mut future = Picture::new(size, DspFns::portable());
        past.y.pixels.fill(32);
        future.y.pixels.fill(32);
        let predictor = [Mv::default(); 2];
        let forward = [Some(Mv::default()), None];
        let backward = [None, Some(Mv::default())];
        let both = predictor.map(Some);
        let check = |future: &Picture, value, direct, expected| {
            let mut trial = LumaTrial {
                src: [[value; 16]; 16],
                ..Default::default()
            };
            let rates = MotionCost {
                prices: None,
                metric: Metric::Sad(DspFns::detect()),
                predictor,
                direct,
                tuning: Default::default(),
                price: 8,
                distances: [1, 1],
                mix: Mix::EVEN,
            };
            let (selected, _, _) = trial.choose(
                [&past, future],
                [0, 0],
                future.motion[0].unwrap_or_default()[0],
                predictor,
                rates,
                None,
            );
            assert_eq!(selected, expected);
            assert_eq!(trial.pred, trial.src);
        };
        check(&future, 32, Some(backward), backward);
        check(&future, 32, Some(both), both);
        check(&future, 32, None, forward);
        future.y.pixels.fill(128);
        check(&future, 32, Some(both), forward);
        check(&future, 128, Some(forward), backward);
        check(&future, 80, Some(forward), both);
    }

    #[test]
    fn skip_distortion_and_counts_are_transactional() {
        let size = wmedia_core::Video {
            width: 50.try_into().unwrap(),
            height: 50.try_into().unwrap(),
        };
        for dsp in [
            wmedia_dsp::h264::DspFns::portable(),
            wmedia_dsp::h264::DspFns::detect(),
        ] {
            let make = |value| {
                let mut p = Picture::new(size, dsp);
                for comp in std::iter::once(&mut p.y).chain(&mut p.uv) {
                    comp.pixels.fill(value);
                    comp.counts.fill(9);
                }
                p
            };
            let (past, future) = (make(20), make(141));
            for (mv, mix, val) in [
                ([Some(Mv::default()), None], Mix::EVEN, 20),
                ([None, Some(Mv::default())], Mix::EVEN, 141),
                ([Some(Mv::default()); 2], Mix::EVEN, 81),
                ([Some(Mv::default()); 2], Mix(16), 50),
                ([Some(Mv::default()); 2], Mix(48), 111),
            ] {
                for flags in 1..8 {
                    let mut src = make(val);
                    let mut dst = make(11);
                    let mut sum = 0;
                    for (i, plane) in std::iter::once(&mut src.y).chain(&mut src.uv).enumerate() {
                        let side = if i == 0 { 16 } else { 8 };
                        if flags & (1 << i) != 0 {
                            let d = (i + 1) as u8;
                            plane.pixels[(side * 2 - 1) * plane.stride + side * 2 - 1] += d;
                            sum += u64::from(d).pow(2);
                        }
                    }
                    for cap in [sum - 1, sum] {
                        let result = dst.prefer_b_skip(
                            src.planes(),
                            [&past, &future],
                            [16, 16],
                            &[[val; 16]; 16],
                            Blend(&future, [mv; 4], mix),
                            cap,
                        );
                        assert_eq!(result, cap >= sum);
                        for (i, plane) in std::iter::once(&dst.y).chain(&dst.uv).enumerate() {
                            let side = if i == 0 { 16 } else { 8 };
                            let active = |x, y| {
                                result
                                    && (side..2 * side).contains(&x)
                                    && (side..2 * side).contains(&y)
                            };
                            for (k, &v) in plane.pixels.iter().enumerate() {
                                assert_eq!(
                                    v,
                                    if active(k % plane.stride, k / plane.stride) {
                                        val
                                    } else {
                                        11
                                    }
                                );
                            }
                            for (k, &v) in plane.counts.iter().enumerate() {
                                let stride = plane.stride / 4;
                                assert_eq!(
                                    v,
                                    if active(k % stride * 4, k / stride * 4) {
                                        0
                                    } else {
                                        9
                                    }
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

//! Partitioned forward, backward, bidirectional and direct prediction, one active reference per list.
use super::{
    BitWriter, Coding, Error, LumaTrial, Meta, Picture, Plan, Plane, Quant, Trial, cabac, decision,
    motion::{Mv, Prediction, Shape},
};
use crate::slices::Job;

#[derive(Clone, Copy)]
pub(super) struct Blend<'a>(&'a Picture, [Motion; 4]);
impl<'a> Blend<'a> {
    pub(super) fn chroma(self, i: usize) -> (&'a super::Component, [Motion; 4]) {
        (&self.0.uv[i], self.1)
    }
}

pub(super) type Motion = [Option<Mv>; 2];

#[derive(Clone, Copy, Default)]
struct Block {
    mv: [Motion; 4],
    delta: [Motion; 4],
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
struct MotionCost {
    metric: Metric,
    tuning: crate::tuning::BPrediction,
    predictor: [Mv; 2],
    direct: Option<Motion>,
    price: u32,
    distances: [usize; 2],
}

impl MotionCost {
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
    pub(crate) fn prepare(&mut self, past: &Picture, plane: Plane<'_>, job: &Job<'_>) {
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
            self.hints.push([
                past.y
                    .axis_shift(plane, x, width, super::motion::PAN as i32),
                Mv::default(),
            ]);
        }
        self.prepared = true;
    }

    pub(crate) fn spatial(&self) -> &[i8] {
        &self.spatial
    }
}

// Flat, single-B groups have equal distances to both anchors. H.264
// temporal direct scales the collocated vector by 128/256, rounding
// half steps toward positive infinity. Both lists have one active entry.
fn midpoint(seed: Mv) -> [Mv; 2] {
    let past = Mv((seed.0 + 1) >> 1, (seed.1 + 1) >> 1);
    [past, past.minus(seed)]
}

// A split can use either list even if the whole block chose the other.
// Keep the predictions from motion search to avoid interpolating again.
struct Pair {
    mv: [Mv; 2],
    pixels: [super::Luma16; 3],
    // Scoped to one macroblock and metric. Temporal direct initially
    // prices only the blend. The explicit search prices all directions.
    errors: [Option<[u32; 4]>; 3],
}

impl Pair {
    fn new(mv: [Mv; 2], [a, b]: [super::Luma16; 2]) -> Self {
        let mut avg = a;
        blend(&mut avg, &b);
        Self {
            mv,
            pixels: [a, b, avg],
            errors: [None; 3],
        }
    }
}

// Reuse pixels and distortion only within this search and its local
// retry. Projected vectors may leave the reference at band edges.
impl Pair {
    fn quadrants(&self, dir: usize, src: &super::Luma16, metric: Metric) -> [u32; 4] {
        self.errors[dir].unwrap_or_else(|| metric.quadrants(src, &self.pixels[dir]))
    }

    fn spatial_prediction(
        &self,
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        direct: Motion,
    ) -> Option<super::Luma16> {
        let mut prediction = None;
        for (l, r) in refs.into_iter().enumerate() {
            let Some(v) = direct[l] else { continue };
            let mut buf = [[0; 16]; 16];
            let pixels = if v == self.mv[l] {
                &self.pixels[l]
            } else {
                let rx = x as i32 * 4 + v.0;
                let ry = (y + r.y.origin) as i32 * 4 + v.1;
                if rx < 0 || ry < 0 || !r.valid_phase(ry) {
                    return None;
                }
                r.y.dsp
                    .luma_16x16(r.y.coded(), [rx as usize, ry as usize], &mut buf)?;
                &buf
            };
            if let Some(first) = &mut prediction {
                blend(first, pixels);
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

struct Midpoint {
    pair: Pair,
    cost: u32,
}

impl LumaTrial {
    fn midpoint_prediction(
        &self,
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        idx: usize,
        metric: Metric,
    ) -> Option<Midpoint> {
        let future = refs[1];
        // An older reference has no matching entry in this slice. Only
        // use a single pair when every 8×8 derives the same motion.
        // An intra collocated block infers two zero vectors.
        let field = future.motion[idx].unwrap_or_default();
        if future.meta[idx].older || future.meta[idx].fine != 0 || field != [field[0]; 4] {
            return None;
        }
        let mv = midpoint(field[0]);
        let mut pixels = [[[0; 16]; 16]; 2];
        for (l, r) in refs.into_iter().enumerate() {
            let ry = (y + r.y.origin) as i32 * 4 + mv[l].1;
            if !r.valid_phase(ry) {
                return None;
            }
            let pos = [(x as i32 * 4 + mv[l].0) as usize, ry as usize];
            r.y.dsp.luma_16x16(r.y.coded(), pos, &mut pixels[l])?;
        }
        let mut pair = Pair::new(mv, pixels);
        let blend = metric.quadrants(&self.src, &pair.pixels[2]);
        pair.errors[2] = Some(blend);
        Some(Midpoint {
            cost: blend.iter().sum(),
            pair,
        })
    }
}

fn blend(a: &mut super::Luma16, b: &super::Luma16) {
    for (v, &other) in a.as_flattened_mut().iter_mut().zip(b.as_flattened()) {
        *v = (u16::from(*v) + u16::from(other)).div_ceil(2) as u8;
    }
}

// Restrict temporal prediction to bands with enough unambiguous, local
// projections. One macroblock of combined travel is 64 quarter samples.
// Skips already have a cheap spatial predictor. Intra implies zero motion.
impl Picture {
    pub(crate) fn local_midpoints(&self, minimum: u8) -> bool {
        let mut needed = (self.motion.len() * usize::from(minimum)).div_ceil(100);
        for (i, (&field, meta)) in self.motion.iter().zip(&self.meta).enumerate() {
            if needed == 0 || needed > self.motion.len() - i {
                break;
            }
            let mv = field.unwrap_or_default();
            if !meta.skip
                && !meta.older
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
    fn probe_direct(
        &mut self,
        planes: [Plane<'_>; 3],
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        motion: Motion,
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
                        pred[j][i] =
                            (u16::from(pred[j][i]) + u16::from(tmp[j][i])).div_ceil(2) as u8;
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
        job: Job<'_>,
        scratch: &mut Scratch,
    ) -> Result<Trial, Error> {
        let crate::References::Bidirectional(distances) = job.references else {
            return Err(Error::Range);
        };
        let cols = self.y.stride / 16;
        let mut cabac = cabac::State::new(job.qp, true);
        // Only the previous row and the current left neighbour are needed.
        let Scratch {
            row,
            filter_row,
            hints,
            prepared,
            ..
        } = scratch;
        row.resize(cols, Block::default());
        row.fill(Block::default());
        let check_intra = job.b_prediction.intra8x8 && job.rdo.is_some() && job.role.is_none();
        let filter = job.b_prediction.deblock && job.role.is_none();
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
        let mut corner = [None; 2];
        if job.prepare {
            self.local_hints.fill(None);
            let ready = std::mem::take(prepared);
            hints.resize(self.hints.len(), [Mv::default(); 2]);
            for (i, (slot, pair)) in self.hints.iter_mut().zip(hints.iter_mut()).enumerate() {
                let x = i * super::motion::STRIP;
                let width = (self.y.width - x).min(super::motion::STRIP);
                let shift = |r: &Picture| {
                    r.y.axis_shift(planes[0], x, width, super::motion::PAN as i32)
                };
                if !ready {
                    pair[0] = shift(past);
                }
                pair[1] = shift(future);
                *slot = pair[0];
            }
        }
        let temporal = job.temporal_direct();
        let metric = if job.search.paired_rms {
            Metric::Rms(self.y.dsp)
        } else {
            Metric::Sad(self.y.dsp)
        };
        let probe = job.b_prediction.spatial_probe_percent.filter(|_| {
            !temporal
                && job.rdo.is_some()
                && job.branch == crate::Branch::Flat
                && job.role.is_none()
        });
        let mut prior = job.qp;
        let mut changed = false;
        let mut quant = None;
        let mut trial = LumaTrial::default();
        let mut all_skip = true;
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
            let mut direct = if temporal {
                None
            } else {
                spatial_motion(
                    predictor,
                    active,
                    colocated,
                    future.meta[idx].older,
                    job.branch != crate::Branch::Left && future.fine(idx).is_none(),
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
            let rates = MotionCost {
                metric,
                predictor,
                direct,
                tuning: job.b_prediction,
                // Near the QP ceiling a B picture can spend its entire
                // budget on explicit motion alone. Give inferred motion
                // its full advantage where little residual can survive.
                price: price.min(if temporal && qp >= 48 { 40 } else { 12 }),
                distances,
            };
            trial.load(&self.y, planes[0], x, y);
            let inferred = if temporal {
                trial.midpoint_prediction([past, future], [x, y], idx, metric)
            } else {
                None
            };
            let (mut selected, mut cost, pair) = if inferred
                .as_ref()
                .is_some_and(|probe| probe.cost <= rates.price * u32::from(rates.tuning.early_exit))
            {
                let probe = inferred.unwrap();
                trial.pred = probe.pair.pixels[2];
                direct = Some(probe.pair.mv.map(Some));
                (probe.pair.mv.map(Some), probe.cost, probe.pair)
            } else {
                let (mut selected, mut cost, mut pair) = trial.choose(
                    [past, future],
                    [x, y],
                    idx,
                    hints[x / super::motion::STRIP],
                    rates,
                    inferred.as_ref().map(|p| &p.pair),
                );
                // A strip cannot describe a turning object. When the score
                // exceeds the per-sample threshold, search list 0 and use the
                // anchor displacement to infer a corresponding list 1 candidate.
                if cost > u32::from(job.b_prediction.local_search) * 256 {
                    let mv = self
                        .search(past, planes[0], [x, y], job.tools.subpixel.into(), qp, None)
                        .mv[0];
                    let other = colocated.map_or(predictor[1], |v| mv.minus(v[0]));
                    let saved = trial.pred;
                    let (candidate, revised, local_pair) =
                        trial.choose([past, future], [x, y], idx, [mv, other], rates, Some(&pair));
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
                (selected, cost, pair)
            };
            // A jointly good average may lose both single-list searches.
            // Keep their pixels available for the later split trial.
            if let (Some(percent), Some(motion)) = (probe, direct)
                && motion != selected
                && cost > 0
                && let Some(pixels) = pair.spatial_prediction([past, future], [x, y], motion)
            {
                let error = metric.error(&trial.src, &pixels);
                if error * 100 <= cost * u32::from(percent) {
                    selected = motion;
                    cost = error;
                    trial.pred = pixels;
                }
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
            let whole = block;
            let mut whole_pixels = None;
            let mut shape = Shape::Whole;
            if let Some(extra) = rates.tuning.partition_cost
                && cost > rates.price * (u32::from(extra) + u32::from(rates.tuning.single))
            {
                let search = SplitSearch {
                    edges,
                    rates,
                    extra,
                };
                let saved = trial.pred;
                if let Some((split, winner)) = search.choose(&mut trial, &pair, cost) {
                    if job.rdo.is_some() {
                        whole_pixels = Some(saved);
                    }
                    block = winner;
                    shape = split;
                }
            }
            if quant != Some(qp) {
                self.luma = Quant::new(qp);
                self.chroma = Quant::new(Quant::chroma_qp(qp));
                quant = Some(qp);
            }
            // Keep at most one challenger. If there is no split, compare
            // spatial and inter activity in the same SATD units. The four
            // means only screen the trial. Intra uses reconstructed edges.
            let intra_rate = u32::from(crate::tuning::IntraProbe::default().bits) * price;
            let mut intra = check_intra
                && qp >= 12
                && whole_pixels.is_none()
                && cost > intra_rate
                && self.y.dsp.spatial_satd_16x16(&trial.src) + intra_rate
                    < self
                        .y
                        .dsp
                        .satd_16x16(&trial.src, &trial.pred)
                        .into_iter()
                        .sum();
            if intra {
                whole_pixels = Some(trial.pred);
                block = Block::default();
            }
            // Compare reconstructed YUV and the CABAC interval from the
            // same committed neighbours. Replay the challenger only on a win.
            let challenger = (shape, block, intra);
            let mut other_score = None;
            let mut other_pixels = None;
            let measure = whole_pixels.is_some();
            let start = if measure { cabac.position(w) } else { 0 };
            let saved = (measure || direct == Some(selected)).then(|| cabac.clone());
            loop {
                let probing = whole_pixels.is_some();
                let can_skip = !intra && shape == Shape::Whole && direct == Some(selected);
                let inferred = can_skip && job.rdo.is_some();
                self.meta[idx] = Meta {
                    b_intra: intra,
                    ..Default::default()
                };
                let mut score = 0;
                let mut skip = false;
                let coded = w.try_bounded(usize::MAX, |writer| {
                    cabac.writer(writer).b_skip(neighbours, false);
                    if !intra {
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
                            basis: if intra {
                                super::Basis::Large
                            } else {
                                super::Basis::Auto
                            },
                            refine: false,
                            qp,
                            p_slice: false,
                            neighbours,
                            b_prediction: (!intra).then_some(Blend(future, block.mv)),
                            sub: None,
                            price: Some(price),
                            inter: (!intra).then_some(Prediction {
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
                    if !matches!(result, Coding::Residual) {
                        return Err(Error::Range);
                    }
                    skip = can_skip && self.meta[idx].pattern == 0;
                    if skip {
                        return Ok(false);
                    }
                    if probing || other_score.is_some() {
                        score = self.rd_cost(planes, [x, y], qp, cabac.position(writer) - start);
                    }
                    Ok(!probing && other_score.is_none_or(|cost| score <= cost))
                })?;
                if !coded {
                    cabac.clone_from(saved.as_ref().expect("trial checkpoint"));
                }
                if let Some(pixels) = whole_pixels.take() {
                    other_score = Some(score);
                    if intra {
                        // The first trial populated prediction modes. Restore
                        // the DC values an inter winner contributes.
                        let pitch = self.y.stride / 4;
                        for r in 0..4 {
                            let i = (y / 4 + r) * pitch + x / 4;
                            self.y.modes[i..i + 4].fill(2);
                        }
                        intra = false;
                    } else {
                        other_pixels = Some(trial.pred);
                    }
                    trial.pred = pixels;
                    shape = Shape::Whole;
                    block = whole;
                    continue;
                }
                if skip && other_score.is_some() {
                    w.try_bounded(0, |writer| {
                        cabac.writer(writer).b_skip(neighbours, true);
                        score = self.rd_cost(planes, [x, y], qp, cabac.position(writer) - start);
                        Ok(false)
                    })?;
                    cabac.clone_from(saved.as_ref().expect("skip checkpoint"));
                }
                if other_score.take().is_some_and(|cost| cost < score) {
                    (shape, block, intra) = challenger;
                    if !intra {
                        trial.pred = other_pixels.take().expect("split pixels");
                    }
                    continue;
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
            self.motion[idx] = block.mv[0][0].map(|_| block.mv.map(|m| m[0].unwrap_or_default()));
            row[col] = block;
            changed = self.meta[idx].pattern != 0 && qp != prior;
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
        #[cfg(feature = "residual-stats")]
        {
            self.residual_q8 = cabac.residual_q8;
        }
        cabac.writer(w).terminate(true);
        Ok(Trial::Complete { all_skip })
    }
}

struct SplitSearch {
    edges: Edges,
    rates: MotionCost,
    extra: u8,
}

impl SplitSearch {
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
        idx: usize,
        hint: [Mv; 2],
        rates: MotionCost,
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
            predictor,
            direct,
            tuning,
        } = rates;
        let mut errors = [None; 2];
        let mut scores = [0; 2];
        let seed = refs[1].motion[idx].map(|m| m[0]).unwrap_or_default();
        for l in 0..2 {
            let r = refs[l];
            let div = (distances[0] + distances[1]) as i32;
            let factor = if l == 0 {
                distances[0] as i32
            } else {
                -(distances[1] as i32)
            };
            let candidates = [
                predictor[l],
                hint[l],
                Mv::default(),
                Mv(seed.0 * factor / div, seed.1 * factor / div),
            ];
            for (i, &v) in candidates.iter().enumerate() {
                if candidates[..i].contains(&v) {
                    continue;
                }
                let rx = x as i32 * 4 + v.0;
                let ry = (y + r.y.origin) as i32 * 4 + v.1;
                if !(0..=(r.y.stride as i32 - 16) * 4).contains(&rx)
                    || !(0..=(r.y.rows as i32 - 16) * 4).contains(&ry)
                    || !r.valid_phase(ry)
                {
                    continue;
                }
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
                    (&pair.pixels[l], pair.quadrants(l, &self.src, metric))
                } else {
                    r.y.dsp
                        .luma_16x16(r.y.coded(), [rx as usize, ry as usize], &mut buf)
                        .expect("bounded reference");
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
        let mut pair = Pair::new(vectors, pred);
        let blend = match cached {
            Some(prev) if prev.mv == vectors => prev.quadrants(2, &self.src, metric),
            _ => metric.quadrants(&self.src, &pair.pixels[2]),
        };
        pair.errors = [errors[0], errors[1], Some(blend)];
        let single = [[Some(vectors[0]), None], [None, Some(vectors[1])]];
        let uni_cost = [0, 1].map(|i| scores[i] + rates.direction(single[i]));
        let uni = usize::from(uni_cost[1] < uni_cost[0]);
        let both = vectors.map(Some);
        let bi = blend.iter().sum::<u32>() + rate[0] + rate[1] + rates.direction(both);
        if bi <= uni_cost[uni] {
            self.pred = pair.pixels[2];
            (both, bi, pair)
        } else {
            self.pred = pair.pixels[uni];
            (single[uni], uni_cost[uni], pair)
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
    fn direct_skip_checks_both_chroma_planes_and_reference_bounds() {
        let size = Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let make = |value| {
            let mut p = Picture::new(size, DspFns::scalar());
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
        assert!(dst.probe_direct(src.planes(), refs, [0, 0], both, 0));
        for plane in dst.planes() {
            assert!(plane.data.iter().all(|&v| v == 81));
        }
        for i in 0..2 {
            src.uv[i].pixels[0] = 83;
            assert!(!dst.probe_direct(src.planes(), refs, [0, 0], both, 15));
            assert!(dst.probe_direct(src.planes(), refs, [0, 0], both, 16));
            src.uv[i].pixels[0] = 81;
            let mut single = [None; 2];
            single[i] = Some(Mv::default());
            assert!(dst.probe_direct(refs[i].planes(), refs, [0, 0], single, 0));
            for mv in [Mv(-1, 0), Mv(0, 4)] {
                single[i] = Some(mv);
                assert!(!dst.probe_direct(refs[i].planes(), refs, [0, 0], single, 0));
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
    fn temporal_coverage_counts_only_supported_whole_projections() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let mut anchor = Picture::new(size, DspFns::scalar());
        anchor.motion.fill(Some([Mv(4, 0); 4]));
        assert!(anchor.local_midpoints(100));
        anchor.meta[0].older = true;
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
        let mut past = Picture::new(size, DspFns::scalar());
        let mut future = Picture::new(size, DspFns::scalar());
        past.y.pixels.fill(10);
        future.y.pixels.fill(111);
        let pair = Pair::new([Mv(0, 0); 2], [[[10; 16]; 16], [[111; 16]; 16]]);
        let predict = |a, b| pair.spatial_prediction([&past, &future], [0, 0], [a, b]);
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
    fn midpoint_uses_only_uniform_motion_between_available_anchors() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let mut past = Picture::new(size, DspFns::scalar());
        let mut future = Picture::new(size, DspFns::scalar());
        past.y.pixels.fill(10);
        future.y.pixels.fill(111);
        let trial = LumaTrial {
            src: [[61; 16]; 16],
            ..Default::default()
        };
        let probe = |r: &Picture| {
            trial.midpoint_prediction([&past, r], [16, 16], 4, Metric::Sad(DspFns::detect()))
        };
        // Intra blocks imply zero displacement even with unequal anchors.
        let intra = probe(&future).unwrap();
        assert_eq!(intra.pair.mv, [Mv::default(); 2]);
        assert_eq!(intra.cost, 0);
        future.motion[4] = Some([Mv(5, -3); 4]);
        let inter = probe(&future).unwrap();
        assert_eq!(inter.pair.mv, [Mv(3, -1), Mv(-2, 2)]);
        assert_eq!(inter.pair.pixels[2], trial.src);
        future.meta[4].older = true;
        assert!(probe(&future).is_none());
        future.meta[4].older = false;
        future.meta[4].fine = 1;
        assert!(probe(&future).is_none());
        future.meta[4].fine = 0;
        future.motion[4].as_mut().unwrap()[2] = Mv(6, -3);
        assert!(probe(&future).is_none());
        // At the left edge the reverse projection is outside the picture.
        future.motion[0] = Some([Mv(8, 0); 4]);
        assert!(
            trial
                .midpoint_prediction([&past, &future], [0, 0], 0, Metric::Sad(DspFns::detect()))
                .is_none()
        );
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
        let pair = Pair::new([Mv::default(); 2], [[[20; 16]; 16], [[140; 16]; 16]]);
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
                metric: Metric::Sad(DspFns::detect()),
                predictor: [zero; 2],
                direct: None,
                distances: [1, 1],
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
    fn rate_bound_keeps_first_tie_and_prices_direct_before_pruning() {
        let size = Video {
            width: 32.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let mut anchor = Picture::new(size, DspFns::scalar());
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
            metric: Metric::Sad(DspFns::detect()),
            predictor: [zero; 2],
            direct: None,
            tuning: Default::default(),
            price: 1,
            distances: [1, 1],
        };
        rates.tuning.early_exit = 0;
        rates.tuning.non_direct = 1;
        let (_, _, tied) = trial.choose(refs, [0, 0], 0, [right; 2], rates, None);
        assert_eq!(tied.mv, [zero; 2]);
        rates.direct = Some([Some(right), None]);
        let (_, _, direct) = trial.choose(refs, [0, 0], 0, [right; 2], rates, Some(&tied));
        assert_eq!(direct.mv, [right, zero]);

        for metric in [Metric::Sad(DspFns::detect()), Metric::Rms(DspFns::detect())] {
            rates.metric = metric;
            let (selected, cost, pair) = trial.choose(refs, [0, 0], 0, [right; 2], rates, None);
            let saved = trial.pred;
            for (dir, pixels) in pair.pixels.iter().enumerate() {
                assert_eq!(pair.errors[dir], Some(metric.quadrants(&trial.src, pixels)));
            }
            let (again, price, reused) =
                trial.choose(refs, [0, 0], 0, [right; 2], rates, Some(&pair));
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
        let mut past = Picture::new(size, DspFns::scalar());
        let mut future = Picture::new(size, DspFns::scalar());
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
                metric: Metric::Sad(DspFns::detect()),
                predictor,
                direct,
                tuning: Default::default(),
                price: 8,
                distances: [1, 1],
            };
            let (selected, _, _) = trial.choose([&past, future], [0, 0], 0, predictor, rates, None);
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
}

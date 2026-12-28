//! Scalar mode decision. Costs are estimates in SATD units.
use super::{
    Component, LUMA, Picture,
    motion::{Mv, Prediction, Shape},
};
use wmedia_core::Plane;
use wmedia_dsp::h264::{Block, Luma16, satd};

#[inline]
pub(super) fn vector_width(dx: u32, dy: u32) -> u32 {
    // floor(log2(2|v|+1)) is the bit width of |v|, including zero.
    64 - dx.leading_zeros() - dy.leading_zeros()
}

pub(super) fn bits(mv: Mv) -> u32 {
    2 + 2 * vector_width(mv.0.unsigned_abs(), mv.1.unsigned_abs())
}

pub(super) fn lambda(qp: u8) -> u32 {
    // Approximately double the bit price every six QP steps.
    (([16, 18, 20, 23, 25, 29][usize::from(qp % 6)] << (qp / 6)) + 32) >> 6
}

// Adapted from MdInterAnalysisVaaInfo_c and WelsMdInterFinePartitionVaa
// in OpenH264 v2.7.0. Copyright (c) 2009-2013, Cisco Systems.
// See LICENSE-OpenH264 for the BSD-2-Clause terms. Use the existing SATD
// of the winning motion prediction instead of a separate co-located SAD
// pass. Keep the original per-pixel truncation and sum of squared deviations.
#[inline]
fn uniform_residual(costs: [u32; 4], total: u32) -> bool {
    let mean = total >> 8;
    costs
        .into_iter()
        .map(|cost| (cost >> 6).abs_diff(mean).pow(2))
        .sum::<u32>()
        < 20
}

// The best 16×16 prediction may lose the motion search to a split
// whose extra syntax or residual costs more after quantization.
#[derive(Clone, Copy)]
pub(super) struct Unsplit {
    pub slot: usize,
    pub mv: Mv,
    delta: Mv,
    cost: u32,
}

impl Unsplit {
    pub(super) fn prediction(self, mut prediction: Prediction<'_>) -> Prediction<'_> {
        prediction.shape = Shape::Whole;
        prediction.mv = [self.mv; 4];
        prediction.mvd = [self.delta; 4];
        prediction
    }

    pub(super) fn challenger(
        self,
        prediction: Prediction<'_>,
        cost: u32,
    ) -> Option<Prediction<'_>> {
        // A wide gap in prediction error rarely reverses in the
        // transform. Identical motion already has a whole-block price.
        if prediction.shape == Shape::Whole
            || prediction.mv == [self.mv; 4]
            || self.cost * 4 > cost * 5
        {
            return None;
        }
        Some(self.prediction(prediction))
    }
}

pub(super) struct Decision<'a> {
    pub fast_intra: Option<super::Basis>,
    pub detailed: bool,
    pub inter_cost: u32,
    pub primary: Option<Prediction<'a>>,
    // The other prediction family when the SATD scores are close.
    pub contested: Option<Prediction<'a>>,
}

// Whole-block winner, projected alternative, zero, predictor,
// four adjacent quarter samples or five gradient proposals,
// five shared hints and up to two vectors per quadrant. P_Skip is
// either zero or the whole-block predictor. Recording adds at most
// six spatial and six temporal projections, plus four fitted offsets.
pub(super) const MAX_CANDIDATES: usize = 4 + 5 + 5 + 2 * 4 + 12 + 4;

// Fit source - prediction = grad(prediction) · displacement to the
// inner 6×6 samples. Central differences stay inside the 8×8 quadrant.
// Return two numerators and their common positive denominator.
fn gradient_fit<'a>(
    src: &Luma16,
    quadrant: usize,
    row: impl Fn(usize) -> &'a [u8],
) -> (i64, i64, i64) {
    let (bx, by) = (quadrant % 2 * 8, quadrant / 2 * 8);
    // Sum each column independently so the compiler can vectorize the fit.
    let (mut xx, mut xy, mut yy, mut xt, mut yt) = ([0; 6], [0; 6], [0; 6], [0; 6], [0; 6]);
    for j in 1..7 {
        let (upper, middle, lower) = (row(j - 1), row(j), row(j + 1));
        for k in 1..7 {
            let dx = i32::from(middle[k + 1]) - i32::from(middle[k - 1]);
            let dy = i32::from(lower[k]) - i32::from(upper[k]);
            let err = i32::from(src[by + j][bx + k]) - i32::from(middle[k]);
            xx[k - 1] += dx * dx;
            xy[k - 1] += dx * dy;
            yy[k - 1] += dy * dy;
            xt[k - 1] += dx * err;
            yt[k - 1] += dy * err;
        }
    }
    let [xx, xy, yy, xt, yt] = [xx, xy, yy, xt, yt].map(|x| x.into_iter().sum::<i32>());
    // Regularize flat and one-dimensional patches. Each sum is at most
    // 36 * 255² in magnitude. Widen before forming the determinant.
    let [xx, xy, yy, xt, yt] = [xx, xy, yy, xt, yt].map(i64::from);
    let prior = 64 + (xx + yy) / 64;
    let (xx, yy) = (xx + prior, yy + prior);
    (yy * xt - xy * yt, xx * yt - xy * xt, xx * yy - xy * xy)
}

// Fit a correction on already interpolated pixels. A two-sample gradient
// baseline gives eight quarter-sample units. Slightly overstep to offset
// attenuation of sharp features by interpolation. The normal motion
// comparison still prices and validates every proposed vector.
fn refine_interpolated(src: &Luma16, pred: &Luma16, quadrant: usize, seed: Mv) -> Mv {
    let (bx, by) = (quadrant % 2 * 8, quadrant / 2 * 8);
    let (dx, dy, det) = gradient_fit(src, quadrant, |j| &pred[by + j][bx..bx + 8]);
    let correct = |n: i64| {
        // Round to nearest, including half steps away from zero.
        // The cap of four allows four exact half-step comparisons.
        // Twice the numerator is bounded by 20 * 2 * (37 * 255²)².
        let twice = n.abs() * 20;
        let step = i32::from(twice >= det)
            + i32::from(twice >= 3 * det)
            + i32::from(twice >= 5 * det)
            + i32::from(twice >= 7 * det);
        if n < 0 { -step } else { step }
    };
    Mv(seed.0 + correct(dx), seed.1 + correct(dy))
}

// Keep the interpolation slot separate from insertion order. A batched
// cross may reserve slots before the first neighbour is nominated.
struct Matches<'a> {
    candidates: [(Mv, [u32; 4]); MAX_CANDIDATES],
    slots: [usize; MAX_CANDIDATES],
    count: usize,
    pixels: &'a mut [Luma16; MAX_CANDIDATES],
}

impl Matches<'_> {
    // Read the same set for all four quadrants. Inserting a correction
    // immediately could change the starting point of a later quadrant.
    fn refinements(&self, src: &Luma16, threshold: u32) -> [Mv; 4] {
        std::array::from_fn(|i| {
            if self.candidates[0].1[i] <= threshold {
                return Mv::default();
            }
            let (k, &(seed, errors)) = self.candidates[..self.count]
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, d))| d[i])
                .unwrap();
            if errors[i] <= threshold / 2 {
                return Mv::default();
            }
            refine_interpolated(src, &self.pixels[self.slots[k]], i, seed)
        })
    }
}

impl Picture {
    pub(super) fn inter4_cost(&self, price: u32) -> u32 {
        (price * u32::from(self.search_policy.inter4_price) + 8) / 16
    }

    // H.264 §8.4.1.3. A missing top-right partition falls back to top-left.
    // A present intra neighbour has no vector but still counts as available.
    fn partition_predictor(
        &self,
        idx: usize,
        shape: Shape,
        part: usize,
        done: [Mv; 4],
        slot: u8,
    ) -> Mv {
        let cols = self.y.stride / 16;
        let (x, y) = (
            (idx % cols * 4 + part % 2 * 2) as isize,
            (idx / cols * 4 + part / 2 * 2) as isize,
        );
        let width = if matches!(shape, Shape::Whole | Shape::Horizontal) {
            4
        } else {
            2
        };
        let at = |x: isize, y: isize| -> Option<Option<(Mv, u8)>> {
            if x < 0 || y < 0 || x >= 4 * cols as isize {
                return None;
            }
            let (x, y) = (x as usize, y as usize);
            let n = y / 4 * cols + x / 4;
            let k = y % 4 / 2 * 2 + x % 4 / 2;
            if n < idx {
                Some(
                    self.motion[n].map(|v| (self.cell(n, x % 4, y % 4, v), self.meta[n].reference)),
                )
            } else if n == idx && k < part {
                Some(Some((done[k], slot)))
            } else {
                None
            }
        };
        let a = at(x - 1, y).flatten();
        let b = at(x, y - 1).flatten();
        let c = at(x + width, y - 1).unwrap_or_else(|| at(x - 1, y - 1).flatten());
        let preferred = match (shape, part) {
            (Shape::Horizontal, 0) => b,
            (Shape::Horizontal, 2) | (Shape::Vertical, 0) => a,
            (Shape::Vertical, 1) => c,
            _ => None,
        };
        preferred
            .filter(|v| v.1 == slot)
            .map(|v| v.0)
            .unwrap_or_else(|| Mv::matching([a, b, c], slot, y == 0))
    }

    // Compare vectors from both P references with the same distortion measure.
    #[inline]
    fn motion_distortion(&self, src: &Luma16, dst: &Luma16) -> [u32; 4] {
        if self.search_policy.dc_penalty {
            self.y.dsp.satd_dc_16x16(src, dst)
        } else {
            self.y.dsp.satd_16x16(src, dst)
        }
    }

    pub(super) fn decide<'a>(
        &self,
        plane: Plane<'_>,
        idx: usize,
        mut p: Prediction<'a>,
        qp: u8,
        trial: &mut super::LumaTrial,
    ) -> Decision<'a> {
        let clear = |p| Decision {
            fast_intra: None,
            detailed: false,
            inter_cost: 0,
            primary: Some(p),
            contested: None,
        };
        if p.exact_luma || p.simple {
            return clear(p);
        }
        let cols = self.y.stride / 16;
        let (x, y) = (idx % cols * 16, idx / cols * 16);
        let price = lambda(qp).max(1);
        trial.selected = Some([0; 4]);
        trial.load(&self.y, plane, x, y);
        let src = &trial.src;
        let reference = &p.reference.y;
        let coded = reference.coded();
        let paired = self.search_policy.paired_rms && qp >= 20;
        let pos = |v: Mv| {
            [
                (x as i32 * 4 + v.0) as usize,
                ((y + reference.origin) as i32 * 4 + v.1) as usize,
            ]
        };
        let alternative = if self.search_policy.strategy.projected() {
            let at = pos(p.mv[0]);
            self.project_anchor(&mut p, src, at, price)
        } else {
            None
        };
        let cross = self.search_policy.satd_refinement == Some(0)
            && reference.dsp.luma_cross(
                coded,
                pos(p.mv[0]),
                trial.candidates.first_chunk_mut().unwrap(),
            );
        let score = |v: Mv, dst: &mut Luma16, ready: bool| {
            if !ready && trial.skip_mv == Some(v) {
                *dst = trial.skip_pred;
            } else if !ready && trial.mv == Some(v) {
                *dst = trial.pred;
            } else if !ready {
                reference
                    .dsp
                    .luma_16x16(coded, pos(v), dst)
                    .expect("bounded motion candidate");
            }
            // The cache holds unweighted interpolation results. Score a
            // copy so every mode trial can start from those same samples.
            let mut adjusted;
            let dst = if self.weights[0] == super::PredictionWeight::IDENTITY {
                &*dst
            } else {
                adjusted = *dst;
                self.apply_weight(&mut adjusted);
                &adjusted
            };
            if self.search_policy.strategy.rechecks_whole() {
                // Measure how concentrated the residual is in the
                // transform domain. Charge extra for anchor distortion
                // relative to motion bits to account for future reuse.
                return reference
                    .dsp
                    .satd_16x16(src, dst)
                    .map(|v| (19 * v + 8) >> 4);
            }
            if paired {
                // At coarse QPs a prediction error can survive in both
                // pictures. Price it more heavily relative to motion bits.
                let scale = if qp >= 32 { 30 } else { 26 };
                reference
                    .dsp
                    .scaled_rms_16x16(src, dst)
                    .map(|e| (e * scale + 8) >> 4)
            } else {
                self.motion_distortion(src, dst)
            }
        };
        let costs = score(p.mv[0], &mut trial.candidates[0], cross);
        let distortion = costs.iter().sum::<u32>();
        if distortion == 0 && p.mv[0] == p.skip {
            return clear(p);
        }
        let mut matches = Matches {
            candidates: [(Mv::default(), [0; 4]); MAX_CANDIDATES],
            slots: [0; MAX_CANDIDATES],
            count: 1,
            pixels: &mut trial.candidates,
        };
        matches.candidates[0] = (p.mv[0], costs);
        // Preserve candidate order for ties. Slots 1..=4 in the batched
        // predictor belong to the four neighbours, even when a skip or
        // zero vector nominates one of them before the refinement loop.
        let mut next = if cross { 5 } else { 1 };
        let gradients = self.search_policy.strategy.rechecks_whole()
            && self.search_policy.satd_refinement.is_none();
        let sparse = gradients
            && self.search_policy.strategy.projected()
            && self.search_policy.partition_flow.is_none()
            && self.search_policy.partition_probe.is_none();
        let proposals = (gradients && distortion > price * 40).then(|| {
            super::gradients::proposals(
                reference.dsp,
                src,
                &matches.pixels[0],
                p.mv[0],
                price,
                sparse,
            )
        });
        let mut offer = |v: Mv, set: &mut Matches<'_>| {
            let position = [x as i32 * 4 + v.0, (y + reference.origin) as i32 * 4 + v.1];
            let extended = !p.reference.contains_luma(position);
            if (!extended || p.reference.can_extend(position))
                && !set.candidates[..set.count].iter().any(|(m, _)| *m == v)
            {
                let slot = if cross {
                    match v.minus(p.mv[0]) {
                        Mv(-1, 0) => 1,
                        Mv(1, 0) => 2,
                        Mv(0, -1) => 3,
                        Mv(0, 1) => 4,
                        _ => next,
                    }
                } else {
                    next
                };
                if extended && slot == next {
                    reference.extended_luma(position, &mut set.pixels[slot]);
                }
                set.candidates[set.count] =
                    (v, score(v, &mut set.pixels[slot], slot != next || extended));
                set.slots[set.count] = slot;
                next += usize::from(slot == next);
                set.count += 1;
            }
        };
        let mut add = |v| offer(v, &mut matches);
        add(Mv::default());
        add(p.skip);
        if let Some(v) = alternative {
            add(v);
        }
        // search() already encoded the whole-block predictor in the MVD.
        // Save it before subsequent shapes replace the winner.
        let whole_predictor = p.mv[0].minus(p.mvd[0]);
        // P_Skip can be forced to zero despite a nonzero median. The
        // two policies nominate the same original fractional predictor.
        if self.search_policy.spatial_predictor
            || (p.skip == Mv::default()
                && self
                    .search_policy
                    .zero_mvd_min_qp
                    .is_some_and(|min| qp >= min))
        {
            add(whole_predictor);
        }
        if let Some(proposals) = proposals {
            for v in proposals {
                add(v);
            }
        }
        // Sparse SAD can rank adjacent phases differently from SATD.
        // Share the full-resolution predictions with the split shapes.
        if self
            .search_policy
            .satd_refinement
            .is_some_and(|threshold| distortion > price * u32::from(threshold))
        {
            let Mv(a, b) = p.mv[0];
            for v in [Mv(a - 1, b), Mv(a + 1, b), Mv(a, b - 1), Mv(a, b + 1)] {
                add(v);
            }
        }
        if self.recording_rdo && distortion > price * 48 {
            // Neighbours can point at older anchors. Scale their vectors
            // to the recent reference before testing them at full resolution.
            let target = i32::from(self.anchor_spans[0]);
            let mut project = |picture: &Picture, i: usize, quadrants: &[usize]| {
                if let Some(field) = picture.motion[i] {
                    let slot = usize::from(picture.meta[i].reference);
                    let span = picture.anchor_spans[slot];
                    let mut previous = Mv::default();
                    for &q in quadrants {
                        if field[q] != previous {
                            previous = field[q];
                            add(previous.projected(span, target));
                        }
                    }
                }
            };
            let right = idx % cols + 1 < cols;
            if y > 0 {
                project(self, idx - cols, &[2, 3]);
            }
            if x > 0 {
                project(self, idx - 1, &[1, 3]);
            }
            if y > 0 && right {
                project(self, idx - cols + 1, &[2]);
            }
            project(p.reference, idx, &[0, 1, 2, 3]);
            if idx + cols < self.motion.len() {
                project(p.reference, idx + cols, &[0]);
            }
            if right {
                project(p.reference, idx + 1, &[0]);
            }
            if x > 0 && y > 0 {
                project(self, idx - cols - 1, &[3]);
            }
        }
        // Expensive blocks can nominate independent integer offsets for each
        // quadrant. Reuse the same SATD matrix for all four partition shapes.
        let screen_price = price.max(u32::from(self.search_policy.screening_floor));
        let detailed = distortion
            > screen_price
                * if self.priced_search() {
                    u32::from(self.search_policy.partition_threshold)
                } else {
                    48
                }
            && !(self.search_policy.uniform_partitions
                && self.independent
                && !self.high
                && uniform_residual(costs, distortion));
        // Integer search rounded the neighbours. On paired anchors the
        // original phases can improve even a low-error whole block.
        if paired || (detailed && (self.high || self.search_policy.partition_neighbors)) {
            if x > 0
                && let Some(m) = self.motion[idx - 1]
            {
                add(m[1]);
            }
            if y > 0
                && let Some(m) = self.motion[idx - cols]
            {
                add(m[2]);
            }
            if paired
                && y > 0
                && idx % cols + 1 < cols
                && let Some(m) = self.motion[idx - cols + 1]
            {
                add(m[2]);
            }
            if let Some(m) = p.reference.motion[idx] {
                add(m[0]);
            }
        }
        if detailed {
            if self.high {
                add(self.hints[x / super::motion::STRIP]);
            }
            let least = *costs.iter().min().unwrap();
            let probe = costs.map(|error| {
                !sparse
                    && self
                        .search_policy
                        .partition_probe
                        .is_none_or(|p| p.search(error, least, price))
            });
            let seed = p.mv[0];
            let (sx, sy) = ((seed.0 + 2) >> 2, (seed.1 + 2) >> 2);
            // The unrestricted path needs all three diamond moves to fit
            // the same ±16-pixel range as local_vector, including the seed.
            if self.search_policy.partition_flow.is_none()
                && probe == [true; 4]
                && sx.abs() + 7 <= 16
                && sy.abs() + 7 <= 16
                && let Some(offsets) = reference.dsp.quadrant_search(
                    src,
                    coded,
                    [
                        (x as i32 + sx) as usize,
                        ((y + reference.origin) as i32 + sy) as usize,
                    ],
                )
            {
                for [dx, dy] in offsets {
                    add(Mv((sx + dx) * 4, (sy + dy) * 4));
                }
            } else {
                for (i, search) in probe.into_iter().enumerate() {
                    if search {
                        let local = reference.local_vector(src, [x, y], i, p.mv[0]);
                        add(local);
                        if let Some(flow) = self.search_policy.partition_flow
                            && costs[i] >= price * u32::from(flow.threshold)
                        {
                            add(reference.refine_partition(src, [x, y], i, local, flow));
                        }
                    }
                }
            }
        }
        if self.recording_rdo && detailed {
            for v in matches.refinements(src, price * 48) {
                offer(v, &mut matches);
            }
        }
        let Matches {
            candidates,
            slots,
            count,
            ..
        } = matches;
        // Scale vector signalling alone. Keep partition/intra screening
        // and the SATD distortion scale independent of the multiplier.
        let motion_rate = u32::from(self.search_policy.p_vector_rate);
        // Each split partition pays at least two bits for its vector.
        // Independent quadrant minima ignore the predictor, so their sum
        // is a lower bound even when later vectors change the predictor.
        let minimum = if detailed && count > 1 {
            let mut minimum = costs;
            for (_, d) in &candidates[1..count] {
                for i in 0..4 {
                    minimum[i] = minimum[i].min(d[i]);
                }
            }
            minimum
        } else {
            [0; 4]
        };
        let floor = minimum.into_iter().sum::<u32>();
        let min_vector = (bits(Mv::default()) * price * motion_rate + 8) >> 4;
        let mut best = u32::MAX;
        // Both overhead and partition count are nondecreasing. A tie
        // keeps the earlier shape, so this bound covers all later shapes.
        for (shape, overhead) in [
            (Shape::Whole, 1),
            (Shape::Horizontal, 3),
            (Shape::Vertical, 3),
            (Shape::Quads, 9),
        ] {
            let mut cost = price * overhead;
            if shape != Shape::Whole {
                cost += floor + shape.starts().len() as u32 * min_vector;
                if !detailed || count == 1 || cost >= best {
                    break;
                }
            }
            let mut motion = [Mv::default(); 4];
            let mut delta = motion;
            let mut selected = [0; 4];
            for &part in shape.starts() {
                let error = |d: [u32; 4]| match shape {
                    Shape::Whole => d.into_iter().sum(),
                    Shape::Horizontal => d[part] + d[part + 1],
                    Shape::Vertical => d[part] + d[part + 2],
                    Shape::Quads => d[part],
                };
                let pred = if shape == Shape::Whole {
                    // Search already formed the whole-block predictor.
                    let predictor = p.mv[0].minus(p.mvd[0]);
                    debug_assert_eq!(
                        predictor,
                        self.partition_predictor(idx, shape, part, motion, 0)
                    );
                    predictor
                } else {
                    // Replace only this partition's lower bound with its
                    // actual cost. Keep the bound for the remaining parts.
                    cost -= error(minimum) + min_vector;
                    self.partition_predictor(idx, shape, part, motion, 0)
                };
                let covers = |i: usize| match shape {
                    Shape::Whole => true,
                    Shape::Horizontal => i / 2 == part / 2,
                    Shape::Vertical => i % 2 == part % 2,
                    Shape::Quads => i == part,
                };
                // A candidate tying this budget cannot improve the shape.
                let mut value = best - cost;
                let mut winner = 0;
                for (index, &(candidate, d)) in candidates[..count].iter().enumerate() {
                    let distortion = error(d);
                    if distortion >= value {
                        continue;
                    }
                    let rate = if shape == Shape::Whole && candidate == p.skip {
                        0
                    } else {
                        bits(candidate.minus(pred))
                    };
                    let total = distortion + ((rate * price * motion_rate + 8) >> 4);
                    if total < value {
                        value = total;
                        winner = index;
                    }
                }
                cost += value;
                if cost >= best {
                    break;
                }
                for i in 0..4 {
                    if covers(i) {
                        let v = candidates[winner].0;
                        selected[i] = slots[winner];
                        motion[i] = v;
                        delta[i] = v.minus(pred);
                    }
                }
            }
            if cost < best {
                best = cost;
                if shape == Shape::Whole
                    && (self.recording_rdo || self.search_policy.strategy.rechecks_whole())
                {
                    trial.unsplit = Some(Unsplit {
                        slot: selected[0],
                        mv: motion[0],
                        delta: delta[0],
                        cost,
                    });
                }
                trial.selected = Some(selected);
                p.shape = shape;
                p.mv = motion;
                p.mvd = delta;
            }
        }
        // When the apparent gain is close to the split's estimated motion
        // cost, let the actual CABAC interval and reconstructed YUV decide.
        // No second motion search or interpolation is needed.
        if !self.search_policy.strategy.rechecks_whole() {
            trial.unsplit = trial.unsplit.filter(|whole| {
                if p.shape == Shape::Whole {
                    return false;
                }
                let motion_bits: u32 = p.shape.starts().iter().map(|&i| bits(p.mvd[i]) + 2).sum();
                whole.cost < best + price * motion_bits * 3
            });
        }
        if self.search_policy.subpartition_cost.is_some() && p.shape != Shape::Whole {
            // Zero is always valid and is the first addition after the seed.
            // A batched neighbour may occupy a different pixel slot.
            let zero = usize::from(candidates[0].0 != Mv::default());
            debug_assert_eq!(candidates[zero].0, Mv::default());
            trial.zero_slot = slots[zero];
        }
        // A smooth newly exposed region can be cheap to code even below
        // the threshold for the directional 4x4 search. Use the same SATD
        // units as inter and keep the existing low-QP Intra16 guard.
        if qp >= 12
            && let Some(probe) = self.search_policy.intra_probe
            && !probe.rdo
            && let Some(winner) = self.probe_intra(trial, probe, price, best)
        {
            return winner;
        }
        // Evaluate intra against the original inner edges before committing
        // pixels. Actual Intra4x4 prediction uses reconstructed neighbours.
        if best <= screen_price * u32::from(self.search_policy.intra_threshold) {
            // A good inter prediction can still lose to the previous anchor.
            // Keep its bound without starting the directional intra search.
            return Decision {
                inter_cost: best,
                ..clear(p)
            };
        }
        let intra = self.y.intra_cost(src, [x, y], price, best);
        Decision {
            fast_intra: None,
            detailed: best > price * u32::from(self.search_policy.transform_threshold),
            inter_cost: best,
            primary: (intra * 5 >= best * 4).then_some(p),
            // The directional estimate sees original neighbours. In Recording
            // retain the motion result until intra has paid for its residual.
            contested: ((self.recording_rdo || intra * 2 > best) && intra < best).then_some(p),
        }
    }

    pub(super) fn spatial_competes(
        &self,
        trial: &super::LumaTrial,
        bits: u8,
        price: u32,
        inter: u32,
    ) -> bool {
        // Local means estimate spatial activity. Prediction itself uses
        // reconstructed neighbours. A zero inter cost also rules out any
        // simple or exact match for which the trial was never loaded.
        let rate = price * u32::from(bits);
        rate < inter && rate + self.y.dsp.spatial_satd_16x16(&trial.src) < inter
    }

    fn probe_intra<'a>(
        &self,
        trial: &super::LumaTrial,
        probe: crate::tuning::IntraProbe,
        price: u32,
        inter: u32,
    ) -> Option<Decision<'a>> {
        self.spatial_competes(trial, probe.bits, price, inter)
            .then(|| Decision {
                // CAVLC keeps its normal QP-dependent choice of basis.
                fast_intra: self.high.then(|| {
                    if trial.edge_strength() < probe.edge_threshold {
                        super::Basis::Intra16
                    } else {
                        super::Basis::Large
                    }
                }),
                detailed: false,
                inter_cost: inter,
                primary: None,
                contested: None,
            })
    }
}

impl Component {
    fn local_vector(&self, src: &Luma16, [x, y]: [usize; 2], i: usize, seed: Mv) -> Mv {
        // The loaded trial already replicates cropped edges. Gather the
        // 4x4 samples once and reuse them for every integer candidate.
        let (dx, dy) = (i % 2 * 8, i / 2 * 8);
        let samples: [[u8; 4]; 4] =
            std::array::from_fn(|j| std::array::from_fn(|k| src[dy + 2 * j][dx + 2 * k]));
        let mut best = Mv((seed.0 + 2) & !3, (seed.1 + 2) & !3);
        let rx = (x as i32 + best.0 / 4) as usize;
        let ry = ((y + self.origin) as i32 + best.1 / 4) as usize;
        // All three scales must stay inside both the vector range and
        // the complete 16×16 reference footprint used by mode decision.
        const REACH: usize = 4 + 2 + 1;
        const MAX_SEED: i32 = 64 - 4 * REACH as i32;
        let inside = |pos, size: usize| (REACH..=size.saturating_sub(16 + REACH)).contains(&pos);
        if best.0.abs() <= MAX_SEED
            && best.1.abs() <= MAX_SEED
            && inside(rx, self.stride)
            && inside(ry, self.rows)
            && let Some([dx, dy]) =
                self.dsp
                    .sparse_search(samples, self.coded(), [rx + dx, ry + dy])
        {
            return Mv(best.0 + 4 * dx, best.1 + 4 * dy);
        }
        let mut score = u32::MAX;
        for step in [16, 8, 4] {
            let Mv(a, b) = best;
            for v in [
                best,
                Mv(a - step, b),
                Mv(a + step, b),
                Mv(a, b - step),
                Mv(a, b + step),
            ] {
                // The centre already has a full score on later passes.
                if v == Mv(a, b) && step != 16 {
                    continue;
                }
                let (rx, ry) = (x as i32 + v.0 / 4, (y + self.origin) as i32 + v.1 / 4);
                if v.0.abs() > 64
                    || v.1.abs() > 64
                    || rx < 0
                    || ry < 0
                    || rx as usize > self.stride - 16
                    || ry as usize > self.rows - 16
                {
                    continue;
                }
                let start = (ry as usize + dy) * self.stride + rx as usize + dx;
                let candidate = &self.pixels.data[start..];
                let mut sad = 0;
                for (j, row) in samples.iter().enumerate() {
                    let other = &candidate[j * 2 * self.stride..][..8];
                    for k in 0..4 {
                        sad += u32::from(row[k].abs_diff(other[2 * k]));
                    }
                    if sad >= score {
                        break;
                    }
                }
                if sad < score {
                    score = sad;
                    best = v;
                }
                if score == 0 {
                    return best;
                }
            }
        }
        best
    }

    // The integer candidate already fits the full padded reference. Read
    // its extended rows, including those owned by adjacent slices.
    fn refine_partition(
        &self,
        src: &Luma16,
        [x, y]: [usize; 2],
        i: usize,
        seed: Mv,
        flow: crate::tuning::PartitionFlow,
    ) -> Mv {
        let (bx, by) = (i % 2 * 8, i / 2 * 8);
        let rx = (x as i32 + seed.0 / 4) as usize + bx;
        let ry = ((y + self.origin) as i32 + seed.1 / 4) as usize + by;
        let row = |j| {
            let at = (ry + j) * self.stride + rx;
            &self.pixels.data[at..at + 8]
        };
        let (dx, dy, det) = gradient_fit(src, i, row);
        // The factor of eight includes the two-pixel gradient baseline
        // and the four quarter-pixel units per pixel.
        let correct = |n: i64| {
            let bound = i64::from(flow.limit);
            (n * i64::from(flow.gain) + det / 2)
                .div_euclid(det)
                .clamp(-bound, bound) as i32
        };
        Mv(seed.0 + correct(dx), seed.1 + correct(dy))
    }

    pub(super) fn intra_cost(
        &self,
        src: &Luma16,
        [x, y]: [usize; 2],
        price: u32,
        limit: u32,
    ) -> u32 {
        let mut total = price * 32;
        if total >= limit {
            return limit;
        }
        if x > 0 && y > 0 {
            let left = std::array::from_fn(|j| self.pixels[(y + j) * self.stride + x - 1]);
            let top = self.pixels[(y - 1) * self.stride + x..]
                .first_chunk()
                .unwrap();
            return total + self.dsp.intra_satd_16x16(src, &left, top, limit - total);
        }
        for (dx, dy) in LUMA {
            let block = super::tile_block(src, dx, dy);
            let left: [i32; 4] = std::array::from_fn(|k| {
                if dx > 0 {
                    src[dy + k][dx - 1].into()
                } else if x > 0 {
                    self.pixels[(y + dy + k) * self.stride + x - 1].into()
                } else {
                    128
                }
            });
            let top: [i32; 4] = std::array::from_fn(|k| {
                if dy > 0 {
                    src[dy - 1][dx + k].into()
                } else if y > 0 {
                    self.pixels[(y - 1) * self.stride + x + dx + k].into()
                } else {
                    128
                }
            });
            let dc = super::average(
                (x + dx > 0).then(|| left.iter().sum()),
                (y + dy > 0).then(|| top.iter().sum()),
            );
            let mut cost = satd(block.map(|v| v - dc));
            if x + dx > 0 {
                cost = cost.min(satd(std::array::from_fn(|k| block[k] - left[k / 4])));
            }
            if y + dy > 0 {
                cost = cost.min(satd(std::array::from_fn(|k| block[k] - top[k % 4])));
            }
            total += cost;
            if total >= limit {
                break;
            }
        }
        total
    }
}

// Compare leaving the predictor untouched with coding its quantized residual.
// Approximate signalling cost by significance, sign and level magnitude.
pub(super) fn discard(residual: Block, recon: Block, levels: &Block, price: u32) -> bool {
    // ||r||² - ||r-d||² = d·(2r-d). Each magnitude v contributes
    // twice its bit width. Since width(v) <= v, an L1 reduction can
    // prove that coding wins without counting the bits of every level.
    let mut gain = 0;
    let mut magnitude = 0;
    for i in 0..16 {
        gain += recon[i] * (2 * residual[i] - recon[i]);
        magnitude += levels[i].unsigned_abs();
    }
    let cost = 2 * price * price;
    if gain <= 0 {
        return true;
    }
    if gain as u32 > cost.saturating_mul(1 + magnitude) {
        return false;
    }
    let width = levels
        .iter()
        .map(|v| 32 - v.unsigned_abs().leading_zeros())
        .sum::<u32>();
    gain as u32 <= cost * (1 + width)
}

impl Picture {
    // Shortlist one earlier anchor across the whole history. The final
    // CABAC trial includes chroma and the actual reference syntax.
    pub(super) fn older_candidate<'a>(
        &self,
        history: [Option<&'a Picture>; 3],
        idx: usize,
        recent: Prediction<'_>,
        src: &Luma16,
        qp: u8,
        bound: u32,
    ) -> Option<Prediction<'a>> {
        let price = lambda(qp).max(1);
        let threshold = self
            .search_policy
            .older_threshold
            .unwrap_or(self.search_policy.intra_threshold);
        if bound <= price * u32::from(threshold) {
            return None;
        }
        let cols = self.y.stride / 16;
        let x = idx % cols * 16;
        let y = idx / cols * 16;
        let a = recent.mv[0];
        let b = recent.reference.motion[idx].map_or(a, |v| v[0]);
        let spatial = self.predictors(idx).0;
        // The recent prediction can use a partitioned RMS estimate,
        // while this screen uses SATD. Keep a small margin for the
        // final comparison of the coded and reconstructed blocks.
        let mut best = if self.search_policy.strategy == crate::tuning::MotionSearch::Thorough {
            // Both estimates use the same transform metric here. A smaller
            // gain seldom pays for the longer reference index and vector.
            bound - bound / 16
        } else if self.recording_rdo {
            bound + price * 32
        } else {
            bound
        };
        let mut winner = None;
        let mut dst = [[0; 16]; 16];
        for (k, older) in history.into_iter().flatten().enumerate() {
            // An uncovered region may have been occluded for several
            // pictures. Only search farther if both nearer anchors are poor.
            if k > 0 && best <= 128 * price {
                break;
            }
            let slot = k as u8 + 1;
            let predicted =
                self.partition_predictor(idx, Shape::Whole, 0, [Mv::default(); 4], slot);
            let ref_bits = u32::from(self.search_policy.older_reference_bits) + k as u32;
            let mut probe = |v: Mv, best: &mut u32| {
                let delta = v.minus(predicted);
                let rate = (bits(delta) + ref_bits) * price;
                let rx = x as i32 * 4 + v.0;
                let ry = (y + older.y.origin) as i32 * 4 + v.1;
                if rate >= *best || older.project_luma([rx, ry], &mut dst).is_none() {
                    return false;
                }
                let cost = rate + self.motion_distortion(src, &dst).into_iter().sum::<u32>();
                if cost >= *best {
                    return false;
                }
                *best = cost;
                true
            };

            // Project in anchor intervals. A neighbour may itself use
            // an earlier picture, so divide by its span before comparison.
            let scale = |v: Mv| Mv(v.0 * (k as i32 + 2), v.1 * (k as i32 + 2));
            let c = if k > 0 {
                history[k - 1]
                    .and_then(|r| r.motion[idx])
                    .map_or(b, |v| v[0])
            } else {
                b
            };
            let mut candidates = [Mv::default(); 20];
            candidates[..5].copy_from_slice(&[
                predicted,
                Mv::default(),
                Mv(a.0 + b.0 + k as i32 * c.0, a.1 + b.1 + k as i32 * c.1),
                scale(a),
                a,
            ]);
            // A long displacement is the sum of two steps, sampled at
            // different positions. The first step lands in the recent
            // reference. Only its motion to our older anchor is useful.
            if k == 0
                && self.search_policy.strategy == crate::tuning::MotionSearch::Thorough
                && bound > price * 150
            {
                let previous = recent.reference;
                let col = (x as i32 * 4 + a.0 + 32).div_euclid(64);
                let row = (y as i32 * 4 + a.1 + 32).div_euclid(64);
                let inherited = usize::try_from(row)
                    .ok()
                    .and_then(|row| {
                        let col = usize::try_from(col).ok().filter(|&c| c < cols)?;
                        let at = row * cols + col;
                        previous
                            .motion
                            .get(at)
                            .copied()
                            .flatten()
                            .filter(|_| previous.meta[at].reference == 0)
                            .map(|v| v[0])
                    })
                    .unwrap_or(b);
                let carried = Mv(a.0 + inherited.0, a.1 + inherited.1);
                let search = super::list::List {
                    reference: older,
                    source: wmedia_dsp::h264::Plane8::new(
                        Plane {
                            data: src.as_flattened(),
                            stride: 16,
                        },
                        16,
                        16,
                    )
                    .expect("complete macroblock"),
                    origin: [x, y + older.y.origin],
                    predictor: predicted,
                    direct: None,
                    price: price.min(12),
                };
                let refined = search.find(
                    [
                        predicted,
                        carried,
                        Mv::default(),
                        candidates[2],
                        candidates[3],
                    ],
                    self.search_policy.strategy,
                );
                candidates[2] = refined;
            }
            let mut count = 5;
            if self.recording_rdo {
                let near = |i: usize, part: usize| {
                    self.motion[i].map_or(Mv::default(), |mv| {
                        let span = i32::from(self.meta[i].reference) + 1;
                        let v = scale(mv[part]);
                        Mv(v.0 / span, v.1 / span)
                    })
                };
                let mut add = |v| {
                    candidates[count] = v;
                    count += 1;
                };
                // Include actual frame distances in addition to the
                // constant-stride extrapolation. A neighbouring block
                // may already point to a different short-term slot.
                let to = i32::from(self.anchor_spans[k + 1]);
                let from = self.anchor_spans[0];
                let project = |picture: &Picture, i: usize, part: usize| {
                    picture.motion[i].map_or(Mv::default(), |field| {
                        let slot = usize::from(picture.meta[i].reference);
                        field[part].projected(picture.anchor_spans[slot], to)
                    })
                };
                add(a.projected(from, to));
                add(spatial.projected(from, to));
                add(self.hints[x / super::motion::STRIP].projected(from, to));
                add(project(recent.reference, idx, 0));
                if idx >= cols {
                    add(project(self, idx - cols, 2));
                }
                if x > 0 {
                    add(project(self, idx - 1, 1));
                }
                if idx >= cols && idx % cols + 1 < cols {
                    add(project(self, idx - cols + 1, 2));
                }
                add(scale(recent.skip));
                add(scale(spatial));
                add(scale(b));
                add(scale(c));
                add(scale(self.hints[x / super::motion::STRIP]));
                if idx >= cols {
                    add(near(idx - cols, 2));
                }
                if x > 0 {
                    add(near(idx - 1, 1));
                }
                if idx >= cols && idx % cols + 1 < cols {
                    add(near(idx - cols + 1, 2));
                }
            }
            let mut selected = None;
            for (i, &v) in candidates[..count].iter().enumerate() {
                if !candidates[..i].contains(&v) && probe(v, &mut best) {
                    selected = Some(v);
                }
            }
            // Refine only a winning reference. A coarse vector can be
            // several quarter-samples off after extrapolation.
            let Some(mut v) = selected else { continue };
            if self.recording_rdo && best > price * 64 {
                for step in [4, 2, 1] {
                    let center = v;
                    for (dx, dy) in [(step, 0), (-step, 0), (0, step), (0, -step)] {
                        let next = Mv(center.0 + dx, center.1 + dy);
                        if probe(next, &mut best) {
                            v = next;
                        }
                    }
                    if best <= price * 128 {
                        break;
                    }
                }
            }
            winner = Some(Prediction {
                index: super::motion::Reference::Explicit(slot),
                reference: older,
                mv: [v; 4],
                mvd: [v.minus(predicted); 4],
                shape: Shape::Whole,
                skip: Mv::default(),
                exact_luma: false,
                simple: false,
            });
        }
        winner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmedia_core::Video;

    #[test]
    fn partition_screen_uses_per_pixel_errors_and_keeps_the_boundary() {
        let uniform = |costs: [u32; 4]| uniform_residual(costs, costs.into_iter().sum());
        assert!(uniform([0; 4]));
        assert!(uniform([4096; 4]));
        assert!(uniform([7, 1, 4, 4].map(|v| 64 * v + 63)));
        // The squared deviations sum to 20. Keep searching at equality.
        assert!(!uniform([7, 1, 5, 3].map(|v| 64 * v)));
        assert!(!uniform([0, 0, 0, 4096]));
    }

    #[test]
    fn bit_width_matches_signed_vector_code_length() {
        for n in -4096..=4096 {
            let mv = Mv(n, n / 3);
            let length = |x: i32| 1 + 2 * (2 * x.unsigned_abs() + 1).ilog2();
            assert_eq!(bits(mv), length(mv.0) + length(mv.1));
        }
    }

    #[test]
    fn whole_predictor_reuse_handles_edges_and_mixed_references() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 32.try_into().unwrap(),
        };
        let mut picture = Picture::new(size, wmedia_dsp::h264::DspFns::portable());
        // Every neighbour can be intra, a recent reference or an older one.
        for mut code in 0..3usize.pow(6) {
            for i in 0..6 {
                let kind = code % 3;
                code /= 3;
                picture.meta[i].reference = u8::from(kind == 2);
                picture.motion[i] = (kind != 0).then(|| {
                    std::array::from_fn(|part| {
                        let v = (i * 4 + part) as i32;
                        Mv(v - 7, 12 - v)
                    })
                });
            }
            for i in 0..6 {
                let pred = picture.partition_predictor(i, Shape::Whole, 0, [Mv::default(); 4], 0);
                assert_eq!(picture.predictors(i).0, pred);
            }
        }
    }

    #[test]
    fn bounded_gain_matches_direct_squared_errors() {
        use crate::quant::Quant;
        let mut seed = 23u32;
        for qp in 0..=51 {
            let q = Quant::new(qp);
            for shift in 0..=8 {
                for _ in 0..16 {
                    let residual = std::array::from_fn(|_| {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        ((seed % 511) as i32 - 255) >> shift
                    });
                    let levels = q.quantize(wmedia_dsp::h264::forward(residual));
                    let recon = q.reconstruct(&levels, None);
                    let mut gain = 0;
                    let mut rate = 2;
                    for i in 0..16 {
                        if levels[i] != 0 {
                            rate += 2 + 2 * levels[i].unsigned_abs().ilog2();
                        }
                        gain += residual[i].pow(2) - (residual[i] - recon[i]).pow(2);
                    }
                    for price in [0, 1, lambda(qp), 4 * lambda(qp)] {
                        assert_eq!(
                            discard(residual, recon, &levels, price),
                            gain <= (price * price * rate) as i32
                        );
                    }
                }
            }
        }
        // A single DC level costs four units and a tie discards it.
        let mut dc = [0; 16];
        dc[0] = 1;
        assert!(discard([1; 16], [1; 16], &dc, 2));
        assert!(!discard([1; 16], [1; 16], &dc, 1));
    }

    #[test]
    fn interpolation_fit_is_bounded_and_uses_only_the_requested_quadrant() {
        let seed = Mv(7, -3);
        let flat = [[128; 16]; 16];
        let bright = [[255; 16]; 16];
        for part in 0..4 {
            assert_eq!(refine_interpolated(&bright, &flat, part, seed), seed);
            let x = part % 2 * 8;
            let y = part / 2 * 8;
            for vertical in [false, true] {
                let mut pred = flat;
                let mut src = bright;
                for j in 0..8 {
                    for k in 0..8 {
                        pred[y + j][x + k] = 80 + 5 * (if vertical { j } else { k }) as u8;
                    }
                }
                for delta in [-40i32, -1, 0, 1, 40] {
                    for j in 0..8 {
                        for k in 0..8 {
                            src[y + j][x + k] = (i32::from(pred[y + j][x + k]) + delta) as u8;
                        }
                    }
                    let q = delta.clamp(-4, 4);
                    let expected = if vertical {
                        Mv(seed.0, seed.1 + q)
                    } else {
                        Mv(seed.0 + q, seed.1)
                    };
                    assert_eq!(refine_interpolated(&src, &pred, part, seed), expected);
                }
            }
        }
    }

    #[test]
    fn interpolation_fit_respects_cached_slots_and_tie_order() {
        let pred: Luma16 = std::array::from_fn(|_| std::array::from_fn(|i| 52 + 5 * i as u8));
        let src = pred.map(|row| row.map(|v| v + 1));
        let mut pixels = [[[0; 16]; 16]; MAX_CANDIDATES];
        pixels[4] = pred;
        let mut matches = Matches {
            candidates: [(Mv::default(), [0; 4]); MAX_CANDIDATES],
            slots: [0; MAX_CANDIDATES],
            count: 3,
            pixels: &mut pixels,
        };
        matches.slots[1] = 4;
        matches.candidates[0] = (Mv(1, 0), [99, 48, 99, 99]);
        matches.candidates[1] = (Mv(0, -1), [50, 38, 24, 80]);
        matches.candidates[2] = (Mv(-1, 0), [50, 44, 55, 60]);
        assert_eq!(
            matches.refinements(&src, 48),
            [Mv(1, -1), Mv::default(), Mv::default(), Mv(-1, 0)]
        );
    }

    #[test]
    fn partition_flow_uses_extended_rows_and_clamps_the_signed_correction() {
        let mut reference =
            Component::new(16, 16, 16, wmedia_dsp::h264::DspFns::portable(), [16, 16]);
        let flow = crate::tuning::PartitionFlow {
            gain: 8,
            limit: 3,
            threshold: 0,
        };
        for i in 0..4 {
            let flat = [[255; 16]; 16];
            assert_eq!(
                reference.refine_partition(&flat, [0, 0], i, Mv::default(), flow),
                Mv::default()
            );
        }
        let mut src = [[0; 16]; 16];
        for (y, row) in src.iter_mut().enumerate() {
            for (x, sample) in row.iter_mut().enumerate() {
                let value = 64 + 4 * (if y < 8 { x } else { y }) as u8;
                // Only the two neighbouring slices contain this ramp.
                reference.pixels.data[y * 16 + x] = value;
                reference.pixels.data[(y + 32) * 16 + x] = value;
                *sample = if x < 8 { value + 2 } else { value - 8 };
            }
        }
        for dy in [-64, 64] {
            for (i, change) in [Mv(2, 0), Mv(-3, 0), Mv(0, 2), Mv(0, -3)]
                .into_iter()
                .enumerate()
            {
                assert_eq!(
                    reference.refine_partition(&src, [0, 0], i, Mv(0, dy), flow),
                    Mv(change.0, dy + change.1)
                );
            }
        }
    }

    #[test]
    fn quadrant_search_matches_portable_at_motion_and_picture_boundaries() {
        let size = Video {
            width: 64.try_into().unwrap(),
            height: 64.try_into().unwrap(),
        };
        let mut pic = Picture::new(size, wmedia_dsp::h264::DspFns::portable());
        let mut seed = 7u32;
        let mut sample = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as u8
        };
        pic.y.pixels.fill_with(&mut sample);
        for i in 0..4 {
            for pos in [[0, 0], [16, 16], [32, 32], [48, 48]] {
                for dx in -41..=41 {
                    let mv = Mv(dx, (dx * 17) % 41);
                    let src = std::array::from_fn(|_| std::array::from_fn(|_| sample()));
                    pic.y.dsp = wmedia_dsp::h264::DspFns::portable();
                    let expected = pic.y.local_vector(&src, pos, i, mv);
                    pic.y.dsp = wmedia_dsp::h264::DspFns::detect();
                    assert_eq!(pic.y.local_vector(&src, pos, i, mv), expected);
                }
            }
        }
    }

    #[test]
    fn local_search_reuses_extended_samples_at_a_cropped_corner() {
        let size = Video {
            width: 26.try_into().unwrap(),
            height: 26.try_into().unwrap(),
        };
        let mut reference = Picture::new(size, wmedia_dsp::h264::DspFns::portable());
        let mut data = [255; 26 * 30];
        for y in 16..26 {
            for x in 16..26 {
                data[y * 30 + x] = (x * 5 + y * 3) as u8;
            }
        }
        let mut trial = super::super::LumaTrial::default();
        trial.load(
            &reference.y,
            Plane {
                data: &data,
                stride: 30,
            },
            16,
            16,
        );
        // Only two rows and columns of the last quadrant are visible.
        // Translate all four quadrants four pixels to the left.
        for y in 16..32 {
            for x in 16..32 {
                reference.y.pixels[y * 32 + x - 4] = data[y.min(25) * 30 + x.min(25)];
            }
        }
        for i in 0..4 {
            assert_eq!(
                reference
                    .y
                    .local_vector(&trial.src, [16, 16], i, Mv::default()),
                Mv(-16, 0)
            );
        }
    }

    #[test]
    fn intra_probe_prices_local_means_and_requires_strict_improvement() {
        use super::super::{Basis, LumaTrial};
        let size = Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let mut picture = Picture::new(size, wmedia_dsp::h264::DspFns::portable());
        let mut trial = LumaTrial::default();
        trial.src.fill([128; 16]);
        let mut policy = crate::tuning::IntraProbe::default();
        let price = 7;
        let rate = price * u32::from(policy.bits);
        assert!(picture.probe_intra(&trial, policy, price, rate).is_none());
        let ordinary = picture
            .probe_intra(&trial, policy, price, rate + 1)
            .unwrap();
        assert!(ordinary.primary.is_none() && ordinary.fast_intra.is_none());
        assert_eq!(ordinary.inter_cost, rate + 1);
        let (candidate, other) = ordinary.shortlist(None, 0, 20);
        assert!(candidate.inter.is_none() && candidate.basis == Basis::Auto);
        assert!(other.is_none());

        picture.high = true;
        assert!(matches!(
            picture.probe_intra(&trial, policy, price, rate + 1),
            Some(Decision {
                fast_intra: Some(Basis::Intra16),
                ..
            })
        ));
        // A sharp boundary aligned to the quadrant edge has no within-cell
        // activity. Each quadrant must still get its own predictor.
        for row in &mut trial.src[..8] {
            row[..8].fill(255);
        }
        assert!(matches!(
            picture.probe_intra(&trial, policy, price, rate + 1),
            Some(Decision {
                fast_intra: Some(Basis::Large),
                ..
            })
        ));
        trial.src[3][2] = 0;
        assert!(
            picture
                .probe_intra(&trial, policy, price, rate + 1)
                .is_none()
        );
        policy.edge_threshold = 0;
        trial.src.fill([0; 16]);
        assert!(matches!(
            picture.probe_intra(&trial, policy, price, rate + 1),
            Some(Decision {
                fast_intra: Some(Basis::Large),
                ..
            })
        ));
    }

    #[test]
    fn older_search_composes_motion_at_the_displaced_position() {
        use crate::tuning::MotionSearch;
        let size = Video {
            width: 96.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let dsp = wmedia_dsp::h264::DspFns::portable();
        let mut older = Picture::new(size, dsp);
        let mut value = 7u32;
        for sample in older.y.pixels.iter_mut() {
            value = value.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *sample = (value >> 24) as u8;
        }
        let mut recent = Picture::new(size, dsp);
        let mut current = Picture::new(size, dsp);
        current.high = true;
        let source = std::array::from_fn(|row| {
            let start = (row + older.y.origin) * older.y.stride + 40;
            older.y.pixels[start..start + 16].try_into().unwrap()
        });
        // Start 16 pixels to the right. Only that destination's motion
        // points the remaining 24 pixels towards the earlier patch.
        recent.motion[1] = Some([Mv(96, 0); 4]);
        let find = |current: &Picture, recent: &Picture| {
            let prediction = Prediction {
                index: super::super::motion::Reference::Explicit(0),
                reference: recent,
                mv: [Mv(64, 0); 4],
                mvd: [Mv(64, 0); 4],
                shape: Shape::Whole,
                skip: Mv::default(),
                exact_luma: false,
                simple: false,
            };
            current
                .older_candidate([Some(&older), None, None], 0, prediction, &source, 24, 2000)
                .map(|p| p.mv)
        };
        current.search_policy.strategy = MotionSearch::Hierarchical;
        assert_eq!(find(&current, &recent), None);
        current.search_policy.strategy = MotionSearch::Thorough;
        assert_eq!(find(&current, &recent), Some([Mv(160, 0); 4]));
        recent.meta[1].reference = 1;
        assert_eq!(find(&current, &recent), None);
    }

    #[test]
    fn older_reference_can_compete_without_an_intra_trial() {
        let size = Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let dsp = wmedia_dsp::h264::DspFns::portable();
        let mut recent = Picture::new(size, dsp);
        recent.y.pixels.fill(98);
        let mut older = Picture::new(size, dsp);
        older.y.pixels.fill(100);
        let mut current = Picture::new(size, dsp);
        current.high = true;
        let plane = Plane {
            data: &[100; 256],
            stride: 16,
        };
        let prediction = Prediction {
            index: super::super::motion::Reference::Explicit(0),
            reference: &recent,
            mv: [Mv::default(); 4],
            mvd: [Mv::default(); 4],
            shape: Shape::Whole,
            skip: Mv::default(),
            exact_luma: false,
            simple: false,
        };
        let mut trial = super::super::LumaTrial::default();
        let qp = 24;
        let decision = current.decide(plane, 0, prediction, qp, &mut trial);
        let cost = decision.inter_cost;
        // Sixteen flat 4×4 residuals of two, plus one unit for the shape.
        assert_eq!(cost, 256 + lambda(qp));
        assert!(decision.primary.is_some() && decision.contested.is_none());
        assert!(!decision.detailed);
        for (threshold, expected) in [(None, false), (Some(65), false), (Some(64), true)] {
            current.search_policy.older_threshold = threshold;
            let result = current.older_candidate(
                [Some(&older), None, None],
                0,
                prediction,
                &trial.src,
                qp,
                cost,
            );
            assert_eq!(result.is_some(), expected);
            if let Some(winner) = result {
                trial.complete(&current.y, plane, 0, 0, winner);
                assert_eq!(trial.pred, trial.src);
                trial.complete(&current.y, plane, 0, 0, prediction);
                assert_eq!(trial.pred, [[98; 16]; 16]);
            }
        }
        current.search_policy.older_threshold = Some(0);
        let simple = Prediction {
            simple: true,
            ..prediction
        };
        assert_eq!(
            current.decide(plane, 0, simple, qp, &mut trial).inter_cost,
            0
        );
        assert!(
            current
                .older_candidate([Some(&older), None, None], 0, simple, &trial.src, qp, 0)
                .is_none()
        );
    }

    #[test]
    fn satd_refinement_selects_a_quarter_sample_and_respects_the_search_gate() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let dsp = wmedia_dsp::h264::DspFns::portable();
        let mut reference = Picture::new(size, dsp);
        let mut current = Picture::new(size, dsp);
        current.high = true;
        for (i, v) in reference.y.pixels.iter_mut().enumerate() {
            *v = (i % 48 * 4) as u8;
        }
        let data = reference.y.pixels.iter().map(|v| v + 1).collect::<Vec<_>>();
        let plane = Plane {
            data: &data,
            stride: 48,
        };
        let p = Prediction {
            index: crate::picture::motion::Reference::Implicit,
            reference: &reference,
            mv: [Mv::default(); 4],
            mvd: [Mv::default(); 4],
            shape: Shape::Whole,
            skip: Mv::default(),
            exact_luma: false,
            simple: false,
        };
        for (gate, idx, expected) in [
            (None, 4, 0),
            (Some(u16::MAX), 4, 0),
            (Some(0), 4, 1),
            (Some(0), 5, 0),
        ] {
            current.search_policy.satd_refinement = gate;
            let mut trial = super::super::LumaTrial::default();
            let winner = current
                .decide(plane, idx, p, 24, &mut trial)
                .primary
                .unwrap();
            assert_eq!(winner.mv, [Mv(expected, 0); 4]);
            trial.complete(&current.y, plane, idx % 3 * 16, 16, winner);
            if expected == 1 {
                assert_eq!(trial.pred, trial.src);
            }
        }
    }

    #[test]
    fn zero_skip_can_compete_with_a_fractional_zero_delta() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let dsp = wmedia_dsp::h264::DspFns::portable();
        let mut reference = Picture::new(size, dsp);
        let mut current = Picture::new(size, dsp);
        current.high = true;
        current.search_policy.zero_mvd_min_qp = Some(36);
        let zero = Mv::default();
        let pan = Mv(3, 0);
        // The zero left neighbour forces skip to zero. Both upper
        // neighbours agree on a shift of three quarter samples.
        current.motion[3] = Some([zero; 4]);
        current.motion[4] = Some([zero; 4]);
        current.motion[1] = Some([pan; 4]);
        current.motion[2] = Some([pan; 4]);
        for (i, value) in reference.y.pixels.iter_mut().enumerate() {
            *value = (i % 48 * 4) as u8;
        }
        let data = reference.y.pixels.iter().map(|v| v + 3).collect::<Vec<_>>();
        let plane = Plane {
            data: &data,
            stride: 48,
        };
        let choose = |idx, qp| {
            assert_eq!(current.predictors(idx), (pan, zero));
            let p = Prediction {
                index: crate::picture::motion::Reference::Implicit,
                reference: &reference,
                mv: [zero; 4],
                mvd: [zero.minus(pan); 4],
                shape: Shape::Whole,
                skip: zero,
                exact_luma: false,
                simple: false,
            };
            current
                .decide(plane, idx, p, qp, &mut Default::default())
                .primary
                .unwrap()
        };
        assert_eq!(choose(4, 35).mv, [zero; 4]);
        let winner = choose(4, 36);
        assert_eq!(winner.mv, [pan; 4]);
        assert_eq!(winner.mvd, [zero; 4]);
        // The same predictor would cross the right edge.
        assert_eq!(choose(5, 36).mv, [zero; 4]);
    }

    #[test]
    fn partition_recovers_a_long_translation_from_the_top_neighbour() {
        let size = Video {
            width: 96.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let dsp = wmedia_dsp::h264::DspFns::portable();
        let mut reference = Picture::new(size, dsp);
        let mut current = Picture::new(size, dsp);
        let mut noise = 7u32;
        for v in reference.y.pixels.iter_mut() {
            noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = (noise >> 24) as u8;
        }
        let mut data = reference.y.pixels.to_vec();
        let idx = 8;
        let pan = Mv(28 * 4, 0);
        let zero = Mv::default();
        current.motion[idx - 6] = Some([pan; 4]);
        for row in &mut data.as_chunks_mut::<96>().0[16..24] {
            row.rotate_left(28);
        }
        let plane = Plane {
            data: &data,
            stride: 96,
        };
        let prediction = Prediction {
            index: crate::picture::motion::Reference::Implicit,
            reference: &reference,
            mv: [zero; 4],
            mvd: [zero.minus(pan); 4],
            shape: Shape::Whole,
            skip: zero,
            exact_luma: false,
            simple: false,
        };
        for high in [true, false] {
            current.high = high;
            current.search_policy.partition_neighbors = !high;
            // Even with all local probes pruned, a split can still
            // recover a displacement well outside their search radius.
            current.search_policy.partition_probe = Some(crate::tuning::PartitionProbe {
                threshold: u16::MAX,
                floor: u16::MAX,
                contrast: 2,
            });
            let result = current
                .decide(plane, idx, prediction, 24, &mut Default::default())
                .primary
                .unwrap();
            assert_eq!(result.shape, Shape::Horizontal);
            assert_eq!(result.mv, [pan, pan, zero, zero]);
        }
    }

    #[test]
    fn moving_quadrants_select_each_partition_shape() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let mut reference = Picture::new(size, wmedia_dsp::h264::DspFns::portable());
        let mut current = Picture::new(size, wmedia_dsp::h264::DspFns::portable());
        current.search_policy.strategy = crate::tuning::MotionSearch::Thorough;
        let mut noise = 7u32;
        for v in reference.y.pixels.iter_mut() {
            noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = (noise >> 24) as u8;
        }
        let zero = Mv::default();
        let right = Mv(16, 0);
        let down = Mv(0, 16);
        let left = Mv(-16, 0);
        for (shape, vectors) in [
            (Shape::Whole, [zero; 4]),
            (Shape::Horizontal, [zero, zero, right, right]),
            (Shape::Vertical, [zero, right, zero, right]),
            (Shape::Quads, [zero, right, down, left]),
        ] {
            let mut data = reference.y.pixels.to_vec();
            for y in 16..32 {
                for x in 16..32 {
                    let v = vectors[(y - 16) / 8 * 2 + (x - 16) / 8];
                    let col = (x as i32 + v.0 / 4) as usize;
                    let row = (y as i32 + v.1 / 4) as usize;
                    data[y * 48 + x] = reference.y.pixels[row * 48 + col];
                }
            }
            let p = Prediction {
                index: crate::picture::motion::Reference::Implicit,
                reference: &reference,
                mv: [zero; 4],
                mvd: [zero; 4],
                shape: Shape::Whole,
                skip: zero,
                exact_luma: false,
                simple: false,
            };
            let mut trial = super::super::LumaTrial::default();
            let plane = Plane {
                data: &data,
                stride: 48,
            };
            let result = current.decide(plane, 4, p, 24, &mut trial).primary.unwrap();
            assert_eq!(result.shape, shape);
            assert_eq!(result.mv, vectors);
            // A competing transform may have changed the previous prediction.
            trial.pred.fill([255; 16]);
            trial.complete(&current.y, plane, 16, 16, result);
            assert_eq!(trial.pred, trial.src);
            if shape != Shape::Whole {
                let whole = trial.unsplit.expect("saved whole motion");
                let bound = (whole.cost * 4).div_ceil(5);
                assert!(whole.challenger(result, bound - 1).is_none());
                let unsplit = whole.challenger(result, bound).unwrap();
                assert_eq!(unsplit.shape, Shape::Whole);
                assert_eq!(unsplit.mv, [whole.mv; 4]);
                // Previously coded neighbours in this fixture have zero motion.
                assert_eq!(unsplit.mvd, unsplit.mv);
                assert!(whole.challenger(unsplit, bound).is_none());
                let mut fresh = super::super::LumaTrial::default();
                fresh.complete(&current.y, plane, 16, 16, unsplit);
                trial.pred.fill([77; 16]);
                trial.complete(&current.y, plane, 16, 16, unsplit);
                assert_eq!(fresh.pred, trial.pred);
                trial.complete(&current.y, plane, 16, 16, result);
                assert_eq!(trial.pred, trial.src);
            }
            // Trying the older anchor must bypass cached recent pixels.
            let mut old = Picture::new(size, wmedia_dsp::h264::DspFns::portable());
            old.y.pixels.fill(31);
            let alternate = Prediction {
                index: super::super::motion::Reference::Explicit(1),
                reference: &old,
                ..p
            };
            trial.complete(&current.y, plane, 16, 16, alternate);
            assert_eq!(trial.pred, [[31; 16]; 16]);
            trial.complete(&current.y, plane, 16, 16, result);
            assert_eq!(trial.pred, trial.src);
        }
    }
}

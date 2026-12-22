//! Scalar mode decision. Costs are estimates in SATD units.
use super::{
    Component, LUMA, Picture,
    motion::{Mv, Prediction, Shape},
};
use wmedia_core::Plane;
use wmedia_dsp::h264::{Block, Luma16, satd};

pub(super) fn bits(mv: Mv) -> u32 {
    [mv.0, mv.1]
        .into_iter()
        .map(|v| 1 + 2 * (2 * v.unsigned_abs() + 1).ilog2())
        .sum()
}

pub(super) fn lambda(qp: u8) -> u32 {
    // Approximately double the bit price every six QP steps.
    (([16, 18, 20, 23, 25, 29][usize::from(qp % 6)] << (qp / 6)) + 32) >> 6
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
    pub(super) fn challenger(
        self,
        mut prediction: Prediction<'_>,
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
        prediction.shape = Shape::Whole;
        prediction.mv = [self.mv; 4];
        prediction.mvd = [self.delta; 4];
        Some(prediction)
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

// Whole-block winner, projected alternative, zero, predictor, four
// axial or five gradient proposals, five shared hints and up to two
// vectors per quadrant. P_Skip is either zero or the whole predictor.
pub(super) const MAX_CANDIDATES: usize = 4 + 5 + 5 + 2 * 4;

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
        older: bool,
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
        let at = |x: isize, y: isize| -> Option<Option<(Mv, bool)>> {
            if x < 0 || y < 0 || x >= 4 * cols as isize {
                return None;
            }
            let (x, y) = (x as usize, y as usize);
            let n = y / 4 * cols + x / 4;
            let k = y % 4 / 2 * 2 + x % 4 / 2;
            if n < idx {
                Some(self.motion[n].map(|v| (self.cell(n, x % 4, y % 4, v), self.meta[n].older)))
            } else if n == idx && k < part {
                Some(Some((done[k], older)))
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
            .filter(|v| v.1 == older)
            .map(|v| v.0)
            .unwrap_or_else(|| Mv::matching([a, b, c], older, y == 0))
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
            if !ready {
                reference
                    .dsp
                    .luma_16x16(coded, pos(v), dst)
                    .expect("bounded motion candidate");
            }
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
                reference.dsp.satd_16x16(src, dst)
            }
        };
        let mut candidates = [(Mv::default(), [0; 4]); MAX_CANDIDATES];
        let mut count = 1;
        candidates[0] = (p.mv[0], score(p.mv[0], &mut trial.candidates[0], cross));
        let distortion = candidates[0].1.iter().sum::<u32>();
        if distortion == 0 && p.mv[0] == p.skip {
            return clear(p);
        }
        let valid = |v: Mv| {
            p.reference
                .valid_phase((y + reference.origin) as i32 * 4 + v.1)
                && (0..=(reference.stride as i32 - 16) * 4).contains(&(x as i32 * 4 + v.0))
                && (0..=(reference.rows as i32 - 16) * 4)
                    .contains(&((y + reference.origin) as i32 * 4 + v.1))
        };
        let costs = candidates[0].1;
        // Preserve candidate order for ties. Slots 1..=4 in the batched
        // predictor belong to the four neighbours, even when a skip or
        // zero vector nominates one of them before the refinement loop.
        let mut next = if cross { 5 } else { 1 };
        let mut slots = [0usize; MAX_CANDIDATES];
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
                &trial.candidates[0],
                p.mv[0],
                price,
                sparse,
            )
        });
        let mut add = |v: Mv| {
            if valid(v) && !candidates[..count].iter().any(|(m, _)| *m == v) {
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
                candidates[count] = (v, score(v, &mut trial.candidates[slot], slot != next));
                slots[count] = slot;
                next += usize::from(slot == next);
                count += 1;
            }
        };
        add(Mv::default());
        add(p.skip);
        if let Some(v) = alternative {
            add(v);
        }
        // A zero neighbour can force P_Skip to zero even when the median
        // predicts motion. Integer search rounded that median, and its
        // fractional refinement used SAD. Keep the original for SATD too.
        if p.skip == Mv::default()
            && self
                .search_policy
                .zero_mvd_min_qp
                .is_some_and(|min| qp >= min)
        {
            add(p.mv[0].minus(p.mvd[0]));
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
        // Expensive blocks can nominate independent integer offsets for each
        // quadrant. Reuse the same SATD matrix for all four partition shapes.
        let detailed = distortion > price * u32::from(self.search_policy.partition_threshold);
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
            for (i, &error) in costs.iter().enumerate() {
                if !sparse
                    && self
                        .search_policy
                        .partition_probe
                        .is_none_or(|p| p.search(error, least, price))
                {
                    let local = reference.local_vector(src, [x, y], i, p.mv[0]);
                    add(local);
                    if let Some(flow) = self.search_policy.partition_flow
                        && error >= price * u32::from(flow.threshold)
                    {
                        add(reference.refine_partition(src, [x, y], i, local, flow));
                    }
                }
            }
        }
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
                        self.partition_predictor(idx, shape, part, motion, false)
                    );
                    predictor
                } else {
                    // Replace only this partition's lower bound with its
                    // actual cost. Keep the bound for the remaining parts.
                    cost -= error(minimum) + min_vector;
                    self.partition_predictor(idx, shape, part, motion, false)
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
                if shape == Shape::Whole && self.search_policy.strategy.rechecks_whole() {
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
        if best <= price * u32::from(self.search_policy.intra_threshold) {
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
            contested: (intra * 2 > best && intra < best).then_some(p),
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
        // LumaTrial already extended cropped rows and columns. Gather the
        // same sixteen visible samples once for all three search scales.
        let (bx, by) = (i % 2 * 8, i / 2 * 8);
        let samples = [0, 2, 4, 6].map(|dy| [0, 2, 4, 6].map(|dx| src[by + dy][bx + dx]));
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
                    .sparse_search(samples, self.coded(), [rx + bx, ry + by])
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
                let mut sad = 0;
                let start = (ry as usize + by) * self.stride + rx as usize + bx;
                for (j, row) in samples.iter().enumerate() {
                    let pos = start + 2 * j * self.stride;
                    let reference = &self.pixels.data[pos..pos + 7];
                    for k in 0..4 {
                        sad += u32::from(row[k].abs_diff(reference[2 * k]));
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

    // Fit source - reference = grad(reference) · displacement on the
    // inner 6×6 samples. Central differences stay inside the 8×8 quadrant.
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
        let (mut xx, mut xy, mut yy, mut xt, mut yt) = (0, 0, 0, 0, 0);
        for j in 1..7 {
            let (upper, middle, lower) = (row(j - 1), row(j), row(j + 1));
            for k in 1..7 {
                let dx = i32::from(middle[k + 1]) - i32::from(middle[k - 1]);
                let dy = i32::from(lower[k]) - i32::from(upper[k]);
                let err = i32::from(src[by + j][bx + k]) - i32::from(middle[k]);
                xx += dx * dx;
                xy += dx * dy;
                yy += dy * dy;
                xt += dx * err;
                yt += dy * err;
            }
        }
        // Regularize flat and one-dimensional patches. Each sum is at most
        // 36 * 255² in magnitude. Widen before forming the determinant.
        let [xx, xy, yy, xt, yt] = [xx, xy, yy, xt, yt].map(i64::from);
        let prior = 64 + (xx + yy) / 64;
        let (xx, yy) = (xx + prior, yy + prior);
        let det = xx * yy - xy * xy;
        // The factor of eight includes the two-pixel gradient baseline
        // and the four quarter-pixel units per pixel.
        let correct = |n: i64| {
            let bound = i64::from(flow.limit);
            (n * i64::from(flow.gain) + det / 2)
                .div_euclid(det)
                .clamp(-bound, bound) as i32
        };
        Mv(
            seed.0 + correct(yy * xt - xy * yt),
            seed.1 + correct(xx * yt - xy * xt),
        )
    }

    fn intra_cost(&self, src: &Luma16, [x, y]: [usize; 2], price: u32, limit: u32) -> u32 {
        let mut total = price * 32;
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
    let mut gain = 0;
    let mut rate = 2;
    for i in 0..16 {
        let v = levels[i].unsigned_abs();
        // Twice the magnitude bit length, including zero for a zero level.
        rate += 2 * (u32::BITS - v.leading_zeros());
        gain += residual[i].pow(2) - (residual[i] - recon[i]).pow(2);
    }
    gain <= (price * price * rate) as i32
}

impl Picture {
    // Shortlist an older anchor using motion continuity, stationary content
    // and the predictor for index one. Compare the winner in the same CABAC
    // transaction as the recent prediction, including chroma and signalling.
    pub(super) fn older_candidate<'a>(
        &self,
        older: &'a Picture,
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
        let r = &older.y;
        let cols = r.stride / 16;
        let x = idx % cols * 16;
        let y = idx / cols * 16;
        let predicted = self.partition_predictor(idx, Shape::Whole, 0, [Mv::default(); 4], true);
        let a = recent.mv[0];
        let b = recent.reference.motion[idx].map_or(a, |v| v[0]);
        let mut candidates = [
            predicted,
            Mv::default(),
            Mv(a.0 + b.0, a.1 + b.1),
            Mv(2 * a.0, 2 * a.1),
            a,
        ];
        // A long displacement is the sum of two steps, sampled at
        // different positions. The first step lands in the recent
        // reference. Only its motion to our older anchor is useful.
        if self.search_policy.strategy == crate::tuning::MotionSearch::Thorough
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
                        .filter(|_| !previous.meta[at].older)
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
                origin: [x, y + r.origin],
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
            candidates[2..].fill(refined);
        }
        let mut best = bound;
        let mut winner = None;
        let mut dst = [[0; 16]; 16];
        for (i, &v) in candidates.iter().enumerate() {
            if candidates[..i].contains(&v) {
                continue;
            }
            let rx = x as i32 * 4 + v.0;
            let ry = (y + r.origin) as i32 * 4 + v.1;
            if !(0..=(r.stride as i32 - 16) * 4).contains(&rx)
                || !(0..=(r.rows as i32 - 16) * 4).contains(&ry)
                || !older.valid_phase(ry)
            {
                continue;
            }
            let delta = v.minus(predicted);
            let rate = (bits(delta) + u32::from(self.search_policy.older_reference_bits)) * price;
            if rate >= best {
                continue;
            }
            r.dsp
                .luma_16x16(r.coded(), [rx as usize, ry as usize], &mut dst)
                .expect("bounded older reference");
            let cost = rate + r.dsp.satd_16x16(src, &dst).into_iter().sum::<u32>();
            if cost < best {
                best = cost;
                winner = Some(Prediction {
                    index: super::motion::Reference::Older,
                    reference: older,
                    mv: [v; 4],
                    mvd: [delta; 4],
                    shape: Shape::Whole,
                    skip: Mv::default(),
                    exact_luma: false,
                    simple: false,
                });
            }
        }
        winner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmedia_core::Video;

    #[test]
    fn partition_flow_uses_extended_rows_and_clamps_the_signed_correction() {
        let mut reference =
            Component::new(16, 16, 16, wmedia_dsp::h264::DspFns::scalar(), [16, 16]);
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
    fn quadrant_search_matches_scalar_at_motion_and_picture_boundaries() {
        let size = Video {
            width: 64.try_into().unwrap(),
            height: 64.try_into().unwrap(),
        };
        let mut pic = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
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
                    pic.y.dsp = wmedia_dsp::h264::DspFns::scalar();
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
        let mut reference = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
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
        let mut picture = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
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
        let dsp = wmedia_dsp::h264::DspFns::scalar();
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
                index: super::super::motion::Reference::Recent,
                reference: recent,
                mv: [Mv(64, 0); 4],
                mvd: [Mv(64, 0); 4],
                shape: Shape::Whole,
                skip: Mv::default(),
                exact_luma: false,
                simple: false,
            };
            current
                .older_candidate(&older, 0, prediction, &source, 24, 2000)
                .map(|p| p.mv)
        };
        current.search_policy.strategy = MotionSearch::Hierarchical;
        assert_eq!(find(&current, &recent), None);
        current.search_policy.strategy = MotionSearch::Thorough;
        assert_eq!(find(&current, &recent), Some([Mv(160, 0); 4]));
        recent.meta[1].older = true;
        assert_eq!(find(&current, &recent), None);
    }

    #[test]
    fn older_reference_can_compete_without_an_intra_trial() {
        let size = Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let dsp = wmedia_dsp::h264::DspFns::scalar();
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
            index: super::super::motion::Reference::Recent,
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
            let result = current.older_candidate(&older, 0, prediction, &trial.src, qp, cost);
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
                .older_candidate(&older, 0, simple, &trial.src, qp, 0)
                .is_none()
        );
    }

    #[test]
    fn satd_refinement_selects_a_quarter_sample_and_respects_the_search_gate() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let dsp = wmedia_dsp::h264::DspFns::scalar();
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
        let dsp = wmedia_dsp::h264::DspFns::scalar();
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
        let dsp = wmedia_dsp::h264::DspFns::scalar();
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
        let mut reference = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
        let mut current = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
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
            let mut old = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
            old.y.pixels.fill(31);
            let alternate = Prediction {
                index: super::super::motion::Reference::Older,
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

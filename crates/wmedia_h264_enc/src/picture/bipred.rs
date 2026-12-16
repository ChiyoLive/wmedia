//! Partitioned forward, backward, bidirectional and spatial direct prediction, one active reference per list.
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
    hints: Vec<[Mv; 2]>,
    spatial: Vec<i8>,
    pub(crate) prepared: bool,
}

impl Scratch {
    // The past anchor is still the committed reference while the future
    // anchor is being encoded. Only use data independent of the new P QP,
    // reconstruction, packet budget and reference rotation.
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub(crate) fn prepare(&mut self, past: &Picture, plane: Plane<'_>, aq: bool) {
        if aq {
            super::aq::spatial(&mut self.spatial, plane, past.y.width, past.y.height);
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

impl Picture {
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
            hints,
            prepared,
            ..
        } = scratch;
        row.resize(cols, Block::default());
        row.fill(Block::default());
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
            // With spatial direct prediction, a near-zero colocated vector
            // can zero some 8x8 partitions. Use only unambiguous whole blocks.
            let stable = job.branch != crate::Branch::Left
                && future.fine(idx).is_none()
                && colocated.is_none_or(|m| m.iter().all(|v| v.0.abs() > 1 || v.1.abs() > 1));
            let direct = (stable || predictor == [Mv::default(); 2]).then(|| {
                [0, 1].map(|i| (active[i] || !active.contains(&true)).then_some(predictor[i]))
            });
            let rates = MotionCost {
                predictor,
                direct,
                tuning: job.b_prediction,
                price: price.min(12),
                distances,
            };
            trial.load(&self.y, planes[0], x, y);
            let (mut selected, mut cost, mut pair) = trial.choose(
                [past, future],
                [x, y],
                idx,
                hints[x / super::motion::STRIP],
                rates,
            );
            // A strip cannot describe a turning object. When the score
            // exceeds the per-sample threshold, search list 0 and use the
            // anchor displacement to infer a corresponding list 1 candidate.
            if cost > u32::from(job.b_prediction.local_search) * 256 {
                let mv = self
                    .search(past, planes[0], [x, y], job.tools.subpixel, qp, None)
                    .mv[0];
                let other = colocated.map_or(predictor[1], |v| mv.minus(v[0]));
                let saved = trial.pred;
                let (candidate, revised, local_pair) =
                    trial.choose([past, future], [x, y], idx, [mv, other], rates);
                if revised < cost {
                    selected = candidate;
                    pair = local_pair;
                    cost = revised;
                } else {
                    trial.pred = saved;
                }
            }
            let rerank = job.b_prediction.direction_rdo && job.rdo.is_some();
            #[cfg(test)]
            let restriction = job.probe.and_then(|(first, p)| p.list(first + idx));
            #[cfg(test)]
            let rerank = rerank || restriction == Some(2);
            #[cfg(test)]
            if let Some((_, probe)) = job.probe
                && let Some(list @ 0..=1) = restriction
            {
                let mut aligned = [[[0u8; 16]; 16]; 2];
                for (l, r) in [past, future].into_iter().enumerate() {
                    let pos = [
                        (x as i32 * 4 + pair[l].0) as usize,
                        ((y + r.y.origin) as i32 * 4 + pair[l].1) as usize,
                    ];
                    r.y.dsp
                        .luma_16x16(r.y.coded(), pos, &mut aligned[l])
                        .unwrap();
                }
                probe.observe(qp, pair.map(|v| [v.0, v.1]), &trial.src, &aligned);
                selected = [None; 2];
                selected[list] = Some(pair[list]);
                trial.pred = aligned[list];
                // No split search may reintroduce the disabled list.
                cost = 0;
            }
            let whole = |mv: Motion| Block {
                mv: [mv; 4],
                delta: [[0, 1].map(|i| mv[i].map(|v| v.minus(predictor[i]))); 4],
            };
            let mut block = whole(selected);
            // Save predictors before coding. The transform may overwrite trial.pred.
            // Probe alternatives first so a tie commits the original whole block.
            let mut modes = [(Shape::Whole, block); 4];
            let mut count = 0;
            if rerank {
                let [past_pixels, future_pixels, blend, ..] = &mut trial.candidates;
                for (i, (r, pixels)) in [(past, &mut *past_pixels), (future, &mut *future_pixels)]
                    .into_iter()
                    .enumerate()
                {
                    let pos = [
                        (x as i32 * 4 + pair[i].0) as usize,
                        ((y + r.y.origin) as i32 * 4 + pair[i].1) as usize,
                    ];
                    r.y.dsp.luma_16x16(r.y.coded(), pos, pixels).unwrap();
                }
                for j in 0..16 {
                    for k in 0..16 {
                        blend[j][k] = (u16::from(past_pixels[j][k])
                            + u16::from(future_pixels[j][k]))
                        .div_ceil(2) as u8;
                    }
                }
                for (i, motion) in [[Some(pair[0]), None], [None, Some(pair[1])], pair.map(Some)]
                    .into_iter()
                    .enumerate()
                {
                    if motion != selected {
                        modes[count].1 = whole(motion);
                        trial.candidates[count] = trial.candidates[i];
                        count += 1;
                    }
                }
            }
            let mut shape = Shape::Whole;
            if let Some(extra) = rates.tuning.partition_cost
                && cost > rates.price * (u32::from(extra) + u32::from(rates.tuning.single))
            {
                let search = SplitSearch {
                    refs: [past, future],
                    pos: [x, y],
                    edges,
                    rates,
                    extra,
                };
                let saved = trial.pred;
                if let Some((split, winner)) = search.choose(&mut trial, pair, cost) {
                    if job.rdo.is_some() {
                        modes[count] = (split, winner);
                        trial.candidates[count] = trial.pred;
                        count += 1;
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
            #[cfg(test)]
            let mut costs = [u64::MAX; 4];
            let mut best = None;
            let mut index = 0;
            if count > 0 {
                trial.candidates[count] = trial.pred;
            }
            let start = if count > 0 { cabac.position(w) } else { 0 };
            let saved = (count > 0 || direct == Some(selected)).then(|| cabac.clone());
            loop {
                if count > 0 {
                    (shape, block) = modes[index];
                    trial.pred = trial.candidates[index];
                }
                let replay = best.is_some_and(|(_, winner)| winner == index);
                let probing = index < count && !replay;
                let can_skip = shape == Shape::Whole && direct == Some(block.mv[0]);
                let inferred = can_skip && job.rdo.is_some();
                let b_prediction = Blend(future, block.mv);
                self.meta[idx] = Meta::default();
                let mut score = 0;
                let mut skip = false;
                let coded = w.try_bounded(usize::MAX, |writer| {
                    cabac.writer(writer).b_skip(neighbours, false);
                    cabac.writer(writer).b_inter(
                        neighbours,
                        shape,
                        &block.delta,
                        [&left.delta, &top.delta],
                        inferred,
                    );
                    let result = self.macroblock(
                        writer,
                        planes,
                        idx,
                        Plan {
                            trial: &mut trial,
                            basis: super::rdo::Basis::Auto,
                            refine: false,
                            qp,
                            p_slice: false,
                            neighbours,
                            b_prediction: Some(b_prediction),
                            sub: None,
                            price: Some(price),
                            inter: Some(Prediction {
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
                    if count > 0 {
                        score = self.rd_cost(planes, [x, y], qp, cabac.position(writer) - start);
                    }
                    Ok(!probing && best.is_none_or(|(cost, _)| score <= cost))
                })?;
                if !coded {
                    cabac.clone_from(saved.as_ref().expect("trial checkpoint"));
                }
                if skip && count > 0 {
                    w.try_bounded(0, |writer| {
                        cabac.writer(writer).b_skip(neighbours, true);
                        score = self.rd_cost(planes, [x, y], qp, cabac.position(writer) - start);
                        Ok(false)
                    })?;
                    cabac.clone_from(saved.as_ref().expect("skip checkpoint"));
                }
                #[cfg(test)]
                if restriction == Some(2) && !replay {
                    let dir = match block.mv[0] {
                        [Some(_), None] => 1,
                        [None, Some(_)] => 2,
                        [Some(_), Some(_)] => 3,
                        _ => unreachable!(),
                    };
                    costs[dir] = score;
                    if !probing {
                        costs[0] = score;
                        assert!(!costs.contains(&u64::MAX));
                        job.probe.unwrap().1.costs.set(costs).unwrap();
                    }
                }
                if probing {
                    if best.is_none_or(|(cost, _)| score < cost) {
                        best = Some((score, index));
                    }
                    index += 1;
                    continue;
                }
                if let Some((cost, winner)) = best
                    && cost < score
                {
                    assert!(!replay, "B winner changed on replay");
                    index = winner;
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
        }
        #[cfg(feature = "residual-stats")]
        {
            self.residual_q8 = cabac.residual_q8;
        }
        cabac.writer(w).terminate(true);
        Ok(Trial::Complete { all_skip })
    }
}

struct SplitSearch<'a> {
    refs: [&'a Picture; 2],
    pos: [usize; 2],
    edges: Edges,
    rates: MotionCost,
    extra: u8,
}

impl SplitSearch<'_> {
    // Reuse both list winners, even if the whole block chose one direction.
    // Measure the three directions once per quadrant and reuse for all shapes.
    fn choose(
        &self,
        trial: &mut LumaTrial,
        pair: [Mv; 2],
        mut best: u32,
    ) -> Option<(Shape, Block)> {
        let [x, y] = self.pos;
        let mut pixels = [[[0; 16]; 16]; 3];
        for (l, r) in self.refs.iter().enumerate() {
            let mv = pair[l];
            let pos = [
                (x as i32 * 4 + mv.0) as usize,
                ((y + r.y.origin) as i32 * 4 + mv.1) as usize,
            ];
            r.y.dsp
                .luma_16x16(r.y.coded(), pos, &mut pixels[l])
                .expect("validated list winner");
        }
        let [a, b, bi] = &mut pixels;
        for j in 0..16 {
            for i in 0..16 {
                bi[j][i] = (u16::from(a[j][i]) + u16::from(b[j][i])).div_ceil(2) as u8;
            }
        }
        let errors = pixels.each_ref().map(|p| {
            std::array::from_fn::<_, 4, _>(|k| {
                let x = k % 2 * 8;
                let y = k / 2 * 8;
                let mut sums = [0u32; 8];
                for (src, row) in trial.src[y..y + 8].iter().zip(&p[y..y + 8]) {
                    for (i, sum) in sums.iter_mut().enumerate() {
                        *sum += u32::from(src[x + i].abs_diff(row[x + i]));
                    }
                }
                sums.iter().sum::<u32>()
            })
        });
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
    ) -> (Motion, u32, [Mv; 2]) {
        let mut pred = [[[0u8; 16]; 16]; 2];
        let mut vectors = [Mv::default(); 2];
        let mut best = [u32::MAX; 2];
        let mut rate = [0; 2];
        let MotionCost {
            price,
            distances,
            predictor,
            direct,
            tuning,
        } = rates;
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
                let mut pixels = [[0; 16]; 16];
                r.y.dsp
                    .luma_16x16(r.y.coded(), [rx as usize, ry as usize], &mut pixels)
                    .expect("bounded reference");
                let diff = v.minus(predictor[l]);
                let bias = price
                    * 2
                    * ((2 * diff.0.unsigned_abs() + 1).ilog2()
                        + (2 * diff.1.unsigned_abs() + 1).ilog2());
                // Retain a near-tied direct vector in the shortlist. Charge
                // the full direction cost only once when comparing modes.
                let score = sad(&self.src, &pixels) + bias;
                let cost = score
                    + if direct.is_some_and(|m| m[l] == Some(v)) {
                        0
                    } else {
                        price * u32::from(tuning.non_direct)
                    };
                if cost < best[l] {
                    pred[l] = pixels;
                    vectors[l] = v;
                    best[l] = cost;
                    scores[l] = score;
                    rate[l] = bias;
                }
                if best[l] <= price * u32::from(tuning.early_exit) {
                    break;
                }
            }
        }
        for (j, row) in self.pred.iter_mut().enumerate() {
            for (k, v) in row.iter_mut().enumerate() {
                *v = (u16::from(pred[0][j][k]) + u16::from(pred[1][j][k])).div_ceil(2) as u8;
            }
        }
        let single = [[Some(vectors[0]), None], [None, Some(vectors[1])]];
        let uni_cost = [0, 1].map(|i| scores[i] + rates.direction(single[i]));
        let uni = usize::from(uni_cost[1] < uni_cost[0]);
        let both = vectors.map(Some);
        let bi = sad(&self.src, &self.pred) + rate[0] + rate[1] + rates.direction(both);
        if bi <= uni_cost[uni] {
            (both, bi, vectors)
        } else {
            self.pred = pred[uni];
            (single[uni], uni_cost[uni], vectors)
        }
    }
}
fn sad(a: &super::Luma16, b: &super::Luma16) -> u32 {
    let mut lanes = [0u32; 16];
    for y in 0..16 {
        for (x, sum) in lanes.iter_mut().enumerate() {
            *sum += u32::from(a[y][x].abs_diff(b[y][x]));
        }
    }
    lanes.iter().sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmedia_core::Video;
    use wmedia_dsp::h264::DspFns;

    #[test]
    fn split_prediction_preserves_each_quadrants_direction_and_pixels() {
        let size = Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let mut past = Picture::new(size, DspFns::scalar());
        let mut future = Picture::new(size, DspFns::scalar());
        past.y.pixels.fill(20);
        future.y.pixels.fill(140);
        let zero = Mv::default();
        let edges = Edges {
            left: Block::default(),
            top: Block::default(),
            right: [None; 2],
            narrow_right: [None; 2],
        };
        let search = SplitSearch {
            refs: [&past, &future],
            pos: [0, 0],
            edges,
            extra: 8,
            rates: MotionCost {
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
            let (shape, b) = search.choose(&mut trial, [zero; 2], 10000).unwrap();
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
            assert!(search.choose(&mut trial, [zero; 2], 0).is_none());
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
                predictor,
                direct,
                tuning: Default::default(),
                price: 8,
                distances: [1, 1],
            };
            let (selected, _, _) = trial.choose([&past, future], [0, 0], 0, predictor, rates);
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

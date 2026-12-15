//! Whole-block forward, backward, bidirectional and spatial direct prediction, one active reference per list.
use super::{
    BitWriter, Coding, Error, LumaTrial, Meta, Picture, Plan, Plane, Quant, Trial, cabac, decision,
    motion::{Mv, Prediction, Shape},
};
use crate::slices::Job;

#[derive(Clone, Copy)]
pub(super) enum Blend<'a> {
    Single,
    Average(&'a Picture, Mv),
}
impl<'a> Blend<'a> {
    pub(super) fn chroma(self, i: usize) -> Option<(&'a super::Component, Mv)> {
        match self {
            Self::Single => None,
            Self::Average(r, v) => Some((&r.uv[i], v)),
        }
    }
}

type Motion = [Option<Mv>; 2];

#[derive(Default)]
pub(crate) struct Scratch {
    row: Vec<Motion>,
    hints: Vec<[Mv; 2]>,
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
        let cols = self.y.stride / 16;
        let mut cabac = cabac::State::new(job.qp, true);
        // Only the previous row and the current left neighbour are needed.
        let Scratch { row, hints } = scratch;
        row.resize(cols, [None; 2]);
        row.fill([None; 2]);
        let mut corner = [None; 2];
        if job.prepare {
            self.local_hints.fill(None);
            hints.clear();
            for (i, slot) in self.hints.iter_mut().enumerate() {
                let x = i * super::motion::STRIP;
                let width = (self.y.width - x).min(super::motion::STRIP);
                let pair = [past, future].map(|r| {
                    r.y.axis_shift(planes[0], x, width, super::motion::PAN as i32)
                });
                *slot = pair[0];
                hints.push(pair);
            }
        }
        let mut prior = job.qp;
        let mut changed = false;
        let mut quant = None;
        let mut trial = LumaTrial::default();
        let mut all_skip = true;
        for idx in 0..self.motion.len() {
            let (x, y) = (idx % cols * 16, idx / cols * 16);
            if x == 0 && w.rbsp_len() > job.limit {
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
            let left = if col > 0 { row[col - 1] } else { [None; 2] };
            let top = row[col];
            let right =
                row.get(col + 1)
                    .copied()
                    .unwrap_or(if col > 0 { corner } else { [None; 2] });
            corner = top;
            let candidates = [left, top, right];
            let predictor = [0, 1].map(|l| Mv::median(candidates.map(|v| v[l])));
            let active = [0, 1].map(|l| candidates.iter().any(|v| v[l].is_some()));
            let colocated = future.motion[idx];
            // With spatial direct prediction, a near-zero colocated vector
            // can zero some 8x8 partitions. Use only unambiguous whole blocks.
            let stable = colocated.is_none_or(|m| m.iter().all(|v| v.0.abs() > 1 || v.1.abs() > 1));
            let direct =
                [0, 1].map(|i| (active[i] || !active.contains(&true)).then_some(predictor[i]));
            trial.load(&self.y, planes[0], x, y);
            let (mut selected, cost) = trial.choose(
                [past, future],
                [x, y],
                idx,
                predictor,
                hints[x / super::motion::STRIP],
                price,
            );
            // A strip cannot describe a turning object. When the average
            // residual exceeds four luma levels, search list 0 and use the
            // anchor displacement to infer a corresponding list 1 candidate.
            if cost > 4 * 256 {
                let mv = self
                    .search(past, planes[0], [x, y], idx, job.tools.subpixel, qp)
                    .mv[0];
                let other = colocated.map_or(predictor[1], |v| mv.minus(v[0]));
                let saved = trial.pred;
                let (candidate, revised) =
                    trial.choose([past, future], [x, y], idx, predictor, [mv, other], price);
                if revised < cost {
                    selected = candidate;
                } else {
                    trial.pred = saved;
                }
            }
            self.motion[idx] = selected[0].map(|v| [v; 4]);
            let can_skip = selected == direct && (stable || predictor == [Mv::default(); 2]);
            row[col] = selected;
            let delta = [0, 1].map(|i| selected[i].map(|v| v.minus(predictor[i])));
            let (reference, v, b_prediction) = match selected {
                [Some(a), Some(b)] => (past, a, Blend::Average(future, b)),
                [Some(a), None] => (past, a, Blend::Single),
                [None, Some(b)] => (future, b, Blend::Single),
                _ => unreachable!(),
            };
            self.meta[idx] = Meta::default();
            if quant != Some(qp) {
                self.luma = Quant::new(qp);
                self.chroma = Quant::new(Quant::chroma_qp(qp));
                quant = Some(qp);
            }
            let saved = can_skip.then(|| cabac.clone());
            let coded = w.try_bounded(usize::MAX, |writer| {
                cabac.writer(writer).b_skip(neighbours, false);
                cabac.writer(writer).b_inter(neighbours, delta);
                let result = self.macroblock(
                    writer,
                    planes,
                    idx,
                    Plan {
                        trial: &mut trial,
                        qp,
                        p_slice: false,
                        neighbours,
                        b_prediction: Some(b_prediction),
                        price: Some(price),
                        inter: Some(Prediction {
                            reference,
                            mv: [v; 4],
                            mvd: [
                                delta[0].unwrap_or_default(),
                                delta[1].unwrap_or_default(),
                                Mv::default(),
                                Mv::default(),
                            ],
                            shape: Shape::Whole,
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
                Ok(!can_skip || self.meta[idx].pattern != 0)
            })?;
            if !coded {
                cabac = saved.expect("direct predictor");
                cabac.writer(w).b_skip(neighbours, true);
                self.meta[idx].skip = true;
            } else {
                all_skip = false;
            }
            changed = self.meta[idx].pattern != 0 && qp != prior;
            if changed {
                prior = qp;
            }
            self.meta[idx].qp = prior;
        }
        cabac.writer(w).terminate(true);
        Ok(Trial::Complete { all_skip })
    }
}

impl LumaTrial {
    fn choose(
        &mut self,
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        idx: usize,
        predictor: [Mv; 2],
        hint: [Mv; 2],
        price: u32,
    ) -> (Motion, u32) {
        let mut pred = [[[0u8; 16]; 16]; 2];
        let mut vectors = [Mv::default(); 2];
        let mut best = [u32::MAX; 2];
        let mut rate = [0; 2];
        let price = price.min(12);
        let seed = refs[1].motion[idx].map(|m| m[0]).unwrap_or_default();
        for l in 0..2 {
            let r = refs[l];
            let div = if l == 0 { 2 } else { -2 };
            let candidates = [
                predictor[l],
                hint[l],
                Mv::default(),
                Mv(seed.0 / div, seed.1 / div),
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
                let cost = sad(&self.src, &pixels) + bias;
                if cost < best[l] {
                    pred[l] = pixels;
                    vectors[l] = v;
                    best[l] = cost;
                    rate[l] = bias;
                }
                if best[l] <= price * 40 {
                    break;
                }
            }
        }
        for (j, row) in self.pred.iter_mut().enumerate() {
            for (k, v) in row.iter_mut().enumerate() {
                *v = (u16::from(pred[0][j][k]) + u16::from(pred[1][j][k])).div_ceil(2) as u8;
            }
        }
        let uni = usize::from(best[1] < best[0]);
        let bi = sad(&self.src, &self.pred) + rate[0] + rate[1];
        if bi <= best[uni] {
            (vectors.map(Some), bi)
        } else {
            self.pred = pred[uni];
            let mut choice = [None; 2];
            choice[uni] = Some(vectors[uni]);
            (choice, best[uni])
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

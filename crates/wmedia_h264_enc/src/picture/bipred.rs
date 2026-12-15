//! Symmetric B_Bi_16x16 and spatial B_Skip, one active reference per list.
use super::{
    BitWriter, Coding, Error, LumaTrial, Meta, Picture, Plan, Plane, Quant, Trial, cabac, decision,
    motion::{Mv, Prediction, Shape},
};
use crate::slices::Job;

impl Picture {
    pub(crate) fn encode_b(
        &mut self,
        w: &mut BitWriter,
        planes: [Plane<'_>; 3],
        past: &Picture,
        future: &Picture,
        job: Job<'_>,
    ) -> Result<Trial, Error> {
        let cols = self.y.stride / 16;
        let mut state = Some(cabac::State::new(job.qp, true));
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
            let cabac = state.as_mut().expect("High B slice");
            if idx != 0 {
                cabac.writer(w).terminate(false);
            }
            let qp = if job.tools.variance_aq {
                self.target_qp(idx, job.qp)
            } else {
                job.qp
            };
            let price = decision::lambda(qp).max(1);
            let predictor = self.predictors(idx).0;
            trial.load(&self.y, planes[0], x, y);
            let v = trial.bidirectional([past, future], [x, y], idx, predictor, price);
            let delta = v.minus(predictor);
            self.motion[idx] = Some([v; 4]);
            self.meta[idx] = Meta::default();
            if quant != Some(qp) {
                self.luma = Quant::new(qp);
                self.chroma = Quant::new(Quant::chroma_qp(qp));
                quant = Some(qp);
            }
            // A zero spatial predictor is unchanged by the colocated
            // zero-vector rule. Other candidates need an explicit Bi mode.
            let can_skip = v == Mv::default() && predictor == v;
            let saved = can_skip.then(|| cabac.clone());
            let coded = w.try_bounded(usize::MAX, |writer| {
                cabac.writer(writer).b_skip(neighbours, false);
                cabac.writer(writer).bi(neighbours, delta);
                let result = self.macroblock(
                    writer,
                    planes,
                    idx,
                    Plan {
                        trial: &mut trial,
                        qp,
                        p_slice: false,
                        neighbours,
                        backward: Some(future),
                        price: Some(price),
                        inter: Some(Prediction {
                            reference: past,
                            mv: [v; 4],
                            mvd: [delta; 4],
                            shape: Shape::Whole,
                            skip: Mv::default(),
                            simple: false,
                            exact_luma: false,
                        }),
                        delta: qp as i8 - prior as i8,
                        previous_delta: changed,
                    },
                    Some(cabac),
                )?;
                if !matches!(result, Coding::Residual) {
                    return Err(Error::Range);
                }
                Ok(!can_skip || self.meta[idx].pattern != 0)
            })?;
            if !coded {
                *cabac = saved.expect("zero predictor");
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
        state.as_mut().unwrap().writer(w).terminate(true);
        Ok(Trial::Complete { all_skip })
    }
}

impl LumaTrial {
    fn bidirectional(
        &mut self,
        refs: [&Picture; 2],
        [x, y]: [usize; 2],
        idx: usize,
        predictor: Mv,
        price: u32,
    ) -> Mv {
        let mut best = Mv::default();
        let mut lowest = u32::MAX;
        let seed = refs[1].motion[idx]
            .map(|v| Mv(v[0].0 / 2, v[0].1 / 2))
            .unwrap_or_default();
        for (i, v) in [predictor, seed, Mv::default()].into_iter().enumerate() {
            if (i > 0 && v == predictor) || (i == 2 && v == seed) {
                continue;
            }
            let mut fwd = [[0; 16]; 16];
            let mut back = [[0; 16]; 16];
            let predict = |r: &Picture, d: Mv, dst: &mut _| {
                let rx = x as i32 * 4 + d.0;
                let ry = (y + r.y.origin) as i32 * 4 + d.1;
                if !(0..=(r.y.stride as i32 - 16) * 4).contains(&rx)
                    || !(0..=(r.y.rows as i32 - 16) * 4).contains(&ry)
                    || !r.valid_phase(ry)
                {
                    return false;
                }
                r.y.dsp
                    .luma_16x16(r.y.coded(), [rx as usize, ry as usize], dst)
                    .is_some()
            };
            if !predict(refs[0], v, &mut fwd) || !predict(refs[1], Mv(-v.0, -v.1), &mut back) {
                continue;
            }
            let mut sad = 0;
            for j in 0..16 {
                for k in 0..16 {
                    let val = (u16::from(fwd[j][k]) + u16::from(back[j][k])).div_ceil(2) as u8;
                    fwd[j][k] = val;
                    sad += u32::from(self.src[j][k].abs_diff(val));
                }
            }
            let cost = sad
                + if v == predictor {
                    0
                } else {
                    price.min(12) * 12
                };
            if cost < lowest {
                self.pred = fwd;
                best = v;
                lowest = cost;
            }
            if lowest <= price.min(12) * 40 {
                break;
            }
        }
        best
    }
}

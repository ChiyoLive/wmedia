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

pub(super) struct Decision<'a> {
    pub fast_intra: Option<super::Basis>,
    pub detailed: bool,
    pub inter_cost: u32,
    pub primary: Option<Prediction<'a>>,
    // The other prediction family when the SATD scores are close.
    pub contested: Option<Prediction<'a>>,
}

impl Picture {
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
        trial.load(&self.y, plane, x, y);
        let src = &trial.src;
        let reference = &p.reference.y;
        let coded = reference.coded();
        let score = |v: Mv, dst: &mut Luma16| {
            if trial.skip_mv == Some(v) {
                *dst = trial.skip_pred;
                return self.motion_distortion(src, dst);
            }
            let pos = [
                (x as i32 * 4 + v.0) as usize,
                ((y + reference.origin) as i32 * 4 + v.1) as usize,
            ];
            reference
                .dsp
                .luma_16x16(coded, pos, dst)
                .expect("bounded motion candidate");
            self.motion_distortion(src, dst)
        };
        let mut scratch = [[0; 16]; 16];
        // Whole-block winner, zero, skip, predictor, four hints, four local searches.
        let mut candidates = [(Mv::default(), [0; 4]); 4 + 4 + 4];
        let mut count = 1;
        let initial = if trial.mv == Some(p.mv[0]) {
            self.motion_distortion(src, &trial.pred)
        } else {
            score(p.mv[0], &mut trial.pred)
        };
        trial.mv = Some(p.mv[0]);
        candidates[0] = (p.mv[0], initial);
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
        let mut add = |v| {
            if valid(v) && !candidates[..count].iter().any(|(m, _)| *m == v) {
                candidates[count] = (v, score(v, &mut scratch));
                count += 1;
            }
        };
        add(Mv::default());
        add(p.skip);
        // search() already encoded the whole-block predictor in the MVD.
        // Save it before subsequent shapes replace the winner.
        let whole_predictor = p.mv[0].minus(p.mvd[0]);
        if self.search_policy.spatial_predictor {
            add(whole_predictor);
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
        if detailed {
            // A vector rejected for the whole block can still explain
            // one partition, even beyond the local search radius.
            if self.high {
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
                if let Some(m) = p.reference.motion[idx] {
                    add(m[0]);
                }
                add(self.hints[x / super::motion::STRIP]);
            }
            let least = *costs.iter().min().unwrap();
            let probe = costs.map(|error| {
                self.search_policy
                    .partition_probe
                    .is_none_or(|p| p.search(error, least, price))
            });
            let seed = p.mv[0];
            let (sx, sy) = ((seed.0 + 2) >> 2, (seed.1 + 2) >> 2);
            // The unrestricted path needs all three diamond moves to fit
            // the same ±16-pixel range as local_vector, including the seed.
            if probe == [true; 4]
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
                        add(reference.local_vector(src, [x, y], i, seed));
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
        let floor = if detailed && count > 1 {
            let mut minimum = costs;
            for (_, d) in &candidates[1..count] {
                for i in 0..4 {
                    minimum[i] = minimum[i].min(d[i]);
                }
            }
            minimum.into_iter().sum::<u32>()
        } else {
            0
        };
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
            if shape != Shape::Whole
                && (!detailed
                    || count == 1
                    || cost + floor + shape.starts().len() as u32 * min_vector >= best)
            {
                break;
            }
            let mut motion = [Mv::default(); 4];
            let mut delta = motion;
            for &part in shape.starts() {
                let pred = if shape == Shape::Whole {
                    whole_predictor
                } else {
                    self.partition_predictor(idx, shape, part, motion, false)
                };
                let covers = |i: usize| match shape {
                    Shape::Whole => true,
                    Shape::Horizontal => i / 2 == part / 2,
                    Shape::Vertical => i % 2 == part % 2,
                    Shape::Quads => i == part,
                };
                let (value, v) = candidates[..count]
                    .iter()
                    .map(|&(v, d)| {
                        let rate = if shape == Shape::Whole && v == p.skip {
                            0
                        } else {
                            bits(v.minus(pred))
                        };
                        let error = match shape {
                            Shape::Whole => d.into_iter().sum(),
                            Shape::Horizontal => d[part] + d[part + 1],
                            Shape::Vertical => d[part] + d[part + 2],
                            Shape::Quads => d[part],
                        };
                        (error + ((rate * price * motion_rate + 8) >> 4), v)
                    })
                    .min_by_key(|c| c.0)
                    .unwrap();
                cost += value;
                // Remaining partitions only add cost. Preserve the first
                // shape on ties, including when the last part ties.
                if cost >= best {
                    break;
                }
                for i in 0..4 {
                    if covers(i) {
                        motion[i] = v;
                        delta[i] = v.minus(pred);
                    }
                }
            }
            if cost < best {
                best = cost;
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
            && let Some(basis) = self.y.probe_intra(trial, probe, price, best)
        {
            return Decision {
                fast_intra: Some(basis),
                primary: None,
                contested: None,
                detailed: false,
                inter_cost: best,
            };
        }
        // Evaluate intra against the original inner edges before committing
        // pixels. Actual Intra4x4 prediction uses reconstructed neighbours.
        if best <= screen_price * u32::from(self.search_policy.intra_threshold) {
            return clear(p);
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
}

impl Component {
    fn local_vector(&self, src: &Luma16, [x, y]: [usize; 2], i: usize, seed: Mv) -> Mv {
        // The loaded trial already replicates cropped edges. Gather the
        // 4x4 samples once and reuse them for every integer candidate.
        let (dx, dy) = (i % 2 * 8, i / 2 * 8);
        let samples: [[u8; 4]; 4] =
            std::array::from_fn(|j| std::array::from_fn(|k| src[dy + 2 * j][dx + 2 * k]));
        let mut best = Mv((seed.0 + 2) & !3, (seed.1 + 2) & !3);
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

    fn probe_intra(
        &self,
        trial: &super::LumaTrial,
        probe: crate::tuning::IntraProbe,
        price: u32,
        inter: u32,
    ) -> Option<super::Basis> {
        let rate = price * u32::from(probe.bits);
        if rate >= inter {
            return None;
        }
        // These means estimate spatial activity only. No source samples
        // enter the bitstream as predictors.
        let mut flat = [[0u8; 16]; 16];
        for (rows, prediction) in trial
            .src
            .as_chunks::<8>()
            .0
            .iter()
            .zip(flat.as_chunks_mut::<8>().0)
        {
            for x in [0, 8] {
                let sum = rows
                    .iter()
                    .map(|row| row[x..x + 8].iter().map(|&v| u32::from(v)).sum::<u32>())
                    .sum::<u32>();
                for row in prediction.iter_mut() {
                    row[x..x + 8].fill(((sum + 32) / 64) as u8);
                }
            }
        }
        let cost = rate + self.dsp.satd_16x16(&trial.src, &flat).iter().sum::<u32>();
        (cost < inter).then(|| {
            if trial.edge_strength() < probe.edge_threshold {
                super::Basis::Intra16
            } else {
                super::Basis::Large
            }
        })
    }

    fn intra_cost(&self, src: &Luma16, [x, y]: [usize; 2], price: u32, limit: u32) -> u32 {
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
        if bound == 0 {
            return None;
        }
        let r = &older.y;
        let cols = r.stride / 16;
        let x = idx % cols * 16;
        let y = idx / cols * 16;
        let predicted = self.partition_predictor(idx, Shape::Whole, 0, [Mv::default(); 4], true);
        let a = recent.mv[0];
        let b = recent.reference.motion[idx].map_or(a, |v| v[0]);
        let candidates = [
            predicted,
            Mv::default(),
            Mv(a.0 + b.0, a.1 + b.1),
            Mv(2 * a.0, 2 * a.1),
            a,
        ];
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
            let cost = rate + self.motion_distortion(src, &dst).into_iter().sum::<u32>();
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
        let mut picture = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
        // Every neighbour can be intra, a recent reference or an older one.
        for mut code in 0..3usize.pow(6) {
            for i in 0..6 {
                let kind = code % 3;
                code /= 3;
                picture.meta[i].older = kind == 2;
                picture.motion[i] = (kind != 0).then(|| {
                    std::array::from_fn(|part| {
                        let v = (i * 4 + part) as i32;
                        Mv(v - 7, 12 - v)
                    })
                });
            }
            for i in 0..6 {
                let pred =
                    picture.partition_predictor(i, Shape::Whole, 0, [Mv::default(); 4], false);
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
        let picture = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
        let mut trial = LumaTrial::default();
        trial.src.fill([128; 16]);
        let mut policy = crate::tuning::IntraProbe::default();
        let price = 7;
        let rate = price * u32::from(policy.bits);
        assert!(picture.y.probe_intra(&trial, policy, price, rate).is_none());
        assert!(matches!(
            picture.y.probe_intra(&trial, policy, price, rate + 1),
            Some(Basis::Intra16)
        ));
        // A sharp boundary aligned to the quadrant edge has no within-cell
        // activity. Each quadrant must still get its own predictor.
        for row in &mut trial.src[..8] {
            row[..8].fill(255);
        }
        assert!(matches!(
            picture.y.probe_intra(&trial, policy, price, rate + 1),
            Some(Basis::Large)
        ));
        trial.src[3][2] = 0;
        assert!(
            picture
                .y
                .probe_intra(&trial, policy, price, rate + 1)
                .is_none()
        );
        policy.edge_threshold = 0;
        trial.src.fill([0; 16]);
        assert!(matches!(
            picture.y.probe_intra(&trial, policy, price, rate + 1),
            Some(Basis::Large)
        ));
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
        current.high = true;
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
            mvd: [zero; 4],
            shape: Shape::Whole,
            skip: zero,
            exact_luma: false,
            simple: false,
        };
        let result = current
            .decide(plane, idx, prediction, 24, &mut Default::default())
            .primary
            .unwrap();
        assert_eq!(result.shape, Shape::Horizontal);
        assert_eq!(result.mv, [pan, pan, zero, zero]);
    }

    #[test]
    fn moving_quadrants_select_each_partition_shape() {
        let size = Video {
            width: 48.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let mut reference = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
        let current = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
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
            let result = current
                .decide(
                    Plane {
                        data: &data,
                        stride: 48,
                    },
                    4,
                    p,
                    24,
                    &mut Default::default(),
                )
                .primary
                .unwrap();
            assert_eq!(result.shape, shape);
            assert_eq!(result.mv, vectors);
        }
    }
}

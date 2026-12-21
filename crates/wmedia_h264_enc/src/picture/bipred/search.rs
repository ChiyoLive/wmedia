//! Independent list search. Integer diamonds and the fractional shortlist
//! share the same source. Only the winning two predictors need full pixels
//! for comparing the forward, backward and compound modes.

use super::{LumaTrial, Motion, MotionCost, Mv, Pair, Picture, Plane, midpoint};
use crate::{
    Branch,
    picture::{
        motion::{STRIP, projected_axes},
        pyramid::Pyramid,
    },
    tuning::MotionSearch,
};
use wmedia_dsp::h264::{Plane8, Sampling};

#[derive(Default, Clone, Copy)]
struct Projection {
    distance: u32,
    pair: [Mv; 2],
}

#[derive(Default)]
pub(super) struct Search {
    pyramid: Pyramid,
    guides: [Vec<Mv>; 2],
    projected: Vec<Projection>,
}

impl super::Scratch {
    pub(crate) fn anchor_guides(
        &mut self,
        dst: &mut Picture,
        plane: Plane<'_>,
        reference: &Picture,
    ) {
        dst.guides.clear();
        if dst.search_policy.strategy == MotionSearch::Hierarchical {
            self.search.pyramid.load(plane, dst);
            self.search
                .pyramid
                .estimate(reference, &dst.hints, &mut dst.guides);
        }
    }
}

impl Search {
    pub(super) fn prepare(
        &mut self,
        dst: &Picture,
        plane: Plane<'_>,
        refs: [&Picture; 2],
        branch: Branch,
        distances: [usize; 2],
    ) {
        self.projected.clear();
        for guide in &mut self.guides {
            guide.clear();
        }
        if dst.search_policy.strategy != MotionSearch::Hierarchical {
            return;
        }
        self.pyramid.load(plane, dst);
        for (ref_pic, field) in refs.into_iter().zip(&mut self.guides) {
            self.pyramid.estimate(ref_pic, &dst.hints, field);
        }
        self.project(refs[1], branch, distances);
    }

    // Project the position of a moving region as well as its velocity.
    // At collisions prefer the 8×8 centre closest to the destination
    // macroblock centre. This is a hint, never the decoder's Direct vector.
    fn project(&mut self, future: &Picture, branch: Branch, [left, right]: [usize; 2]) {
        let cols = future.y.stride / 16;
        let rows = future.motion.len() / cols;
        self.projected
            .resize(future.motion.len(), Projection::default());
        let span = (left + right) as i32;
        let scale = |v: i32| (v * left as i32 + span / 2).div_euclid(span);
        for (idx, motion) in future.motion.iter().enumerate() {
            let Some(field) = motion else {
                continue;
            };
            if future.meta[idx].older {
                continue;
            }
            for (k, &mv) in field.iter().enumerate() {
                // For the last leaf the P displacement covers both halves.
                let full = if branch == Branch::Right {
                    midpoint(mv)[0]
                } else {
                    mv
                };
                let a = Mv(scale(full.0), scale(full.1));
                let b = a.minus(full);
                let x = (idx % cols * 64 + k % 2 * 32 + 16) as i32 - b.0;
                let y = (idx / cols * 64 + k / 2 * 32 + 16) as i32 - b.1;
                if x < 0 || y < 0 || x as usize >= cols * 64 || y as usize >= rows * 64 {
                    continue;
                }
                let cell = &mut self.projected[y as usize / 64 * cols + x as usize / 64];
                let distance = 1 + (x % 64 - 32).unsigned_abs() + (y % 64 - 32).unsigned_abs();
                if cell.distance == 0 || distance < cell.distance {
                    *cell = Projection {
                        distance,
                        pair: [a, b],
                    };
                }
            }
        }
    }

    pub(super) fn choose(
        &self,
        trial: &mut LumaTrial,
        search: BlockSearch<'_>,
        cached: Option<&Pair>,
    ) -> (Motion, u32, Pair) {
        let BlockSearch {
            refs,
            xy: [x, y],
            seed,
            rates,
            hints,
        } = search;
        let index = y / 16 * (refs[0].y.stride / 16) + x / 16;
        let source = Plane8::new(
            Plane {
                data: trial.src.as_flattened(),
                stride: 16,
            },
            16,
            16,
        )
        .unwrap();
        let precise = !self.projected.is_empty();
        let trajectory = self
            .projected
            .get(index)
            .filter(|p| p.distance != 0)
            .map(|p| p.pair);
        let mut pixels = [[[0; 16]; 16]; 2];
        let mut vectors = [Mv::default(); 2];
        let mut costs = [0; 2];
        let mut rate = [0; 2];
        let [left, right] = rates.distances.map(|v| v as i32);
        let span = left + right;
        for (l, r) in refs.into_iter().enumerate() {
            let factor = if l == 0 { left } else { -right };
            let scale = |v: i32| (v * factor + span / 2).div_euclid(span);
            let projected = Mv(scale(seed.0), scale(seed.1));
            let moved = trajectory.map_or(projected, |pair| pair[l]);
            let guide = self.guides[l]
                .get(index)
                .copied()
                .unwrap_or(hints[x / STRIP][l]);
            let list = List {
                reference: r,
                source,
                origin: [x, y + r.y.origin],
                predictor: rates.predictor[l],
                direct: rates.direct.and_then(|d| d[l]),
                price: rates.price.min(12),
            };
            let v = list.find(
                [list.predictor, moved, Mv::default(), projected, guide],
                precise,
            );
            vectors[l] = v;
            rate[l] = list.bits(v) * rates.price;
            if let Some(p) = cached
                && p.mv[l] == v
            {
                pixels[l] = p.pixels[l];
            } else {
                r.y.dsp
                    .luma_16x16(r.y.coded(), list.position(v).unwrap(), &mut pixels[l])
                    .expect("bounded B prediction");
            }
            costs[l] = rates.metric.error(&trial.src, &pixels[l]) + rate[l];
        }
        let winner = trial.combine(rates, Pair::new(vectors, pixels), costs, rate);
        // The integer and staggered searches optimize each list separately.
        // A shared trajectory can have a better compound prediction. Compare
        // its full-resolution pixels on the same metric as the final mode.
        if let Some(path) = trajectory
            && path != vectors
        {
            let saved = trial.pred;
            let alternative = trial.choose(refs, [x, y], seed, path, rates, Some(&winner.2));
            if alternative.1 < winner.1 {
                return alternative;
            }
            trial.pred = saved;
        }
        winner
    }
}

pub(super) struct BlockSearch<'a> {
    pub(super) refs: [&'a Picture; 2],
    pub(super) xy: [usize; 2],
    pub(super) seed: Mv,
    pub(super) rates: MotionCost,
    pub(super) hints: &'a [[Mv; 2]],
}

struct List<'a> {
    reference: &'a Picture,
    source: Plane8<'a>,
    origin: [usize; 2],
    predictor: Mv,
    direct: Option<Mv>,
    price: u32,
}

impl List<'_> {
    fn bits(&self, mv: Mv) -> u32 {
        let d = mv.minus(self.predictor);
        2 * ((2 * d.0.unsigned_abs() + 1).ilog2() + (2 * d.1.unsigned_abs() + 1).ilog2())
    }

    fn penalty(&self, mv: Mv) -> u32 {
        // Restore the full joint direction cost after choosing both lists.
        self.price * (self.bits(mv) + if self.direct == Some(mv) { 0 } else { 4 })
    }

    fn position(&self, mv: Mv) -> Option<[usize; 2]> {
        let r = &self.reference.y;
        let x = self.origin[0] as i32 * 4 + mv.0;
        let y = self.origin[1] as i32 * 4 + mv.1;
        ((0..=(r.stride as i32 - 16) * 4).contains(&x)
            && (0..=(r.rows as i32 - 16) * 4).contains(&y)
            && self.reference.valid_phase(y))
        .then_some([x as usize, y as usize])
    }

    fn test(&self, v: Mv, best: &mut (u32, Mv)) {
        let Some(pos) = self.position(v) else {
            return;
        };
        let penalty = self.penalty(v);
        if penalty >= best.0 {
            return;
        }
        let r = &self.reference.y;
        let score = r
            .dsp
            .luma_sad(
                self.source,
                r.coded(),
                pos,
                Sampling::Full,
                best.0 - penalty,
            )
            .unwrap()
            + penalty;
        if score < best.0 {
            *best = (score, v);
        }
    }

    fn find(&self, starts: [Mv; 5], precise: bool) -> Mv {
        let limit = self.price * if precise { 48 } else { 60 };
        let mut best = (u32::MAX, Mv::default());
        let rounded = starts.map(|Mv(x, y)| Mv((x + 2) & !3, (y + 2) & !3));
        for (i, &v) in rounded.iter().enumerate() {
            if !rounded[..i].contains(&v) {
                self.test(v, &mut best);
                if best.0 <= limit {
                    return best.1;
                }
            }
        }
        let r = &self.reference.y;
        for step in [8, 4] {
            let Mv(x, y) = best.1;
            let positions = [
                Mv(x - step, y),
                Mv(x + step, y),
                Mv(x, y - step),
                Mv(x, y + step),
            ];
            let at = self.position(best.1).unwrap().map(|v| v / 4);
            if let Some(sad) = r
                .dsp
                .diamond_costs(self.source, r.coded(), at, step as usize / 4)
            {
                for (v, s) in positions.into_iter().zip(sad) {
                    let score = u32::from(s) + self.penalty(v);
                    if score < best.0 {
                        best = (score, v);
                    }
                }
            } else {
                for v in positions {
                    self.test(v, &mut best);
                }
            }
            if best.0 <= limit {
                return best.1;
            }
        }
        let centre = best.1;
        let [x, y] = self.position(centre).unwrap().map(|v| v / 4);
        // A three-sample halo contains all thirteen staggered comparisons.
        // Follow the same path and tie order without a native batch kernel.
        if x >= 3 && y >= 3 && x + 19 <= r.stride && y + 19 <= r.rows {
            let batch = r.dsp.axial_costs(self.source, r.coded(), [x, y]);
            let [single, joint] = projected_axes(centre, |mv, i, _| {
                let sad = if let Some(values) = &batch {
                    u32::from(values[i])
                } else {
                    r.dsp
                        .luma_sad(
                            self.source,
                            r.coded(),
                            self.position(mv).unwrap(),
                            Sampling::Staggered,
                            u32::MAX,
                        )
                        .unwrap()
                };
                sad * 4 + self.penalty(mv)
            });
            if !precise {
                return joint;
            }
            if single != centre {
                self.test(single, &mut best);
            }
            if joint != single {
                self.test(joint, &mut best);
            }
        }
        if precise && best.0 > limit {
            for i in 0..2 {
                if starts[i] != rounded[i] && starts[i] != best.1 {
                    self.test(starts[i], &mut best);
                }
            }
        }
        best.1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmedia_core::Video;
    use wmedia_dsp::h264::DspFns;

    fn picture(dsp: &'static DspFns) -> Picture {
        let size = Video {
            width: 64.try_into().unwrap(),
            height: 48.try_into().unwrap(),
        };
        let mut p = Picture::new(size, dsp);
        for (i, v) in p.y.pixels.iter_mut().enumerate() {
            *v = (i * 97 + i / 11 * 19 + i * i / 291) as u8;
        }
        p.independent = true;
        p
    }

    #[test]
    fn position_and_velocity_follow_the_right_child_time_base() {
        let mut future = picture(DspFns::scalar());
        let mut s = Search::default();
        // An object at x=32 moved 32 pixels to the right over the P
        // interval. Its centre now projects one whole block to the left.
        future.motion[2] = Some([Mv(-128, 0); 4]);
        s.project(&future, Branch::Middle, [2, 2]);
        assert_eq!(s.projected[1].pair, [Mv(-64, 0), Mv(64, 0)]);
        assert_eq!(s.projected[2].distance, 0);
        s.projected.clear();
        s.project(&future, Branch::Right, [1, 1]);
        assert_eq!(s.projected[2].pair, [Mv(-32, 0), Mv(32, 0)]);
        s.projected.clear();
        future.meta[2].older = true;
        s.project(&future, Branch::Middle, [2, 2]);
        assert!(s.projected.iter().all(|p| p.distance == 0));
    }

    #[test]
    fn independent_search_agrees_on_native_and_scalar_subpixel_costs() {
        let scalar = picture(DspFns::scalar());
        let native = picture(DspFns::detect());
        for origin in [[0, 0], [16, 16], [48, 32]] {
            for phase in [[1, 3], [7, 0], [5, 5], [0, 2], [8, 8]] {
                let mut pixels = [[0u8; 16]; 16];
                let at =
                    [0, 1].map(|k| origin[k] * 4 + phase[k] - if origin[0] == 48 { 8 } else { 0 });
                scalar
                    .y
                    .dsp
                    .luma_16x16(scalar.y.coded(), at, &mut pixels)
                    .unwrap();
                let source = Plane8::new(
                    Plane {
                        data: pixels.as_flattened(),
                        stride: 16,
                    },
                    16,
                    16,
                )
                .unwrap();
                for precise in [true, false] {
                    for predictor in [Mv(1, 2), Mv(-4, -1), Mv(24, 18)] {
                        let find = |reference: &Picture| {
                            let list = List {
                                reference,
                                source,
                                origin,
                                predictor,
                                direct: Some(predictor),
                                price: 3,
                            };
                            let mv = list.find(
                                [predictor, Mv(-99, 82), Mv::default(), Mv(7, 9), Mv(4, -5)],
                                precise,
                            );
                            assert!(list.position(mv).is_some());
                            mv
                        };
                        assert_eq!(find(&scalar), find(&native));
                    }
                }
            }
        }
    }
}

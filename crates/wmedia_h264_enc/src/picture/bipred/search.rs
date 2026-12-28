//! Independent list search. Integer diamonds and the fractional shortlist
//! share the same source. Only the winning two predictors need full pixels
//! for comparing the forward, backward and compound modes.

use super::{LumaTrial, Motion, MotionCost, Mv, Pair, Picture, Plane, midpoint};
use crate::{
    Branch,
    picture::{list::List, motion::STRIP, pyramid::Pyramid},
    tuning::MotionSearch,
};
use wmedia_dsp::h264::Plane8;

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
        let strategy = dst.search_policy.strategy;
        if strategy.hierarchical() || strategy.projected() {
            self.search.pyramid.load(plane, dst);
            self.search.pyramid.estimate(
                reference,
                &dst.hints,
                &mut dst.guides,
                strategy.projected(),
            );
        }
    }
}

// The forward displacement lives in a different time interval when
// the picture is off centre. Round ties towards positive infinity.
fn opposite(mv: Mv, [left, right]: [i32; 2]) -> Mv {
    let mirror = |v: i32| (-v * right + left / 2).div_euclid(left);
    Mv(mirror(mv.0), mirror(mv.1))
}

impl Picture {
    // One stratified sample per interval, rotating the quadrant to
    // avoid favouring one side of partitioned macroblocks. Only the
    // most recent reference spans the intended display interval.
    pub(super) fn translation(&self) -> Option<Mv> {
        const MAX: usize = 63;
        let mut motion = [Mv::default(); MAX];
        let mut horizontal = [0; MAX];
        let mut vertical = [0; MAX];
        let count = self.motion.len().min(MAX);
        let mut n = 0;
        for j in 0..count {
            let i = (2 * j + 1) * self.motion.len() / (2 * count);
            if let Some(field) = self.motion[i]
                && self.meta[i].reference == 0
            {
                let mv = field[j % 4];
                motion[n] = mv;
                horizontal[n] = mv.0;
                vertical[n] = mv.1;
                n += 1;
            }
        }
        if n < 8 || n * 3 < count * 2 {
            return None;
        }
        let x = *horizontal[..n].select_nth_unstable(n / 2).1;
        let y = *vertical[..n].select_nth_unstable(n / 2).1;
        // Reserve the shortcut for travel of at least four luma samples.
        // Two thirds of all sampled locations must support the same
        // translation to within one sample on both axes.
        if x.abs() + y.abs() < 16 {
            return None;
        }
        let matches = motion[..n]
            .iter()
            .filter(|v| (v.0 - x).abs().max((v.1 - y).abs()) <= 4)
            .count();
        (matches * 3 >= count * 2).then_some(Mv(x, y))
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
        let strategy = dst.search_policy.strategy;
        if strategy.hierarchical() {
            self.pyramid.load(plane, dst);
            for (ref_pic, field) in refs.into_iter().zip(&mut self.guides) {
                self.pyramid.estimate(ref_pic, &dst.hints, field, false);
            }
        }
        if strategy.hierarchical() || strategy.projected() {
            self.project(refs[1], branch, distances);
        }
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
            if future.meta[idx].reference != 0 {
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
            translation,
            strategy,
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
            let guided = l == 1 && strategy == MotionSearch::Coupled;
            let guide = if guided {
                opposite(vectors[0], [left, right])
            } else {
                guide
            };
            // A cheap forward prediction and an independently projected
            // path must agree to within three quarter samples. Otherwise
            // the mirrored vector is only a seed for the second search.
            // A coherent pan can still have independently moving objects.
            // Require the projected trajectory to agree with both the
            // spatial predictor and the time-scaled band motion.
            let tracks = translation.is_some_and(|mv| {
                let close = |v: Mv| (v.0 - moved.0).abs() + (v.1 - moved.1).abs() <= 3;
                close(list.predictor) && close(Mv(scale(mv.0), scale(mv.1)))
            });
            let v = if tracks && list.position(moved).is_some() {
                moved
            } else if guided
                && costs[0] <= 220 * rates.price
                && (guide.0 - moved.0).abs() + (guide.1 - moved.1).abs() <= 3
                && list.position(guide).is_some()
            {
                guide
            } else {
                list.find(
                    [list.predictor, moved, Mv::default(), projected, guide],
                    strategy,
                )
            };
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
        let winner = trial.combine(rates, Pair::new(vectors, pixels, rates.mix), costs, rate);
        // The integer and staggered searches optimize each list separately.
        // A shared trajectory can have a better compound prediction. Compare
        // its full-resolution pixels on the same metric as the final mode.
        let exhaustive = rates.tuning.challengers == crate::tuning::BChallengers::One;
        if let Some(path) = trajectory
            && path != vectors
            && (exhaustive || winner.1 > rates.price * 60)
        {
            let saved = trial.pred;
            // Both lists were just searched around these positions. Unless
            // a whole-block choice is final, only price the exact path.
            let alternative = if exhaustive {
                Some(trial.choose(refs, [x, y], seed, path, rates, Some(&winner.2)))
            } else {
                trial.price_pair(refs, [x, y], path, rates, &winner.2)
            };
            if let Some(alternative) = alternative
                && alternative.1 < winner.1
            {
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
    pub(super) translation: Option<Mv>,
    pub(super) seed: Mv,
    pub(super) strategy: MotionSearch,
    pub(super) rates: MotionCost<'a>,
    pub(super) hints: &'a [[Mv; 2]],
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
    fn pan_needs_joint_support_across_the_entire_band() {
        let mut p = picture(DspFns::portable());
        assert_eq!(p.motion.len(), 12);
        let v = Mv(-16, 0);
        p.motion[..8].fill(Some([v; 4]));
        assert_eq!(p.translation(), Some(v));
        p.meta[3].reference = 1;
        assert_eq!(p.translation(), None);
        p.meta[3].reference = 0;
        p.motion[7] = Some([Mv(-20, 4); 4]);
        assert_eq!(p.translation(), Some(v));
        p.motion[7] = Some([Mv(-20, 5); 4]);
        assert_eq!(p.translation(), None);
        // Each marginal has a majority, but the outliers differ on
        // the two axes. Only six samples agree with the vector.
        p.motion[6..9].fill(Some([Mv(-28, 0); 4]));
        p.motion[9..].fill(Some([Mv(-16, 8); 4]));
        assert_eq!(p.translation(), None);
        p.motion.fill(Some([Mv(8, 7); 4]));
        assert_eq!(p.translation(), None);
    }

    #[test]
    fn position_and_velocity_follow_the_right_child_time_base() {
        let mut future = picture(DspFns::portable());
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
        future.meta[2].reference = 1;
        s.project(&future, Branch::Middle, [2, 2]);
        assert!(s.projected.iter().all(|p| p.distance == 0));
    }

    #[test]
    fn opposite_uses_the_correct_interval_and_signed_rounding() {
        assert_eq!(opposite(Mv(7, -3), [1, 1]), Mv(-7, 3));
        assert_eq!(opposite(Mv(-3, 5), [2, 1]), Mv(2, -2));
        assert_eq!(opposite(Mv(7, -3), [1, 2]), Mv(-14, 6));
    }

    #[test]
    fn independent_search_agrees_on_native_and_portable_subpixel_costs() {
        let portable = picture(DspFns::portable());
        let native = picture(DspFns::detect());
        for origin in [[0, 0], [16, 16], [48, 32]] {
            for phase in [[1, 3], [7, 0], [5, 5], [0, 2], [8, 8]] {
                let mut pixels = [[0u8; 16]; 16];
                let at =
                    [0, 1].map(|k| origin[k] * 4 + phase[k] - if origin[0] == 48 { 8 } else { 0 });
                portable
                    .y
                    .dsp
                    .luma_16x16(portable.y.coded(), at, &mut pixels)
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
                for strategy in [
                    MotionSearch::Hierarchical,
                    MotionSearch::Thorough,
                    MotionSearch::Independent,
                    MotionSearch::Coupled,
                    MotionSearch::Projected,
                ] {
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
                                strategy,
                            );
                            assert!(list.position(mv).is_some());
                            mv
                        };
                        assert_eq!(find(&portable), find(&native));
                    }
                }
            }
        }
    }
}

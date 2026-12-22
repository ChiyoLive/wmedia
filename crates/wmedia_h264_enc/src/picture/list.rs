//! Integer and fractional motion search for one reference. The same
//! search serves either B list and the older P anchor.
use super::{
    Picture,
    motion::{Mv, project},
};
use crate::tuning::MotionSearch;
use wmedia_dsp::h264::{Plane8, Sampling};

pub(super) struct List<'a> {
    pub(super) reference: &'a Picture,
    pub(super) source: Plane8<'a>,
    pub(super) origin: [usize; 2],
    pub(super) predictor: Mv,
    pub(super) direct: Option<Mv>,
    pub(super) price: u32,
}

impl List<'_> {
    pub(super) fn bits(&self, mv: Mv) -> u32 {
        let d = mv.minus(self.predictor);
        2 * ((2 * d.0.unsigned_abs() + 1).ilog2() + (2 * d.1.unsigned_abs() + 1).ilog2())
    }

    fn penalty(&self, mv: Mv) -> u32 {
        // Restore the full joint direction cost after choosing both lists.
        self.price * (self.bits(mv) + if self.direct == Some(mv) { 0 } else { 4 })
    }

    pub(super) fn position(&self, mv: Mv) -> Option<[usize; 2]> {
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

    pub(super) fn find(&self, starts: [Mv; 5], strategy: MotionSearch) -> Mv {
        let precise = strategy.hierarchical();
        let limit = self.price
            * match strategy {
                MotionSearch::Hierarchical | MotionSearch::Thorough => 48,
                MotionSearch::Projected | MotionSearch::Coupled => 52,
                _ => 60,
            };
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
        // When both independent seeds round to the same displacement,
        // go directly to the one-pixel diamond on non-reference pictures.
        let agree = strategy == MotionSearch::Coupled && rounded[0] == rounded[1];
        for step in [8, 4].into_iter().skip(usize::from(agree)) {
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
        if let Some([single, joint]) = project(r, self.source, [x, y], centre, |mv, sad| {
            sad * 4 + self.penalty(mv)
        }) {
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

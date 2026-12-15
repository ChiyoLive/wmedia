use super::{Component, Picture};
use wmedia_core::Plane;
use wmedia_dsp::h264::Block;

/// Full luma samples, converted to quarter samples only at the syntax boundary.
#[derive(Default, Copy, Clone, Debug, Eq, PartialEq)]
pub(super) struct Mv(pub i32, pub i32);

#[derive(Clone, Copy)]
pub(super) struct Prediction<'a> {
    pub reference: &'a Picture,
    pub mv: Mv,
    pub predictor: Mv,
    pub skip: Mv,
}

impl Picture {
    // H.264 §§8.4.1.1–3. Only one reference, and one partition per macroblock.
    fn predictors(&self, index: usize) -> (Mv, Mv) {
        let cols = self.y.stride / 16;
        let left = !index.is_multiple_of(cols);
        let top = index >= cols;
        let a = left.then(|| self.motion[index - 1]).flatten();
        let b = top.then(|| self.motion[index - cols]).flatten();
        let c = if !top {
            None
        } else if index % cols + 1 < cols {
            self.motion[index - cols + 1]
        } else if left {
            self.motion[index - cols - 1]
        } else {
            None
        };
        let mut candidates = [a, b, c].into_iter().flatten();
        let first = candidates.next().unwrap_or_default();
        let predictor = if candidates.next().is_none() {
            first
        } else {
            let [a, b, c] = [a, b, c].map(Option::unwrap_or_default);
            fn median(x: i32, y: i32, z: i32) -> i32 {
                x + y + z - x.min(y).min(z) - x.max(y).max(z)
            }
            Mv(median(a.0, b.0, c.0), median(a.1, b.1, c.1))
        };
        let skip = if !left || !top || a == Some(Mv::default()) || b == Some(Mv::default()) {
            Mv::default()
        } else {
            predictor
        };
        (predictor, skip)
    }

    pub(super) fn search<'a>(
        &self,
        reference: &'a Picture,
        plane: Plane<'_>,
        x: usize,
        y: usize,
        index: usize,
    ) -> Prediction<'a> {
        let (predictor, skip) = self.predictors(index);
        let r = &reference.y;
        let width = (r.width - x).min(16);
        let height = (r.height - y).min(16);
        let mut best = Mv::default();
        let mut lowest = u32::MAX;
        // Bounded diamond search. Every candidate covers a complete padded MB.
        let evaluate = |mv: Mv, best: &mut Mv, lowest: &mut u32| {
            let rx = (x as i32 + mv.0) as usize;
            let ry = (y as i32 + mv.1) as usize;
            if rx > r.stride - 16
                || ry > r.pixels.len() / r.stride - 16
                || mv.0.abs() > 16
                || mv.1.abs() > 16
            {
                return;
            }
            let mut cost = 2 * (mv.0.abs_diff(predictor.0) + mv.1.abs_diff(predictor.1));
            for j in 0..height {
                let a = (y + j) * plane.stride + x;
                let b = (ry + j) * r.stride + rx;
                cost += plane.data[a..a + width]
                    .iter()
                    .zip(&r.pixels[b..b + width])
                    .map(|(&a, &b)| u32::from(a.abs_diff(b)))
                    .sum::<u32>();
                if cost >= *lowest {
                    return;
                }
            }
            *best = mv;
            *lowest = cost;
        };
        evaluate(predictor, &mut best, &mut lowest);
        if predictor != Mv::default() {
            evaluate(Mv::default(), &mut best, &mut lowest);
        }
        for step in [4, 2, 1] {
            for _ in 0..4 {
                if lowest == 0 {
                    break;
                }
                let Mv(a, b) = best;
                for mv in [
                    Mv(a - step, b),
                    Mv(a + step, b),
                    Mv(a, b - step),
                    Mv(a, b + step),
                ] {
                    evaluate(mv, &mut best, &mut lowest);
                }
                if best == Mv(a, b) {
                    break;
                }
            }
        }
        Prediction {
            reference,
            mv: best,
            predictor,
            skip,
        }
    }
}

impl Component {
    pub(super) fn predict(&self, x: usize, y: usize, mv: Mv, chroma: bool) -> Block {
        let scale = if chroma { 2 } else { 1 };
        let (a, b) = (x as i32 * scale + mv.0, y as i32 * scale + mv.1);
        let start = (b / scale) as usize * self.stride + (a / scale) as usize;
        // Odd full-pel vectors land halfway between chroma samples.
        std::array::from_fn(|i| {
            let j = start + i / 4 * self.stride + i % 4;
            let p = |k: usize| i32::from(self.pixels[k]);
            match (a % scale, b % scale) {
                (0, 0) => p(j),
                (1, 0) => (p(j) + p(j + 1) + 1) >> 1,
                (0, 1) => (p(j) + p(j + self.stride) + 1) >> 1,
                _ => (p(j) + p(j + 1) + p(j + self.stride) + p(j + self.stride + 1) + 2) >> 2,
            }
        })
    }
}

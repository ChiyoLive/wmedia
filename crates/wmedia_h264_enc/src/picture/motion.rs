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
    pub exact_luma: bool,
}

const RANGE: i32 = 16;
// A strip is wide enough to sample a text region independently of a sidebar.
pub(super) const STRIP: usize = 256;
pub(super) const TILE: usize = 64;

impl Picture {
    // Probe sparse luma samples once per strip. The hint is only a candidate:
    // the regular full-block cost still decides each motion vector.
    pub(crate) fn prepare_motion(&mut self, plane: Plane<'_>, reference: &Self) {
        let r = &reference.y;
        self.local_hints.fill(None);
        for (i, hint) in self.hints.iter_mut().enumerate() {
            let x = i * STRIP;
            *hint = r.axis_shift(plane, x, (r.width - x).min(STRIP));
        }
    }
}

impl Component {
    // One sparse 2-D search per active tile. A 4x4 sample grid rejects
    // dissimilar offsets cheaply. Only full, visible blocks use this probe.
    fn local_shift(&self, plane: Plane<'_>, x: usize, y: usize) -> Mv {
        let samples: [(usize, u8); 16] = std::array::from_fn(|i| {
            let col = x + 2 + 4 * (i % 4);
            let row = y + 2 + 4 * (i / 4);
            (
                row * self.stride + col,
                plane.data[row * plane.stride + col],
            )
        });
        let (lo, hi) = samples
            .iter()
            .fold((255u8, 0u8), |(lo, hi), &(_, p)| (lo.min(p), hi.max(p)));
        if hi - lo < 32 {
            return Mv::default();
        }
        let mut best = Mv::default();
        let mut limit = 12 * samples.len() as u32;
        let right = (self.width - x - 16).min(RANGE as usize) as i32;
        let bottom = (self.height - y - 16).min(RANGE as usize) as i32;
        for dy in -RANGE.min(y as i32)..=bottom {
            'candidate: for dx in -RANGE.min(x as i32)..=right {
                let delta = dy as isize * self.stride as isize + dx as isize;
                let mut sad = 0;
                for &(pos, value) in &samples {
                    sad += u32::from(value.abs_diff(self.pixels[(pos as isize + delta) as usize]));
                    if sad >= limit {
                        continue 'candidate;
                    }
                }
                limit = sad;
                best = Mv(dx, dy);
                if sad == 0 {
                    return best;
                }
            }
        }
        best
    }

    fn axis_shift(&self, plane: Plane<'_>, left: usize, width: usize) -> Mv {
        let margin = RANGE as usize;
        if width < 2 * margin + 16 || self.height < 2 * margin + 16 {
            return Mv::default();
        }
        // Stagger points to avoid sampling the same part of each glyph or row.
        let mut samples = [(0usize, 0u8); 256];
        for (i, slot) in samples.iter_mut().enumerate() {
            let x =
                left + margin + ((i % 16) * 16 + (i / 16 * 7) % 16) * (width - 2 * margin) / 256;
            let y = margin + ((i / 16) * 16 + (i * 11) % 16) * (self.height - 2 * margin) / 256;
            *slot = (y * self.stride + x, plane.data[y * plane.stride + x]);
        }
        let cost = |mv: Mv, limit: u32| {
            let delta = mv.1 as isize * self.stride as isize + mv.0 as isize;
            let mut sad = 0;
            for &(pos, value) in &samples {
                sad += u32::from(value.abs_diff(self.pixels[(pos as isize + delta) as usize]));
                if sad >= limit {
                    break;
                }
            }
            sad
        };
        let zero = cost(Mv::default(), u32::MAX);
        // Quiet strips need no search. Require a substantial improvement over
        // zero motion before spending another full SAD per macroblock.
        if zero < 6 * samples.len() as u32 {
            return Mv::default();
        }
        let mut best = Mv::default();
        let mut limit = zero / 2;
        for step in 1..=RANGE {
            for mv in [Mv(0, step), Mv(0, -step), Mv(step, 0), Mv(-step, 0)] {
                let sad = cost(mv, limit);
                if sad < limit {
                    best = mv;
                    limit = sad;
                    if sad == 0 {
                        return best;
                    }
                }
            }
        }
        best
    }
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
        &mut self,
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
                || mv.0.abs() > RANGE
                || mv.1.abs() > RANGE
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
        let hint = self.hints[x / STRIP];
        if lowest != 0 && hint != Mv::default() && hint != predictor && hint != best {
            evaluate(hint, &mut best, &mut lowest);
        }
        // A moving window can be smaller than a strip and change direction.
        // First reuse nearby vectors, then probe only unresolved tiles.
        // Only revisit matches with more than 26 SAD cost units per
        // visible pixel. This keeps the extra work off quiet regions.
        let poor = 26 * (width * height) as u32;
        if lowest > poor {
            let cols = r.stride / 16;
            for candidate in [
                reference.motion[index],
                (x != 0).then(|| self.motion[index - 1]).flatten(),
                (y != 0).then(|| self.motion[index - cols]).flatten(),
            ]
            .into_iter()
            .flatten()
            {
                if candidate != Mv::default()
                    && candidate != best
                    && candidate != predictor
                    && candidate != hint
                {
                    evaluate(candidate, &mut best, &mut lowest);
                    if lowest <= poor {
                        break;
                    }
                }
            }
        }
        if lowest > poor && width == 16 && height == 16 {
            // Probe the tile interior, avoiding newly exposed window edges.
            // The location is independent of QP, so retries share this result.
            let tile = y / TILE * r.width.div_ceil(TILE) + x / TILE;
            let candidate = *self.local_hints[tile].get_or_insert_with(|| {
                let center =
                    |pos: usize, size: usize| (pos / TILE * TILE + (TILE - 16) / 2).min(size - 16);
                r.local_shift(plane, center(x, r.width), center(y, r.height))
            });
            if candidate != Mv::default()
                && candidate != best
                && candidate != predictor
                && candidate != hint
            {
                evaluate(candidate, &mut best, &mut lowest);
            }
        }
        Prediction {
            reference,
            mv: best,
            predictor,
            skip,
            exact_luma: lowest == 0 && width == 16 && height == 16,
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

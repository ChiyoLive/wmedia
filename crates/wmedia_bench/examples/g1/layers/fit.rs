//! Global translation mixture estimated from visible, time-stamped luma alone.
use crate::{PIXELS, SIZE};

pub type Velocity = (i32, i32);
type Observation<'a> = (i32, &'a [u8]);
const LIMIT: i32 = 2;
const SWEEPS: usize = 32;
const MARGIN: usize = 4;

pub fn interior() -> impl Iterator<Item = usize> {
    (MARGIN..SIZE - MARGIN).flat_map(|y| (MARGIN..SIZE - MARGIN).map(move |x| y * SIZE + x))
}

fn shift((dx, dy): Velocity, stride: usize) -> i32 {
    dy * stride as i32 + dx
}

// Three translated samples cancel the two unwanted contributions without
// estimating textures. Every lookup lies inside the fixed four-pixel margin.
pub fn cancel(previous: &[u8], older: &[u8], v: [Velocity; 2], i: usize) -> f64 {
    let [a, b] = v.map(|m| shift(m, SIZE));
    let read = |plane: &[u8], d: i32| f64::from(plane[(i as i32 - d) as usize]);
    (read(previous, a) + read(previous, b) - read(older, a + b)).clamp(0., 255.)
}

// For independent translated fields the adjacent-frame covariance at a
// displacement contains the power of the corresponding component. Use a
// common interior and center both observations. Never bridge a withheld gap.
fn motion(input: &[Observation<'_>]) -> [Velocity; 2] {
    let mut choices = Vec::new();
    for dy in -LIMIT..=LIMIT {
        for dx in -LIMIT..=LIMIT {
            let v = (dx, dy);
            let mut score = 0i64;
            for pair in input.windows(2) {
                let [(t, a), (u, b)] = pair else {
                    unreachable!()
                };
                if u - t != 1 {
                    continue;
                }
                let (mut left, mut right, mut cross) = (0i64, 0i64, 0i64);
                for i in interior() {
                    let x = i64::from(a[i]);
                    let y = i64::from(b[(i as i32 + shift(v, SIZE)) as usize]);
                    left += x;
                    right += y;
                    cross += x * y;
                }
                score += ((SIZE - 2 * MARGIN).pow(2) as i64) * cross - left * right;
            }
            choices.push((score, -(dx.abs() + dy.abs()), v));
        }
    }
    choices.sort_unstable_by(|a, b| b.cmp(a));
    [choices[0].2, choices[1].2]
}

pub struct Prediction {
    pub mean: f64,
    pub fields: [Vec<f64>; 2],
}

impl Prediction {
    pub fn sse(&self, target: &[u8]) -> f64 {
        interior()
            .map(|i| {
                let y = self.mean + self.fields[0][i] + self.fields[1][i];
                (y.clamp(0., 255.) - f64::from(target[i])).powi(2)
            })
            .sum()
    }

    pub fn weight(&self) -> Option<f64> {
        let std = |a: &[f64]| {
            let mean = interior().map(|i| a[i]).sum::<f64>() / interior().count() as f64;
            interior()
                .map(|i| (a[i] - mean).powi(2))
                .sum::<f64>()
                .sqrt()
        };
        let [a, b] = self.fields.each_ref().map(|x| std(x));
        (a + b > 0.).then(|| a / (a + b))
    }
}

// Locate each observed patch in a padded canvas registered at query time.
// Padding represents extra source sites, never a wrapped image border.
struct Grid<'a> {
    rows: Vec<([usize; 2], &'a [u8])>,
    query: Vec<usize>,
    means: [Vec<f64>; 2],
    counts: [Vec<u16>; 2],
    dc: f64,
}

impl<'a> Grid<'a> {
    fn new(input: &[Observation<'a>], query: i32, v: [Velocity; 2]) -> Self {
        let pad = input
            .iter()
            .map(|(t, _)| (query - t).unsigned_abs() as usize)
            .max()
            .unwrap()
            * LIMIT as usize;
        let stride = SIZE + 2 * pad;
        let center = (pad * (stride + 1)) as i32;
        let mut rows = Vec::new();
        let mut counts = std::array::from_fn(|_| vec![0u16; stride * stride]);
        let mut total = 0u64;
        for &(t, image) in input {
            assert_ne!(t, query);
            for (y, row) in image.as_chunks::<SIZE>().0.iter().enumerate() {
                let offsets =
                    v.map(|m| (center + (query - t) * shift(m, stride)) as usize + y * stride);
                for k in 0..2 {
                    for n in &mut counts[k][offsets[k]..offsets[k] + SIZE] {
                        *n += 1;
                    }
                }
                total += row.iter().map(|&x| u64::from(x)).sum::<u64>();
                rows.push((offsets, row.as_slice()));
            }
        }
        let query = (0..PIXELS)
            .map(|i| center as usize + i / SIZE * stride + i % SIZE)
            .collect();
        Self {
            rows,
            query,
            counts,
            means: std::array::from_fn(|_| vec![0.; stride * stride]),
            dc: total as f64 / (input.len() * PIXELS) as f64,
        }
    }

    // Conditional least squares for one field. Ignoring the other field
    // produces the independent aligned-average control.
    fn update(&mut self, k: usize, subtract: bool) {
        let [a, b] = self.means.each_mut();
        let (dst, other) = if k == 0 { (a, b) } else { (b, a) };
        dst.fill(0.);
        for &(offset, row) in &self.rows {
            let out = &mut dst[offset[k]..offset[k] + SIZE];
            let prior = &other[offset[1 - k]..offset[1 - k] + SIZE];
            for x in 0..SIZE {
                out[x] += f64::from(row[x]) - self.dc - if subtract { prior[x] } else { 0. };
            }
        }
        for (value, &count) in dst.iter_mut().zip(&self.counts[k]) {
            if count > 0 {
                *value /= f64::from(count);
            }
        }
    }

    fn read(&self) -> Prediction {
        Prediction {
            mean: self.dc,
            fields: self
                .means
                .each_ref()
                .map(|m| self.query.iter().map(|&i| m[i]).collect()),
        }
    }

    fn solve(mut self) -> Prediction {
        // The direct control and validation may have populated different fields.
        // Start with the strongest motion alone in every fit.
        self.means[1].fill(0.);
        for _ in 0..SWEEPS {
            self.update(0, true);
            self.update(1, true);
        }
        self.read()
    }
}

pub struct Fit {
    pub v: [Velocity; 2],
    pub single: Prediction,
    pub direct: Prediction,
    pub joint: Prediction,
    pub split: bool,
    pub inner: [f64; 2],
}

impl Fit {
    pub fn chosen(&self) -> &Prediction {
        if self.split {
            &self.joint
        } else {
            &self.single
        }
    }
}

pub fn estimate(observed: &[Observation<'_>], query: i32) -> Fit {
    let inner_t = query - 1;
    let inner: Vec<_> = observed
        .iter()
        .copied()
        .filter(|(t, _)| *t != inner_t)
        .collect();
    let target = observed.iter().find(|(t, _)| *t == inner_t).unwrap().1;
    let mut validation = Grid::new(&inner, inner_t, motion(&inner));
    validation.update(0, false);
    let one = validation.read().sse(target);
    let two = validation.solve().sse(target);
    let v = motion(observed);
    let mut full = Grid::new(observed, query, v);
    full.update(0, false);
    let single = full.read();
    full.update(1, false);
    let direct = full.read();
    Fit {
        v,
        single,
        direct,
        joint: full.solve(),
        // Do not split on rounding noise when prediction is already exact.
        split: one > f64::EPSILON && two <= 0.9 * one,
        inner: [one, two],
    }
}

pub fn oracle(input: &[Observation<'_>], query: i32, v: [Velocity; 2]) -> Prediction {
    Grid::new(input, query, v).solve()
}

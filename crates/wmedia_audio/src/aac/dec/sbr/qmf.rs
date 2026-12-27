//! Filter banks between samples and complex bands.
use super::{bands::BANDS, tables::WINDOW};
use crate::aac::transform::Dct4;
use std::f64::consts::PI;

/// Complex samples of all bands in one time slot.
#[derive(Clone, Copy)]
pub struct Slot {
    pub re: [f32; BANDS],
    pub im: [f32; BANDS],
}

impl Slot {
    pub const ZERO: Self = Self {
        re: [0.; BANDS],
        im: [0.; BANDS],
    };
}

/// Bands of the analysis.
pub const LOW_BANDS: usize = 32;
const TAPS: usize = 10;

// Slots that are transformed together, which is much faster.
const LANES: usize = 8;

/// Splits a signal into 32 bands.
pub struct Analysis {
    transform: Dct4,
    // The last samples before the current frame, and the frame.
    samples: Vec<f32>,
    // Every other value, from the end.
    window: [[f32; 2 * LOW_BANDS]; TAPS / 2],
    twiddles: Vec<(f32, f32)>,
}

impl Analysis {
    const HISTORY: usize = (TAPS - 1) * LOW_BANDS;

    pub fn new() -> Self {
        let twiddle = |k: usize| {
            let a = -0.75 * PI * (k as f64 + 0.5) / LOW_BANDS as f64;
            (a.cos() as f32, a.sin() as f32)
        };
        Self {
            transform: Dct4::side_by_side(LOW_BANDS, 2., LANES),
            samples: vec![0.; Self::HISTORY],
            window: std::array::from_fn(|run| {
                std::array::from_fn(|i| {
                    let at = run * 2 * LOW_BANDS + i;
                    WINDOW[2 * (TAPS * LOW_BANDS - 1 - at)]
                })
            }),
            twiddles: (0..LOW_BANDS).map(twiddle).collect(),
        }
    }

    /// Turn 32 samples into each slot.
    pub fn run(&mut self, input: &[f32], out: &mut [Slot]) {
        // Damaged data can go far beyond full scale, and energies come next.
        let sane = |v: &f32| v.clamp(-1e9, 1e9);
        self.samples.extend(input.iter().map(sane));
        let mut ranges = self.samples.windows(TAPS * LOW_BANDS).step_by(LOW_BANDS);
        for out in out.chunks_mut(LANES) {
            let mut re = [[0f32; LANES]; LOW_BANDS];
            let mut im = [[0f32; LANES]; LOW_BANDS];
            for (lane, samples) in ranges.by_ref().take(out.len()).enumerate() {
                let (samples, _) = samples.as_chunks::<{ 2 * LOW_BANDS }>();
                let ([s0, s1, s2, s3, s4], [w0, w1, w2, w3, w4]) = (samples, &self.window) else {
                    continue;
                };
                let sums: [f32; 2 * LOW_BANDS] = std::array::from_fn(|i| {
                    s0[i] * w0[i] + s1[i] * w1[i] + s2[i] * w2[i] + s3[i] * w3[i] + s4[i] * w4[i]
                });
                for n in 0..LOW_BANDS {
                    let (a, b) = (sums[2 * LOW_BANDS - 1 - n], sums[n]);
                    re[n][lane] = a - b;
                    // A sine transform is a cosine transform of the reversed
                    // input, with every other sign changed.
                    im[LOW_BANDS - 1 - n][lane] = a + b;
                }
            }
            self.transform.run_lanes(&mut re);
            self.transform.run_lanes(&mut im);
            for (k, &(c, s)) in self.twiddles.iter().enumerate() {
                let sign = if k % 2 == 0 { 1. } else { -1. };
                for ((out, a), b) in out.iter_mut().zip(re[k]).zip(im[k]) {
                    let b = b * sign;
                    out.re[k] = a * c - b * s;
                    out.im[k] = a * s + b * c;
                }
            }
        }
        self.samples.drain(..input.len());
    }
}

const SLOTS: usize = 32;
const ROW: usize = TAPS - 1 + SLOTS;

/// Joins 64 bands, or the lower 32 for half of the sample rate.
#[derive(Clone)]
pub struct Synthesis {
    transform: Dct4,
    bands: usize,
    twiddles: Vec<(f32, f32)>,
    // The transformed slots. Those of one value are next to each other, from
    // the last frame to the end of this one.
    values: Vec<[f32; ROW]>,
    // Two factors for each sample of a slot and two slots.
    windows: Vec<[[f32; 2]; TAPS / 2]>,
}

impl Synthesis {
    pub fn new(half_rate: bool) -> Self {
        let bands = if half_rate { BANDS / 2 } else { BANDS };
        // At half of the rate, the samples are the even ones of the full
        // rate. That is half a sample earlier than the transform.
        let twiddle = |k: usize| {
            let a = -PI * (k as f64 + 0.5) / (4 * bands) as f64;
            match half_rate {
                true => (a.cos() as f32, a.sin() as f32),
                false => (1., 0.),
            }
        };
        let window = |i: usize| {
            let factor = |tap: usize| WINDOW[(tap * bands + i) * (BANDS / bands)];
            std::array::from_fn(|pair| [factor(2 * pair), factor(2 * pair + 1)])
        };
        Self {
            transform: Dct4::side_by_side(bands, 1. / 64., LANES),
            bands,
            twiddles: (0..bands).map(twiddle).collect(),
            values: vec![[0.; ROW]; 2 * bands],
            windows: (0..bands).map(window).collect(),
        }
    }

    /// Turn 32 slots into samples.
    pub fn run(&mut self, slots: &[Slot], out: &mut [f32], gain: f32) {
        let n = self.bands;
        for row in &mut self.values {
            row.copy_within(SLOTS.., 0);
        }
        let blocks = slots.as_chunks::<LANES>().0.iter().enumerate();
        for (block, slots) in blocks.take(SLOTS / LANES) {
            let mut re = [[0f32; LANES]; BANDS];
            let mut im = [[0f32; LANES]; BANDS];
            for (k, &(c, s)) in self.twiddles.iter().enumerate() {
                let sign = if k % 2 == 0 { 1. } else { -1. };
                for (lane, slot) in slots.iter().enumerate() {
                    let (a, b) = (slot.re[k], slot.im[k]);
                    re[k][lane] = a * c - b * s;
                    im[k][lane] = (a * s + b * c) * sign;
                }
            }
            let (re, im) = (&mut re[..n], &mut im[..n]);
            self.transform.run_lanes(re);
            // Here the signs change in the input, so the result is reversed.
            self.transform.run_lanes(im);
            let at = TAPS - 1 + block * LANES;
            let (early, late) = self.values.split_at_mut(n);
            let rows = early.iter_mut().zip(late.iter_mut().rev());
            for ((early, late), (c, s)) in rows.zip(re.iter().zip(im.iter().rev())) {
                let difference: [f32; LANES] = std::array::from_fn(|i| s[i] - c[i]);
                let sum: [f32; LANES] = std::array::from_fn(|i| s[i] + c[i]);
                early[at..at + LANES].copy_from_slice(&difference);
                late[at..at + LANES].copy_from_slice(&sum);
            }
        }
        let (early, late) = self.values.split_at(n);
        for (i, (early, late)) in early.iter().zip(late).enumerate() {
            // The window has the start of a slot and the end of the one
            // before in turn.
            let mut sums = [0f32; SLOTS];
            for (pair, window) in self.windows[i].iter().enumerate() {
                let from = TAPS - 1 - 2 * pair;
                let early: &[f32; SLOTS] = early[from..].first_chunk().expect("all taps are there");
                let late: &[f32; SLOTS] =
                    late[from - 1..].first_chunk().expect("all taps are there");
                for l in 0..SLOTS {
                    sums[l] += early[l] * window[0] + late[l] * window[1];
                }
            }
            for (slot, sum) in out.chunks_exact_mut(n).zip(sums) {
                slot[i] = sum * gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize) -> Vec<f32> {
        let mut s = 0x2545f491u32;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                s as i32 as f32 / 65536.
            })
            .collect()
    }

    #[test]
    fn the_transforms_follow_the_standard() {
        let input = noise(320);
        let mut analysis = Analysis::new();
        let mut slots = [Slot::ZERO; 10];
        analysis.run(&input, &mut slots);
        // The last slot sees all samples.
        for k in 0..32 {
            let (mut re, mut im) = (0., 0.);
            for n in 0..64 {
                let u: f64 = (0..5)
                    .map(|j| f64::from(input[319 - n - 64 * j] * WINDOW[2 * (n + 64 * j)]))
                    .sum();
                let a = PI / 64. * (k as f64 + 0.5) * (2. * n as f64 - 0.5);
                re += 2. * u * a.cos();
                im += 2. * u * a.sin();
            }
            let slot = &slots[9];
            assert!(
                (f64::from(slot.re[k]) - re).abs() < 0.2,
                "{k} {re} {}",
                slot.re[k]
            );
            assert!(
                (f64::from(slot.im[k]) - im).abs() < 0.2,
                "{k} {im} {}",
                slot.im[k]
            );
        }
        for half_rate in [false, true] {
            let n = if half_rate { 32 } else { 64 };
            let mut slots = [Slot::ZERO; 32];
            for (i, slot) in slots.iter_mut().enumerate() {
                let values = noise(200 + i);
                slot.re[..n].copy_from_slice(&values[i..i + n]);
                slot.im[..n].copy_from_slice(&values[100 + i..100 + i + n]);
            }
            let mut synthesis = Synthesis::new(half_rate);
            let mut out = vec![0.; 32 * n];
            synthesis.run(&slots, &mut out, 1.);
            let value = |slot: &Slot, i: usize| -> f64 {
                (0..n)
                    .map(|k| {
                        let m = 2. * n as f64;
                        let offset = if half_rate { 127.5 } else { 255. };
                        let a = PI / m * (k as f64 + 0.5) * (2. * i as f64 - offset);
                        f64::from(slot.re[k]) * a.cos() - f64::from(slot.im[k]) * a.sin()
                    })
                    .sum::<f64>()
                    / 64.
            };
            for j in 0..n {
                let mut sum = 0.;
                for i in 0..5 {
                    let step = 64 / n;
                    let w = |at: usize| f64::from(WINDOW[at * step]);
                    sum += value(&slots[31 - 2 * i], j) * w(2 * n * i + j);
                    sum += value(&slots[30 - 2 * i], n + j) * w(2 * n * i + n + j);
                }
                assert!((sum - f64::from(out[31 * n + j])).abs() < 0.1, "{n} {j}");
            }
        }
    }

    #[test]
    fn sound_passes_unchanged() {
        let input = noise(3 * 1024);
        // A sine far below the end of the low band.
        let sine = |i: f64| 1000. * (i * 0.1).sin();
        let input: Vec<f32> = (0..input.len()).map(|i| sine(i as f64) as f32).collect();
        for half_rate in [false, true] {
            let (mut a, mut s) = (Analysis::new(), Synthesis::new(half_rate));
            let mut out = Vec::new();
            for input in input.as_chunks::<1024>().0 {
                let mut slots = [Slot::ZERO; 32];
                a.run(input, &mut slots);
                let mut part = vec![0.; if half_rate { 1024 } else { 2048 }];
                s.run(&slots, &mut part, 1.);
                out.extend(part);
            }
            let ratio = if half_rate { 1 } else { 2 };
            let delay = 289. * ratio as f64;
            for (i, v) in out.iter().enumerate().skip(1000) {
                let wanted = sine((i as f64 - delay) / ratio as f64);
                assert!(
                    (f64::from(*v) - wanted).abs() < 2.,
                    "{half_rate} {i} {v} {wanted}"
                );
            }
        }
    }
}

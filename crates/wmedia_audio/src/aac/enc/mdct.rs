//! Forward MDCT with the window shapes and block sequences of AAC.
//!
//! An N-point transform folds into a DCT-IV of N/2 points.
use crate::aac::transform::{Dct4, FRAME, SHORT, SHORT_START, Sequence, sine_slope};

/// All transforms of one frame. Windows are sine shaped, which is window
/// shape 0 in the bitstream.
pub struct Mdct {
    long: Dct4,
    short: Dct4,
    long_slope: Vec<f32>,
    short_slope: Vec<f32>,
    window: Vec<f32>,
}

impl Mdct {
    pub fn new() -> Self {
        Self {
            // The factor of two belongs to the definition in the standard.
            long: Dct4::new(FRAME, 2.),
            short: Dct4::new(SHORT, 2.),
            long_slope: sine_slope(FRAME),
            short_slope: sine_slope(SHORT),
            window: vec![0.; 2 * FRAME],
        }
    }

    /// Transform 2048 samples to 1024 coefficients. Eight short spectra
    /// follow one another in time order.
    pub fn run(&mut self, input: &[f32], sequence: Sequence, out: &mut [f32]) {
        let (input, out) = (&input[..2 * FRAME], &mut out[..FRAME]);
        if sequence == Sequence::Short {
            for (w, out) in out.as_chunks_mut::<SHORT>().0.iter_mut().enumerate() {
                let start = SHORT_START + w * SHORT;
                let z = &mut self.window[..2 * SHORT];
                z.copy_from_slice(&input[start..start + 2 * SHORT]);
                slope(z, &self.short_slope, &self.short_slope);
                fold(z, out);
                self.short.run(out);
            }
            return;
        }
        let z = &mut self.window[..];
        z.copy_from_slice(input);
        let pick = |short| match short {
            true => &self.short_slope[..],
            false => &self.long_slope[..],
        };
        slope(
            z,
            pick(sequence == Sequence::Stop),
            pick(sequence == Sequence::Start),
        );
        fold(z, out);
        self.long.run(out);
    }
}

// Apply a rising and a falling slope, each centred in its half.
fn slope(z: &mut [f32], rise: &[f32], fall: &[f32]) {
    let half = z.len() / 2;
    let (left, right) = z.split_at_mut(half);
    let pad = (half - rise.len()) / 2;
    left[..pad].fill(0.);
    for (v, w) in left[pad..].iter_mut().zip(rise) {
        *v *= w;
    }
    let pad = (half - fall.len()) / 2;
    right[half - pad..].fill(0.);
    for (v, w) in right[pad..].iter_mut().zip(fall.iter().rev()) {
        *v *= w;
    }
}

fn fold(z: &[f32], u: &mut [f32]) {
    let h = z.len() / 4;
    let (a, rest) = z.split_at(h);
    let (b, rest) = rest.split_at(h);
    let (c, d) = rest.split_at(h);
    let (first, second) = u.split_at_mut(h);
    for n in 0..h {
        first[n] = -c[h - 1 - n] - d[n];
        second[n] = a[n] - b[h - 1 - n];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn noise(n: usize) -> Vec<f32> {
        let mut s = 0x2545f491u32;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as i32 as f32 / 65536.
            })
            .collect()
    }

    // The decoder formula of the standard.
    fn inverse(spec: &[f32]) -> Vec<f64> {
        let n = spec.len() * 2;
        let n0 = (n as f64 / 2. + 1.) / 2.;
        (0..n)
            .map(|i| {
                let sum: f64 = spec
                    .iter()
                    .enumerate()
                    .map(|(k, &v)| {
                        let a = 2. * PI / n as f64 * (i as f64 + n0) * (k as f64 + 0.5);
                        f64::from(v) * a.cos()
                    })
                    .sum();
                sum * 2. / n as f64
            })
            .collect()
    }

    #[test]
    fn every_block_sequence_reconstructs_the_input() {
        let input = noise(6 * FRAME);
        let mut mdct = Mdct::new();
        let order = [
            Sequence::Long,
            Sequence::Start,
            Sequence::Short,
            Sequence::Stop,
            Sequence::Long,
        ];
        let mut out = vec![0f64; input.len()];
        let mut spec = vec![0.; FRAME];
        for (f, &seq) in order.iter().enumerate() {
            mdct.run(&input[f * FRAME..], seq, &mut spec);
            let base = f * FRAME;
            if seq == Sequence::Short {
                let slope = sine_slope(SHORT);
                for (w, s) in spec.chunks(SHORT).enumerate() {
                    for (i, v) in inverse(s).into_iter().enumerate() {
                        let g = slope[i.min(2 * SHORT - 1 - i)];
                        out[base + SHORT_START + w * SHORT + i] += v * f64::from(g);
                    }
                }
                continue;
            }
            // Windowing is symmetric, so reuse the encoder's own slopes.
            let mut z: Vec<f32> = inverse(&spec).iter().map(|&v| v as f32).collect();
            let pick = |short| sine_slope(if short { SHORT } else { FRAME });
            slope(
                &mut z,
                &pick(seq == Sequence::Stop),
                &pick(seq == Sequence::Start),
            );
            for (i, v) in z.into_iter().enumerate() {
                out[base + i] += f64::from(v);
            }
        }
        for i in FRAME..5 * FRAME {
            let e = (out[i] - f64::from(input[i])).abs();
            assert!(e < 0.1, "sample {i}: error {e}");
        }
    }
}

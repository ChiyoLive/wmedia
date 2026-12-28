//! Inverse MDCT, windows and overlap of the core decoder.
use crate::aac::transform::{Dct4, FRAME, SHORT, SHORT_START, Sequence, sine_slope};
use std::f64::consts::PI;

const HALF: usize = FRAME / 2;
// Samples from the first short window to the end of the last one.
const SHORT_SPAN: usize = 2 * FRAME - 2 * SHORT_START;

// Rising half of a Kaiser-Bessel derived window.
fn kaiser_slope(n: usize, alpha: f64) -> Vec<f32> {
    let bessel = |x: f64| {
        let (mut sum, mut term) = (1., 1.);
        for k in 1..50 {
            term *= (x / (2. * f64::from(k))).powi(2);
            sum += term;
        }
        sum
    };
    let mut total = 0.;
    let steps: Vec<f64> = (0..=n)
        .map(|i| {
            let x = 2. * i as f64 / n as f64 - 1.;
            total += bessel(PI * alpha * (1. - x * x).max(0.).sqrt());
            total
        })
        .collect();
    steps[..n]
        .iter()
        .map(|s| (s / total).sqrt() as f32)
        .collect()
}

// Most non-silent blocks have energy in the first few lines. Compare
// complete groups so silent channels need only one branch per group.
fn silent<const N: usize>(spectrum: &[f32; N]) -> bool {
    const { assert!(N.is_multiple_of(16)) };
    spectrum
        .as_chunks::<16>()
        .0
        .iter()
        .all(|chunk| *chunk == [0.; 16])
}

/// Turns spectra into samples. The windows have two shapes, sine and
/// Kaiser-Bessel derived.
pub struct Filterbank {
    long: Dct4,
    short: Dct4,
    // Rising slopes of a frame: full length, and short in the middle.
    slopes: [[Vec<f32>; 2]; 2],
    short_slopes: [Vec<f32>; 2],
}

impl Filterbank {
    pub fn new() -> Self {
        let short_slopes = [sine_slope(SHORT), kaiser_slope(SHORT, 6.)];
        let padded = short_slopes.each_ref().map(|slope| {
            let mut v = vec![0.; FRAME];
            v[SHORT_START..SHORT_START + SHORT].copy_from_slice(slope);
            v[SHORT_START + SHORT..].fill(1.);
            v
        });
        Self {
            long: Dct4::new(FRAME, 1. / FRAME as f64),
            short: Dct4::new(SHORT, 1. / SHORT as f64),
            slopes: [[sine_slope(FRAME), kaiser_slope(FRAME, 4.)], padded],
            short_slopes,
        }
    }

    /// Transform `spectrum` in place and add the end of the previous frame,
    /// which `overlap` holds. `shapes` are the window shapes of the previous
    /// frame and this one.
    pub fn run(
        &mut self,
        spectrum: &mut [f32; FRAME],
        sequence: Sequence,
        shapes: [usize; 2],
        overlap: &mut [f32; FRAME],
        out: &mut [f32; FRAME],
    ) {
        // A silent spectrum still has the previous window to emit.
        if silent(spectrum) {
            out.copy_from_slice(overlap);
            overlap.fill(0.);
            return;
        }
        if sequence == Sequence::Short {
            return self.run_short(spectrum, shapes, overlap, out);
        }
        self.long.run(spectrum);
        let rise = &self.slopes[usize::from(sequence == Sequence::Stop)][shapes[0]];
        let fall = &self.slopes[usize::from(sequence == Sequence::Start)][shapes[1]];
        // The transform gives half of the samples. The others repeat them
        // backwards or with the other sign.
        let (late, early) = spectrum.split_at(HALF);
        let (rise_low, rise_high) = rise.split_at(HALF);
        let (fall_low, fall_high) = fall.split_at(HALF);
        let (out_low, out_high) = out.split_at_mut(HALF);
        let (overlap_low, overlap_high) = overlap.split_at_mut(HALF);
        for (((o, v), y), w) in out_low
            .iter_mut()
            .zip(&*overlap_low)
            .zip(early)
            .zip(rise_low)
        {
            *o = v + y * w;
        }
        let pairs = out_high.iter_mut().zip(&*overlap_high);
        for (((o, v), y), w) in pairs.zip(early.iter().rev()).zip(rise_high) {
            *o = v - y * w;
        }
        let pairs = overlap_low.iter_mut().zip(late.iter().rev());
        for ((v, y), w) in pairs.zip(fall_high.iter().rev()) {
            *v = -y * w;
        }
        for ((v, y), w) in overlap_high.iter_mut().zip(late).zip(fall_low.iter().rev()) {
            *v = -y * w;
        }
    }

    fn run_short(
        &mut self,
        spectrum: &mut [f32; FRAME],
        shapes: [usize; 2],
        overlap: &mut [f32; FRAME],
        out: &mut [f32; FRAME],
    ) {
        let mut sum = [0f32; SHORT_SPAN];
        for (n, spectrum) in spectrum.as_chunks_mut::<SHORT>().0.iter_mut().enumerate() {
            if silent(spectrum) {
                continue;
            }
            self.short.run(spectrum);
            let rise = &self.short_slopes[shapes[usize::from(n > 0)]];
            let fall = &self.short_slopes[shapes[1]];
            let (late, early) = spectrum.split_at(SHORT / 2);
            let sum = &mut sum[n * SHORT..][..2 * SHORT];
            for i in 0..SHORT / 2 {
                sum[i] += early[i] * rise[i];
                sum[SHORT - 1 - i] -= early[i] * rise[SHORT - 1 - i];
                sum[3 * SHORT / 2 - 1 - i] -= late[i] * fall[SHORT / 2 + i];
                sum[3 * SHORT / 2 + i] -= late[i] * fall[SHORT / 2 - 1 - i];
            }
        }
        out.copy_from_slice(overlap);
        let (now, next) = sum.split_at(FRAME - SHORT_START);
        for (o, s) in out[SHORT_START..].iter_mut().zip(now) {
            *o += s;
        }
        overlap[..next.len()].copy_from_slice(next);
        overlap[next.len()..].fill(0.);
    }
}

#[cfg(all(test, feature = "aac_enc"))]
mod tests {
    use super::*;
    use crate::aac::enc::mdct::Mdct;

    // The definition in the standard, scaled by two over the length.
    fn inverse(spectrum: &[f32]) -> Vec<f64> {
        let n = 2 * spectrum.len();
        let n0 = (n as f64 / 2. + 1.) / 2.;
        let step = 2. * PI / n as f64;
        (0..n)
            .map(|i| {
                let terms = spectrum.iter().enumerate();
                let sum: f64 = terms
                    .map(|(k, &v)| f64::from(v) * (step * (i as f64 + n0) * (k as f64 + 0.5)).cos())
                    .sum();
                sum * 2. / n as f64
            })
            .collect()
    }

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

    #[test]
    fn silent_blocks_emit_the_previous_tail_once() {
        let mut bank = Filterbank::new();
        for sequence in [
            Sequence::Long,
            Sequence::Start,
            Sequence::Short,
            Sequence::Stop,
        ] {
            let mut spectrum = [0.; FRAME];
            let mut overlap = [0.; FRAME];
            let mut out = [0.; FRAME];
            spectrum[FRAME - 1] = 1.;
            bank.run(&mut spectrum, sequence, [0, 1], &mut overlap, &mut out);
            let tail = overlap;
            assert!(tail.iter().any(|&v| v != 0.));
            spectrum.fill(-0.);
            bank.run(&mut spectrum, sequence, [1, 0], &mut overlap, &mut out);
            assert_eq!(out, tail);
            bank.run(&mut spectrum, sequence, [0, 0], &mut overlap, &mut out);
            assert_eq!(out, [0.; FRAME]);
        }
    }

    #[test]
    fn windows_overlap_to_one() {
        for (n, alpha) in [(FRAME, 4.), (SHORT, 6.)] {
            for slope in [sine_slope(n), kaiser_slope(n, alpha)] {
                for (a, b) in slope.iter().zip(slope.iter().rev()) {
                    assert!((a * a + b * b - 1.).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn long_and_short_blocks_follow_the_definition() {
        let mut bank = Filterbank::new();
        for (sequence, length) in [(Sequence::Long, FRAME), (Sequence::Short, SHORT)] {
            let mut spectrum = [0.; FRAME];
            spectrum[..length].copy_from_slice(&noise(length));
            let wanted = inverse(&spectrum[..length]);
            let (mut overlap, mut out) = ([0.; FRAME], [0.; FRAME]);
            bank.run(&mut spectrum, sequence, [1, 0], &mut overlap, &mut out);
            let start = if length == FRAME { 0 } else { SHORT_START };
            let slopes = [
                kaiser_slope(length, if start == 0 { 4. } else { 6. }),
                sine_slope(length),
            ];
            for (i, w) in wanted.iter().enumerate() {
                let slope = if i < length {
                    slopes[0][i]
                } else {
                    slopes[1][2 * length - 1 - i]
                };
                let at = start + i;
                let got = if at < FRAME {
                    out[at]
                } else {
                    overlap[at - FRAME]
                };
                let e = f64::from(got) - w * f64::from(slope);
                assert!(e.abs() < 0.01, "{sequence:?} sample {i}: {e}");
            }
        }
    }

    #[test]
    fn it_undoes_the_transform_of_the_encoder() {
        let input = noise(8 * FRAME);
        let (mut forward, mut bank) = (Mdct::new(), Filterbank::new());
        let (mut overlap, mut out) = ([0.; FRAME], [0.; FRAME]);
        use Sequence::*;
        for (f, sequence) in [Long, Start, Short, Short, Stop, Long, Long]
            .into_iter()
            .enumerate()
        {
            let mut spectrum = [0.; FRAME];
            forward.run(&input[f * FRAME..], sequence, &mut spectrum);
            bank.run(&mut spectrum, sequence, [0, 0], &mut overlap, &mut out);
            if f > 0 {
                for (a, b) in out.iter().zip(&input[f * FRAME..]) {
                    assert!((a - b).abs() < 0.1, "frame {f}: {a} {b}");
                }
            }
        }
    }
}

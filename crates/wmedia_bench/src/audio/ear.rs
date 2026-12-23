//! Audible noise of a decoded signal, measured with an ear model.
//!
//! The model follows the FFT-based ear of ITU-R BS.1387 (PEAQ): outer ear
//! weighting, quarter-Bark bands, level-dependent spreading and forward
//! masking. It reports noise-to-mask ratios only. It is not PEAQ, has no
//! listening-test calibration, and shares no code or tables with the encoder.
use std::f64::consts::PI;

/// Noise-to-mask ratios in decibels. Lower is better, and 0 dB is about
/// where noise becomes audible.
#[derive(Clone, Debug)]
pub struct Noise {
    /// Ratio averaged over all frames and bands, dominated by bad moments.
    pub total: f64,
    /// Mean of the per-frame decibel values, which is the usual impression.
    pub typical: f64,
    /// The level that 5% of the frames exceed.
    pub worst: f64,
    /// Percentage of frames with a band more than 1.5 dB above the mask.
    pub disturbed: f64,
    /// Average ratio of each band, from 80 Hz to 18 kHz in equal Bark steps.
    pub bands: Vec<f64>,
}

struct Ear {
    size: usize,
    window: Vec<f64>,
    // Outer ear gain per bin, as an amplitude.
    weight: Vec<f64>,
    // Start of each band in fractional bins, then the end of the last.
    edges: Vec<f64>,
    centre: Vec<f64>,
    internal: Vec<f64>,
    offset: Vec<f64>,
    decay: Vec<f64>,
    normal: Vec<f64>,
    width: f64,
}

impl Ear {
    fn new(rate: f64, size: usize, width: f64) -> Self {
        let bark = |f: f64| 7. * (f / 650.).asinh();
        let hertz = |z: f64| 650. * (z / 7.).sinh();
        let bin = rate / size as f64;
        let (low, high) = (bark(80.), bark(18_000.));
        let bands = ((high - low) / width).ceil() as usize;
        let edge = |k: usize| hertz((low + k as f64 * width).min(high));
        let centre: Vec<f64> = (0..bands)
            .map(|k| hertz(low + (k as f64 + 0.5) * width))
            .collect();
        // A full-scale sine plays at 92 dB SPL.
        let level = 10f64.powf(92. / 20.) / (size as f64 / 4.);
        let mut ear = Self {
            size,
            window: (0..size)
                .map(|n| 0.5 - 0.5 * (2. * PI * n as f64 / size as f64).cos())
                .collect(),
            weight: (0..size / 2)
                .map(|k| {
                    let f = (k as f64 * bin / 1000.).max(0.01);
                    let db = -2.184 * f.powf(-0.8) + 6.5 * (-0.6 * (f - 3.3).powi(2)).exp()
                        - 1e-3 * f.powf(3.6);
                    level * 10f64.powf(db / 20.)
                })
                .collect(),
            edges: (0..=bands).map(|k| edge(k) / bin + 0.5).collect(),
            internal: centre
                .iter()
                .map(|f| 10f64.powf(0.1456 * (f / 1000.).powf(-0.8)))
                .collect(),
            offset: (0..bands)
                .map(|k| {
                    let z = k as f64 * width;
                    10f64.powf(if z <= 12. { 3. } else { 0.25 * z } / 10.)
                })
                .collect(),
            decay: centre
                .iter()
                .map(|f| {
                    let tau = 0.008 + 100. / f * (0.030 - 0.008);
                    (-(size as f64) / 2. / rate / tau).exp()
                })
                .collect(),
            normal: vec![1.; bands],
            centre,
            width,
        };
        ear.normal = ear.spread(&vec![1.; bands]);
        ear
    }

    fn magnitudes(&self, x: &[f32]) -> Vec<f64> {
        let mut re: Vec<f64> = (x.iter().zip(&self.window))
            .map(|(&x, w)| f64::from(x) * w)
            .collect();
        let mut im = vec![0.; self.size];
        fft(&mut re, &mut im);
        (re.iter().zip(&im).zip(&self.weight))
            .map(|((r, i), w)| r.hypot(*i) * w)
            .collect()
    }

    fn group(&self, power: impl Fn(usize) -> f64) -> Vec<f64> {
        self.edges
            .windows(2)
            .map(|e| {
                let mut sum = 0.;
                let mut k = e[0].floor() as usize;
                while (k as f64) < e[1] && k < self.size / 2 {
                    let share = (e[1].min(k as f64 + 1.) - e[0].max(k as f64)).max(0.);
                    sum += share * power(k);
                    k += 1;
                }
                sum.max(1e-12)
            })
            .collect()
    }

    fn spread(&self, energy: &[f64]) -> Vec<f64> {
        let mut out = vec![0.; energy.len()];
        for (j, &e) in energy.iter().enumerate() {
            let level = 10. * e.log10();
            let up = 10f64
                .powf((-24. - 230. / self.centre[j] + 0.2 * level).min(-1.) * self.width / 10.);
            let down = 10f64.powf(-2.7 * self.width);
            let slope = |r: f64, n: usize| (1. - r.powi(n as i32)) / (1. - r);
            let sum = slope(down, j + 1) + slope(up, energy.len() - j) - 1.;
            let mut v = (e / sum).powf(0.4);
            let (up, down) = (up.powf(0.4), down.powf(0.4));
            let top = v;
            for o in &mut out[j..] {
                *o += v;
                v *= up;
            }
            v = top;
            for o in out[..j].iter_mut().rev() {
                v *= down;
                *o += v;
            }
        }
        out.iter()
            .zip(&self.normal)
            .map(|(v, n)| v.powf(2.5) / n)
            .collect()
    }
}

fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let shift = usize::BITS - n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> shift;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut half = 1;
    while half < n {
        for k in 0..half {
            let (s, c) = (-PI * k as f64 / half as f64).sin_cos();
            for i in (k..n).step_by(2 * half) {
                let j = i + half;
                let (x, y) = (re[j] * c - im[j] * s, re[j] * s + im[j] * c);
                (re[j], im[j]) = (re[i] - x, im[i] - y);
                re[i] += x;
                im[i] += y;
            }
        }
        half *= 2;
    }
}

/// Compare one channel with its original. Both start at the same sample.
/// `size` is the FFT length: 2048 resolves tones, 256 resolves transients
/// such as pre-echo. Silent stretches of the original are skipped.
pub fn compare(original: &[f32], decoded: &[f32], rate: u32, size: usize) -> Noise {
    let ear = Ear::new(rate.into(), size, if size >= 1024 { 0.25 } else { 1. });
    let bands = ear.centre.len();
    let mut memory = vec![0f64; bands];
    let mut frames = Vec::new();
    let mut sums = vec![0f64; bands];
    let mut disturbed = 0;
    let n = original.len().min(decoded.len());
    for start in (0..n.saturating_sub(size - 1)).step_by(size / 2) {
        let x = &original[start..start + size];
        let a = ear.magnitudes(x);
        let b = ear.magnitudes(&decoded[start..start + size]);
        let mut energy = ear.group(|k| a[k] * a[k]);
        for (e, i) in energy.iter_mut().zip(&ear.internal) {
            *e += i;
        }
        let excitation = ear.spread(&energy);
        let noise = ear.group(|k| (a[k] - b[k]).powi(2));
        let audible = x.iter().any(|v| v.abs() > 200. / 32768.);
        let (mut sum, mut peak) = (0., 0f64);
        for k in 0..bands {
            let d = ear.decay[k];
            memory[k] = d * memory[k] + (1. - d) * excitation[k];
            let ratio = noise[k] * ear.offset[k] / excitation[k].max(memory[k]);
            sum += ratio;
            sums[k] += if audible { ratio } else { 0. };
            peak = peak.max(ratio);
        }
        if audible {
            frames.push(sum / bands as f64);
            disturbed += usize::from(peak > 10f64.powf(0.15));
        }
    }
    let count = frames.len().max(1) as f64;
    let db = |v: f64| 10. * v.max(1e-9).log10();
    frames.sort_by(f64::total_cmp);
    Noise {
        total: db(frames.iter().sum::<f64>() / count),
        typical: frames.iter().map(|&v| db(v)).sum::<f64>() / count,
        worst: frames
            .get(frames.len() * 95 / 100)
            .map_or(f64::NAN, |&v| db(v)),
        disturbed: 100. * disturbed as f64 / count,
        bands: sums.iter().map(|v| db(v / count)).collect(),
    }
}

/// Offset of `decoded` against `original` in samples, up to `limit`, from
/// the loudest second.
pub fn delay(original: &[f32], decoded: &[f32], limit: usize) -> usize {
    let span = 1 << 15;
    let energy = |i: usize| original[i..i + span].iter().map(|x| x * x).sum::<f32>();
    let last = original
        .len()
        .min(decoded.len())
        .saturating_sub(span + limit);
    let at = (0..=last)
        .step_by(span)
        .max_by(|&a, &b| energy(a).total_cmp(&energy(b)))
        .unwrap_or(0);
    let x = &original[at..(at + span).min(original.len())];
    let score = |d: usize| {
        let y = &decoded[(at + d).min(decoded.len())..];
        x.iter().zip(y).map(|(a, b)| f64::from(a * b)).sum::<f64>()
    };
    (0..=limit)
        .map(|d| (score(d), d))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(0, |v| v.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, scale: f32) -> Vec<f32> {
        let mut s = 0x2545f491u32;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as i32 as f32 / 2f32.powi(31) * scale
            })
            .collect()
    }

    #[test]
    fn masking_behaves_like_an_ear() {
        let n = 48_000;
        let tone = |f: f32| -> Vec<f32> {
            (0..n)
                .map(|i| 0.3 * (i as f32 * f * std::f32::consts::TAU / 48_000.).sin())
                .collect()
        };
        let mix = |a: &[f32], b: &[f32], g: f32| -> Vec<f32> {
            a.iter().zip(b).map(|(a, b)| a + b * g).collect()
        };
        let x = tone(1000.);
        assert!(compare(&x, &x, 48_000, 2048).total < -80.);
        // The same noise is less audible beside the tone than far from it.
        let near = compare(&x, &mix(&x, &tone(1080.), 0.02), 48_000, 2048);
        let far = compare(&x, &mix(&x, &tone(4000.), 0.02), 48_000, 2048);
        assert!(near.total + 10. < far.total, "{near:?} {far:?}");
        // Ten decibels more noise is ten decibels more ratio.
        let hiss = noise(n, 1.);
        let music = noise(n, 0.3);
        let quiet = compare(&music, &mix(&music, &hiss, 0.001), 48_000, 2048);
        let loud = compare(&music, &mix(&music, &hiss, 0.00316), 48_000, 2048);
        assert!((loud.total - quiet.total - 10.).abs() < 0.5);
    }

    #[test]
    fn short_transforms_expose_noise_before_an_attack() {
        let n = 48_000;
        let mut x = noise(n, 0.02);
        for (i, v) in x[24_000..].iter_mut().enumerate() {
            *v *= 1. + 40. * (-(i as f32) / 2000.).exp();
        }
        let hiss = noise(1000, 0.05);
        let add = |at: usize| {
            let mut y = x.clone();
            for (y, h) in y[at..].iter_mut().zip(&hiss) {
                *y += h;
            }
            compare(&x, &y, 48_000, 256).total
        };
        assert!(add(22_900) > add(24_000) + 6.);
    }

    #[test]
    fn delay_is_found() {
        let x = noise(100_000, 0.5);
        let mut y = vec![0.; 1337];
        y.extend_from_slice(&x);
        assert_eq!(delay(&x, &y, 4096), 1337);
    }
}

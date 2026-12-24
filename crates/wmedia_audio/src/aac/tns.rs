//! Temporal noise shaping: linear prediction across frequency gives the
//! quantization noise the temporal envelope of the signal.
//!
//! The spectral weighting, lag window and decision follow libxaac
//! `encoder/ixheaace_tns.c`, `ixheaace_tns_hp.c` and `ixheaace_tns_init.c`.
use super::psy::Model;
use std::f32::consts::{FRAC_PI_2, PI};

/// Longest filter used, for long windows.
pub const MAX_ORDER: usize = 12;
// Prediction gain that pays for the filter.
const THRESHOLD: f32 = 2.;

/// A quantized filter that covers all bands from `start_band`.
#[derive(Clone, Copy, Debug)]
pub struct Filter {
    /// Number of coefficients.
    pub order: usize,
    /// Signed reflection coefficient indices.
    pub index: [i8; MAX_ORDER],
    gain: f32,
}

/// Limits for one transform length.
pub struct Config {
    max_order: usize,
    /// Bits per coefficient, 3 or 4.
    pub resolution: u32,
    /// First band that is filtered.
    pub start_band: usize,
    range: std::ops::Range<usize>,
    fit: std::ops::Range<usize>,
    lag: [f32; MAX_ORDER + 1],
}

impl Config {
    pub fn new(rate: u32, short: bool, model: &Model) -> Self {
        let length = f32::from(model.offsets[model.offsets.len() - 1]);
        // Nearest band border to a frequency.
        let band = |f: f32| {
            let line = f * 2. * length / rate as f32;
            let distance = |b: &usize| (f32::from(model.offsets[*b]) - line).abs();
            (0..=model.bands)
                .min_by(|a, b| distance(a).total_cmp(&distance(b)))
                .unwrap_or(0)
        };
        let line = |b: usize| usize::from(model.offsets[b]);
        // The last band is limited by the standard at each rate.
        let (max_order, resolution, start, fit, last, time) = match short {
            false => (
                12,
                4,
                1275.,
                2500.,
                if rate == 48_000 { 40 } else { 42 },
                0.5,
            ),
            true => (5, 3, 2750., 3750., 14, 0.3),
        };
        let start_band = band(start);
        let spread = rate as f32 * time * PI / 1000. / length;
        Self {
            max_order,
            resolution,
            start_band,
            range: line(start_band)..line(model.bands.min(last)),
            fit: line(band(fit))..line(band(16_000.)),
            lag: std::array::from_fn(|i| (-0.5 * (spread * (i as f32 + 0.5)).powi(2)).exp()),
        }
    }

    fn dequantize(&self, index: i8) -> f32 {
        let half = (1 << (self.resolution - 1)) as f32;
        let steps = if index < 0 { half + 0.5 } else { half - 0.5 };
        (f32::from(index) / steps * FRAC_PI_2).sin()
    }

    fn quantize(&self, k: f32) -> i8 {
        let half = (1 << (self.resolution - 1)) as f32;
        let steps = if k < 0. { half + 0.5 } else { half - 0.5 };
        (k.asin() / FRAC_PI_2 * steps)
            .round()
            .clamp(-half, half - 1.) as i8
    }

    /// Look for a filter that is worth its bits.
    pub fn analyze(&self, model: &Model, spec: &[f32], energy: &[f32]) -> Option<Filter> {
        // Flatten the spectral envelope so loud bands do not dominate.
        let mut x = [0f32; 1024];
        let x = &mut x[..spec.len()];
        for b in 0..model.bands {
            let w = 1. / (energy[b].sqrt() + 1e-30);
            x[model.offsets[b].into()..model.offsets[b + 1].into()].fill(w);
        }
        let (a, b) = (self.fit.start, self.fit.end);
        if b < a + 2 * MAX_ORDER {
            return None;
        }
        for i in (a..b - 1).rev() {
            x[i] = (x[i] + x[i + 1]) * 0.5;
        }
        for i in a + 1..b {
            x[i] = (x[i] + x[i - 1]) * 0.5;
        }
        for i in a..b {
            x[i] *= spec[i];
        }
        let x = &x[a..b];
        let mut r = [0f32; MAX_ORDER + 1];
        for (lag, r) in r[..=self.max_order].iter_mut().enumerate() {
            let sum: f32 = correlate(&x[lag..], x);
            *r = sum * self.lag[lag];
        }
        if r[0].is_nan() || r[0] < 1e-10 {
            return None;
        }
        // A little white noise keeps the recursion stable for a perfectly
        // predictable spectrum, and the synthesis filter's gain moderate.
        r[0] *= 1.003;
        // Levinson-Durbin recursion.
        let mut index = [0i8; MAX_ORDER];
        let mut lpc = [0f32; MAX_ORDER];
        let mut error = r[0];
        for m in 0..self.max_order {
            let acc = r[m + 1] + (0..m).map(|i| lpc[i] * r[m - i]).sum::<f32>();
            let k = (-acc / error).clamp(-0.999, 0.999);
            extend(&mut lpc, m, k);
            error *= 1. - k * k;
            index[m] = self.quantize(k);
        }
        let gain = r[0] / error;
        let order = (0..self.max_order)
            .rfind(|&m| self.dequantize(index[m]).abs() > 0.1)
            .map_or(0, |m| m + 1);
        index[order..].fill(0);
        (gain > THRESHOLD && order > 0).then_some(Filter { order, index, gain })
    }

    /// Replace a spectrum by its prediction residual.
    pub fn apply(&self, filter: &Filter, spec: &mut [f32]) {
        let mut lpc = [0f32; MAX_ORDER];
        for (m, &index) in filter.index.iter().enumerate().take(filter.order) {
            extend(&mut lpc, m, self.dequantize(index));
        }
        let x = &mut spec[self.range.clone()];
        for n in (0..x.len()).rev() {
            let k = filter.order.min(n);
            let sum: f32 = (0..k).map(|i| lpc[i] * x[n - 1 - i]).sum();
            x[n] += sum;
        }
    }
}

impl Filter {
    /// Both channels of a pair benefit from one filter when they are close.
    pub fn close_to(&self, other: &Self) -> bool {
        (self.gain - other.gain).abs() < 0.03 * self.gain
    }
}

// Append reflection coefficient `m` to a direct-form filter.
fn extend(lpc: &mut [f32; MAX_ORDER], m: usize, k: f32) {
    let old = *lpc;
    for i in 0..m {
        lpc[i] += k * old[m - 1 - i];
    }
    lpc[m] = k;
}

fn correlate(a: &[f32], b: &[f32]) -> f32 {
    let mut sum = [0f32; 4];
    for (a, b) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        for i in 0..4 {
            sum[i] += a[i] * b[i];
        }
    }
    sum.iter().sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indices_match_the_decoder_table() {
        let model = Model::new(48_000, false, 18_000);
        let long = Config::new(48_000, false, &model);
        for i in -8..8i8 {
            assert_eq!(long.quantize(long.dequantize(i)), i);
        }
        assert!((long.dequantize(-8) + 0.995_734).abs() < 1e-6);
        assert!((long.dequantize(1) - 0.207_912).abs() < 1e-6);
        let model = Model::new(48_000, true, 18_000);
        let short = Config::new(48_000, true, &model);
        assert!((short.dequantize(-4) + 0.984_808).abs() < 1e-6);
        assert!((short.dequantize(3) - 0.974_928).abs() < 1e-6);
    }

    #[test]
    fn an_impulse_is_predictable_and_the_decoder_recovers_it() {
        let model = Model::new(48_000, false, 18_000);
        let config = Config::new(48_000, false, &model);
        // An impulse in time is a sinusoid across frequency.
        let spec: Vec<f32> = (0..1024).map(|k| 1000. * (k as f32 * 0.7).cos()).collect();
        let mut energy = [0.; 49];
        model.energies(&spec, &mut energy);
        let filter = config.analyze(&model, &spec, &energy).unwrap();
        assert!(filter.gain > 10.);
        let mut coded = spec.clone();
        config.apply(&filter, &mut coded);
        let range = config.range.clone();
        let sum = |x: &[f32]| x[range.clone()].iter().map(|v| v * v).sum::<f32>();
        assert!(sum(&coded) < 0.2 * sum(&spec));
        // The all-pole filter of the standard.
        let mut lpc = [0f32; MAX_ORDER];
        for (m, &index) in filter.index.iter().enumerate().take(filter.order) {
            extend(&mut lpc, m, config.dequantize(index));
        }
        for n in range.clone() {
            for i in 0..filter.order.min(n - range.start) {
                coded[n] -= lpc[i] * coded[n - 1 - i];
            }
        }
        for (a, b) in coded.iter().zip(&spec) {
            assert!((a - b).abs() < 1., "{a} {b}");
        }
    }
}

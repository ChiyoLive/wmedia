#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

use wmedia_h264_enc::{CodingTools, Entropy};

/// Cumulative tool configurations used in the P2.2 probes and soak test.
pub fn coding_tools(name: &str) -> Option<CodingTools> {
    let cabac = CodingTools {
        entropy: Entropy::Cabac,
        ..CodingTools::default()
    };
    let subpel = CodingTools {
        subpixel: true,
        ..cabac
    };
    let modes = CodingTools {
        mode_decision: true,
        ..subpel
    };
    Some(match name {
        "baseline" => CodingTools::default(),
        "cabac" => cabac,
        "subpel" => subpel,
        "modes" => modes,
        "aq" => CodingTools {
            variance_aq: true,
            ..modes
        },
        _ => return None,
    })
}

/// A rate-distortion point in any consistent positive rate unit.
#[derive(Clone, Copy, Debug)]
pub struct Point {
    /// Measured encoded rate.
    pub rate: f64,
    /// Higher is better. Apply any metric-specific transformation before interpolation.
    pub quality: f64,
}

/// Integrated log rate over the common quality interval, expressed as
/// percentage excess bitrate of candidate relative to reference. Requires
/// at least four monotone samples per curve, without extrapolation.
pub fn bd_rate(reference: &[Point], candidate: &[Point]) -> Option<f64> {
    let a = Curve::new(reference)?;
    let b = Curve::new(candidate)?;
    let lo = a.x[0].max(b.x[0]);
    let hi = a.x.last()?.min(*b.x.last()?);
    if hi <= lo {
        return None;
    }
    let delta = (b.integrate(lo, hi) - a.integrate(lo, hi)) / (hi - lo);
    let result = delta.exp_m1() * 100.;
    result.is_finite().then_some(result)
}

// Piecewise cubic Hermite interpolation with shape-preserving slopes.
struct Curve {
    x: Vec<f64>,
    y: Vec<f64>,
    m: Vec<f64>,
}

impl Curve {
    fn new(points: &[Point]) -> Option<Self> {
        let n = points.len();
        if n < 4
            || points
                .iter()
                .any(|p| !p.quality.is_finite() || !p.rate.is_finite() || p.rate <= 0.)
        {
            return None;
        }
        let mut points = points.to_vec();
        points.sort_by(|a, b| a.quality.total_cmp(&b.quality));
        if points
            .windows(2)
            .any(|w| w[0].quality >= w[1].quality || w[0].rate >= w[1].rate)
        {
            return None;
        }
        let (x, y): (Vec<_>, Vec<_>) = points.iter().map(|p| (p.quality, p.rate.ln())).unzip();
        let h: Vec<_> = x.windows(2).map(|w| w[1] - w[0]).collect();
        let slope: Vec<_> = y
            .windows(2)
            .zip(&h)
            .map(|(w, dx)| (w[1] - w[0]) / dx)
            .collect();
        let mut m = vec![0.; n];
        let endpoint = |i: usize, j: usize| {
            (((2. * h[i] + h[j]) * slope[i] - h[i] * slope[j]) / (h[i] + h[j])).max(0.)
        };
        m[0] = endpoint(0, 1);
        m[n - 1] = endpoint(n - 2, n - 3);
        for i in 1..n - 1 {
            let a = 2. * h[i] + h[i - 1];
            let b = h[i] + 2. * h[i - 1];
            m[i] = (a + b) / (a / slope[i - 1] + b / slope[i]);
        }
        Some(Self { x, y, m })
    }
    fn integrate(&self, lo: f64, hi: f64) -> f64 {
        let mut sum = 0.;
        for i in 0..self.x.len() - 1 {
            let left = self.x[i].max(lo);
            let right = self.x[i + 1].min(hi);
            if left >= right {
                continue;
            }
            let h = self.x[i + 1] - self.x[i];
            let dy = self.y[i + 1] - self.y[i];
            let b = h * self.m[i];
            let c = 3. * dy - 2. * b - h * self.m[i + 1];
            let d = b + h * self.m[i + 1] - 2. * dy;
            let primitive = |x: f64| {
                let t = (x - self.x[i]) / h;
                h * t * (self.y[i] + t * (b / 2. + t * (c / 3. + t * d / 4.)))
            };
            sum += primitive(right) - primitive(left);
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn curve(scale: f64, shift: f64) -> [Point; 4] {
        [4., 2., 1., 0.].map(|x: f64| Point {
            quality: x + shift,
            rate: scale * 2f64.powf(x),
        })
    }
    #[test]
    fn known_ratios_and_partial_overlap() {
        let r = curve(1., 0.);
        for (scale, shift, want) in [
            (1., 0., 0.),
            (1.1, 0., 10.),
            (1., 1., -50.),
            (1., -1., 100.),
        ] {
            let delta = bd_rate(&r, &curve(scale, shift)).unwrap();
            assert!((delta - want).abs() < 1e-8);
        }
    }
    #[test]
    fn incomparable_curves() {
        let r = curve(1., 0.);
        assert!(bd_rate(&r, &curve(1., 4.)).is_none());
        assert!(bd_rate(&r, &r[..3]).is_none());
        let mut bad = r;
        bad[2] = bad[1];
        assert!(bd_rate(&r, &bad).is_none());
        bad[2].rate = f64::NAN;
        assert!(bd_rate(&r, &bad).is_none());
    }
}

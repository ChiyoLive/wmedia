#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

pub mod ear;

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
    let delta = average_difference(reference, candidate, |p| (p.quality, p.rate.ln()))?;
    let result = delta.exp_m1() * 100.;
    result.is_finite().then_some(result)
}

/// BD-rates measured over exactly the same quality interval.
#[derive(Debug, Clone, Copy)]
pub struct SharedRates<const N: usize = 3> {
    /// Lower and upper endpoints in the supplied quality units.
    pub interval: [f64; 2],
    /// Percentage of the reference's quality span inside the interval.
    pub coverage_percent: f64,
    /// Rate changes in percent. The comparison function defines their order.
    pub changes: [f64; N],
}

/// Compare two builds with one control without moving the integration bounds.
/// Fit PCHIP to all original samples on each curve, then restrict the integral.
/// The same monotonicity and minimum sample requirements as [bd_rate] apply.
/// Changes are old/control, new/control and new/old.
pub fn shared_bd_rates(control: &[Point], old: &[Point], new: &[Point]) -> Option<SharedRates> {
    common_rates([control, old, new], [(0, 1), (0, 2), (1, 2)])
}

/// Measure the effect of a tool change in two encoders on one quality interval.
/// The first two changes are variant/original within each encoder, reference
/// first. The last two are candidate/reference, first before and then after
/// the change. Coverage is relative to the original reference.
pub fn tool_effect(
    reference: &[Point],
    candidate: &[Point],
    reference_variant: &[Point],
    candidate_variant: &[Point],
) -> Option<SharedRates<4>> {
    common_rates(
        [reference, candidate, reference_variant, candidate_variant],
        [(0, 2), (1, 3), (0, 1), (2, 3)],
    )
}

fn common_rates<const N: usize>(
    points: [&[Point]; N],
    pairs: [(usize, usize); N],
) -> Option<SharedRates<N>> {
    let curves = points
        .into_iter()
        .map(|rows| Curve::new(rows, |p| (p.quality, p.rate.ln())))
        .collect::<Option<Vec<_>>>()?;
    let reference = &curves.first()?.x;
    let (mut low, mut high) = (reference[0], *reference.last()?);
    for curve in &curves[1..] {
        low = low.max(curve.x[0]);
        high = high.min(*curve.x.last()?);
    }
    if high <= low {
        return None;
    }
    let width = high - low;
    let coverage_percent = 100. * (width / (reference.last()? - reference[0]));
    let areas: [f64; N] = std::array::from_fn(|i| curves[i].integrate(low, high));
    let changes = pairs.map(|(a, b)| ((areas[b] - areas[a]) / width).exp_m1() * 100.);
    (coverage_percent.is_finite() && changes.iter().all(|v| v.is_finite())).then_some(SharedRates {
        interval: [low, high],
        coverage_percent,
        changes,
    })
}

/// Mean difference in quality over the shared log-rate interval.
///
/// Positive values favour the candidate. Both curves must have at least
/// four strictly increasing points. No extrapolation is performed. Supply
/// the same quality scale on both sides, such as PSNR or SSIM in dB.
pub fn bd_quality(reference: &[Point], candidate: &[Point]) -> Option<f64> {
    average_difference(reference, candidate, |p| (p.rate.ln(), p.quality))
}

fn average_difference(
    reference: &[Point],
    candidate: &[Point],
    axes: fn(&Point) -> (f64, f64),
) -> Option<f64> {
    let a = Curve::new(reference, axes)?;
    let b = Curve::new(candidate, axes)?;
    let lo = a.x[0].max(b.x[0]);
    let hi = a.x.last()?.min(*b.x.last()?);
    if hi <= lo {
        return None;
    }
    let delta = (b.integrate(lo, hi) - a.integrate(lo, hi)) / (hi - lo);
    delta.is_finite().then_some(delta)
}

// Piecewise cubic Hermite interpolation with shape-preserving slopes.
struct Curve {
    x: Vec<f64>,
    y: Vec<f64>,
    m: Vec<f64>,
}

impl Curve {
    fn new(points: &[Point], axes: fn(&Point) -> (f64, f64)) -> Option<Self> {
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
        let (x, y): (Vec<_>, Vec<_>) = points.iter().map(axes).unzip();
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
    fn shared_quality_uses_one_interval_and_multiplicative_rates() {
        let reference = curve(1., 0.);
        let old = curve(3., 1.);
        let new = curve(0.6, -1.);
        let result = shared_bd_rates(&reference, &old, &new).unwrap();
        assert_eq!(result.interval, [1., 3.]);
        assert_eq!(result.coverage_percent, 50.);
        for (actual, expected) in result.changes.into_iter().zip([50., 20., -20.]) {
            assert!((actual - expected).abs() < 1e-8);
        }
        let mut nonlinear = reference;
        nonlinear[1].rate *= 1.3;
        let same = shared_bd_rates(&reference, &reference, &nonlinear).unwrap();
        assert_eq!(same.coverage_percent, 100.);
        assert_eq!(same.changes[0], 0.);
        assert_eq!(same.changes[1], bd_rate(&reference, &nonlinear).unwrap());
        assert_eq!(same.changes[1], same.changes[2]);
    }

    #[test]
    fn tool_effect_compares_both_encoders_on_the_four_way_intersection() {
        let reference = curve(1., 0.);
        let candidate = curve(3., 1.);
        let control_variant = curve(0.625, -1.);
        let candidate_variant = curve(6.6, 2.);
        let result =
            tool_effect(&reference, &candidate, &control_variant, &candidate_variant).unwrap();
        assert_eq!(result.interval, [2., 3.]);
        assert_eq!(result.coverage_percent, 25.);
        for (actual, expected) in result.changes.into_iter().zip([25., 10., 50., 32.]) {
            assert!((actual - expected).abs() < 1e-8);
        }
        // Both within-encoder comparisons have support but all four
        // curves share only the endpoint at quality three.
        let last = curve(6., 3.);
        assert!(bd_rate(&reference, &control_variant).is_some());
        assert!(bd_rate(&candidate, &last).is_some());
        assert!(tool_effect(&reference, &candidate, &control_variant, &last).is_none());
        assert!(tool_effect(&reference, &candidate, &control_variant, &last[..3]).is_none());
    }

    #[test]
    fn shared_quality_rejects_disjoint_candidates_and_bad_controls() {
        let r = curve(1., 0.);
        let a = curve(1., -2.);
        let b = curve(1., 2.);
        assert!(bd_rate(&r, &a).is_some() && bd_rate(&r, &b).is_some());
        assert!(shared_bd_rates(&r, &a, &b).is_none());
        assert!(shared_bd_rates(&r, &a[..3], &r).is_none());
        let mut duplicate = r;
        duplicate[1] = duplicate[2];
        assert!(shared_bd_rates(&duplicate, &a, &r).is_none());
        assert!(shared_bd_rates(&r, &a, &duplicate).is_none());
    }

    #[test]
    fn quality_delta_uses_only_common_measured_rates() {
        // Both curves are affine in log rate. They need not share
        // sample points, endpoints, or even the same quality interval.
        let r = curve(1., 0.);
        for (scale, shift, expected) in [
            (1., 0., 0.),
            (1., 5., 5.),
            (2., 0., -1.),
            (0.5, -0.25, 0.75),
        ] {
            let c = curve(scale, shift);
            assert!((bd_quality(&r, &c).unwrap() - expected).abs() < 1e-8);
            assert!((bd_quality(&c, &r).unwrap() + expected).abs() < 1e-8);
        }
        assert!(bd_quality(&r, &curve(16., 0.)).is_none());
        assert!(bd_quality(&r, &curve(17., 0.)).is_none());
        assert!(bd_quality(&r, &r[..3]).is_none());
        let mut invalid = r;
        invalid[1].rate = invalid[2].rate;
        assert!(bd_quality(&r, &invalid).is_none());
        invalid[1].rate = 0.;
        assert!(bd_quality(&r, &invalid).is_none());
        invalid = r;
        invalid[1].quality = f64::INFINITY;
        assert!(bd_quality(&r, &invalid).is_none());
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

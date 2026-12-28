use super::portable;
use fearless_simd::{Level, dispatch};

/// Set `out[k]` to the inner product of `x` and `y[k..k + x.len()]`.
/// Each lag accumulates in sample order with separate multiplication and addition.
///
/// # Panics
/// If both `x` and `out` are nonempty and `y` has fewer than
/// `x.len() + out.len() - 1` samples.
pub fn pitch_xcorr(x: &[f32], y: &[f32], out: &mut [f32]) {
    run(Level::new(), x, y, out)
}

pub(super) fn run(level: Level, x: &[f32], y: &[f32], out: &mut [f32]) {
    if x.is_empty() || out.is_empty() {
        out.fill(0.0);
        return;
    }
    assert!(y.len() >= x.len() + out.len() - 1);
    dispatch!(level, simd => portable::correlate(simd, x, y, out));
}

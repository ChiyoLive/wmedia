//! Cross-correlations for Opus pitch search and linear prediction.
use fearless_simd::{Level, Simd, SimdBase, dispatch, f32x4, f32x8, f32x16};

/// Set `out[k]` to the inner product of `x` and `y[k..k + x.len()]`.
/// Each lag accumulates in sample order with separate multiplication and addition.
///
/// # Panics
/// If both `x` and `out` are nonempty and `y` has fewer than
/// `x.len() + out.len() - 1` samples.
pub fn pitch_xcorr(x: &[f32], y: &[f32], out: &mut [f32]) {
    let level = Level::new();
    if level.is_fallback() || x.is_empty() || out.len() < 4 {
        return pitch_xcorr_scalar(x, y, out);
    }
    assert!(y.len() >= x.len() + out.len() - 1);
    dispatch!(level, simd => correlate(simd, x, y, out));
}

/// Portable reference for [`pitch_xcorr`] with the same slice requirements.
pub fn pitch_xcorr_scalar(x: &[f32], y: &[f32], out: &mut [f32]) {
    if x.is_empty() || out.is_empty() {
        out.fill(0.0);
        return;
    }
    assert!(y.len() >= x.len() + out.len() - 1);
    // Keep several independent sums in flight even on targets without SIMD.
    let first = scalar_blocks::<16>(x, y, out, 0);
    let first = scalar_blocks::<8>(x, y, out, first);
    let first = scalar_blocks::<4>(x, y, out, first);
    scalar_blocks::<1>(x, y, out, first);
}

#[inline(always)]
fn scalar_blocks<const N: usize>(x: &[f32], y: &[f32], out: &mut [f32], mut first: usize) -> usize {
    for dst in out[first..].as_chunks_mut::<N>().0 {
        let mut sums = [0.0; N];
        for (&a, row) in x.iter().zip(y[first..].array_windows::<N>()) {
            for (sum, &b) in sums.iter_mut().zip(row) {
                *sum += a * b;
            }
        }
        *dst = sums;
        first += N;
    }
    first
}

#[inline(always)]
fn correlate<S: Simd>(simd: S, x: &[f32], y: &[f32], out: &mut [f32]) {
    let (blocks, rest) = out.as_chunks_mut::<32>();
    for (i, dst) in blocks.iter_mut().enumerate() {
        pair::<_, f32x16<S>>(simd, x, &y[i * 32..], dst);
    }
    let y = &y[blocks.len() * 32..];
    match rest.len() {
        0..=3 => {
            scalar_blocks::<1>(x, y, rest, 0);
        }
        4..=8 => pair::<_, f32x4<S>>(simd, x, y, rest),
        9..=16 => pair::<_, f32x8<S>>(simd, x, y, rest),
        _ => pair::<_, f32x16<S>>(simd, x, y, rest),
    }
}

// Cover both ends of a block in one pass. For five lags the vectors cover
// 0..4 and 1..5. They agree on the overlap and never read past the last lag.
#[inline(always)]
fn pair<S: Simd, V: SimdBase<S, Element = f32>>(simd: S, x: &[f32], y: &[f32], out: &mut [f32]) {
    let offset = out.len() - V::LEN;
    let left = y.windows(V::LEN);
    let right = y[offset..].windows(V::LEN);
    let mut lo = V::splat(simd, 0.0);
    let mut hi = lo;
    for (&a, (l, r)) in x.iter().zip(left.zip(right)) {
        lo += V::from_slice(simd, l) * a;
        hi += V::from_slice(simd, r) * a;
    }
    lo.store_slice(&mut out[..V::LEN]);
    hi.store_slice(&mut out[offset..]);
}

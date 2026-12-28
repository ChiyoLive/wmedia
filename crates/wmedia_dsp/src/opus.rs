//! Cross-correlations for Opus pitch search and linear prediction.
use fearless_simd::{Level, Simd, SimdBase, dispatch, f32x4, f32x8, f32x16};

/// Set `out[k]` to the inner product of `x` and `y[k..k + x.len()]`.
/// Each lag accumulates in sample order with separate multiplication and addition.
///
/// # Panics
/// If both `x` and `out` are nonempty and `y` has fewer than
/// `x.len() + out.len() - 1` samples.
pub fn pitch_xcorr(x: &[f32], y: &[f32], out: &mut [f32]) {
    run(Level::new(), x, y, out)
}

fn run(level: Level, x: &[f32], y: &[f32], out: &mut [f32]) {
    if x.is_empty() || out.is_empty() {
        out.fill(0.0);
        return;
    }
    assert!(y.len() >= x.len() + out.len() - 1);
    dispatch!(level, simd => correlate(simd, x, y, out));
}

#[inline(always)]
fn correlate<S: Simd>(simd: S, x: &[f32], y: &[f32], out: &mut [f32]) {
    let (blocks, rest) = out.as_chunks_mut::<32>();
    for (i, dst) in blocks.iter_mut().enumerate() {
        pair::<_, f32x16<S>>(simd, x, &y[i * 32..], dst);
    }
    let y = &y[blocks.len() * 32..];
    match rest.len() {
        0 => (),
        1..=3 => {
            for (lag, value) in rest.iter_mut().enumerate() {
                *value = x
                    .iter()
                    .zip(&y[lag..])
                    .fold(0., |sum, (&a, &b)| sum + a * b);
            }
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn fallback_matches_detection_including_partial_vectors() {
        let y: Vec<_> = (0..320).map(|i| (i as f32 * 1.37).sin()).collect();
        for n in 1..=128 {
            for lags in 1..=96 {
                let x = &y[..n];
                let y = &y[..n + lags - 1];
                let mut base = [0.; 96];
                let mut fallback = [0.; 96];
                pitch_xcorr(x, y, &mut base[..lags]);
                run(Level::fallback(), x, y, &mut fallback[..lags]);
                assert_eq!(base.map(f32::to_bits), fallback.map(f32::to_bits));
            }
        }
    }
}

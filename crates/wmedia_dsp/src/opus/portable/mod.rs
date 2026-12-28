pub(super) mod analysis;
pub(super) mod bands;
pub(super) mod fft;
pub(super) mod fixed;
pub(super) mod mdct;
pub(super) mod pcm;
pub(super) mod pitch;
pub(super) mod silk;

use fearless_simd::{Simd, SimdBase, f32x4, f32x8, f32x16};

#[inline(always)]
pub(super) fn correlate<S: Simd>(simd: S, x: &[f32], y: &[f32], out: &mut [f32]) {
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

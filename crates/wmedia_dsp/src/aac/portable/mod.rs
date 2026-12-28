use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, prelude::*};

mod filterbank;
mod spectrum;
pub use filterbank::*;
pub use spectrum::*;

/// Convert normalized input to the encoder's 16-bit scale. Non-finite
/// values saturate, except NaNs which become silence.
pub fn append_pcm(dst: &mut Vec<f32>, src: &[f32]) {
    let s = baseline();
    dst.reserve(src.len());
    let (blocks, tail) = src.as_chunks::<4>();
    for x in blocks {
        let v = V::from_slice(s, x);
        let v = v.simd_eq(v).select(v, V::splat(s, 0.));
        dst.extend_from_slice(&(v.clamp(-8., 8.) * 32768.).to_array());
    }
    dst.extend(tail.iter().map(|x| {
        if x.is_nan() {
            0.
        } else {
            x.clamp(-8., 8.) * 32768.
        }
    }));
}

/// Limit a pre-echo threshold with the preceding window, and save this
/// window's original values for the next call. Slices have the same length.
pub fn limit_pre_echo(now: &mut [f32], previous: &mut [f32]) {
    assert_eq!(now.len(), previous.len());
    let s = baseline();
    let (x, xt) = now.as_chunks_mut::<4>();
    let (p, pt) = previous.as_chunks_mut::<4>();
    for (x, p) in x.iter_mut().zip(p) {
        let v = V::from_slice(s, x);
        let limit = V::from_slice(s, p) * 2.;
        v.min(limit).max(v * 0.03).store_slice(x);
        v.store_slice(p);
    }
    for (x, p) in xt.iter_mut().zip(pt) {
        let v = *x;
        *x = v.min(2. * *p).max(0.03 * v);
        *p = v;
    }
}

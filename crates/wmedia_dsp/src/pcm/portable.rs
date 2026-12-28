use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, i32x4 as I, prelude::*};

#[inline]
pub(super) fn integers<const N: usize>(
    bytes: &[u8],
    gain: f32,
    read: impl Fn([u8; N]) -> i32,
) -> Vec<f32> {
    let s = baseline();
    let samples = bytes.as_chunks::<N>().0;
    let mut dst = Vec::with_capacity(samples.len());
    let (chunks, tail) = samples.as_chunks::<4>();
    for x in chunks {
        let values = I::from_fn(s, |i| read(x[i]));
        dst.extend_from_slice(&(V::float_from(values) * gain).to_array());
    }
    dst.extend(tail.iter().map(|&x| read(x) as f32 * gain));
    dst
}

pub(super) fn floats(bytes: &[u8]) -> Option<Vec<f32>> {
    let s = baseline();
    let samples = bytes.as_chunks::<4>().0;
    let mut dst = Vec::with_capacity(samples.len());
    let (chunks, tail) = samples.as_chunks::<4>();
    for x in chunks {
        let v = V::from_fn(s, |i| f32::from_le_bytes(x[i]));
        if !v.abs().simd_le(f32::MAX).all_true() {
            return None;
        }
        dst.extend_from_slice(&v.to_array());
    }
    for &x in tail {
        let v = f32::from_le_bytes(x);
        if !v.is_finite() {
            return None;
        }
        dst.push(v);
    }
    Some(dst)
}

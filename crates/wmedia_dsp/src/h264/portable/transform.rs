use super::*;

pub(super) use crate::vectors::transpose;

#[inline(always)]
fn passes<S: Simd>(s: S, block: Block, pass: impl Fn([V<S>; 4]) -> [V<S>; 4]) -> [V<S>; 4] {
    pass(transpose(pass(s.load_four_interleaved_i32x4(&block))))
}

#[inline(always)]
fn flatten<S: Simd>(v: [V<S>; 4]) -> Block {
    let mut out = [0; 16];
    for (row, value) in out.as_chunks_mut::<4>().0.iter_mut().zip(v) {
        value.store_slice(row);
    }
    out
}

/// Sum of absolute 4×4 Hadamard coefficients, normalized by two.
#[inline]
pub fn satd(residual: Block) -> u32 {
    let [a, b, c, d] = passes(baseline(), residual, |[a, b, c, d]| {
        let (s, t, u, v) = (a + b, c + d, a - b, c - d);
        [s + t, u + v, s - t, u - v]
    });
    (a.abs() + b.abs() + c.abs() + d.abs()).reduce_sum() as u32 / 2
}

/// Unnormalized 2×2 chroma DC Hadamard, in raster order.
#[inline]
pub fn hadamard([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d]
}

/// Inverse 4:2:0 chroma DC transform. The supplied factor includes the
/// QP multiplier. The final shift truncates toward negative infinity,
/// unlike the rounded shift used for the luma DC grid.
#[inline]
pub fn inverse_chroma_dc(levels: [i32; 4], factor: i32, shift: u32) -> [i32; 4] {
    assert!(shift < 32);
    ((V::load_array(baseline(), hadamard(levels)) * factor) >> shift).to_array()
}

/// Unnormalized 4×4 luma DC transform in raster order (H.264 §8.5.10).
/// Applying it twice multiplies each input by sixteen.
#[inline]
pub fn hadamard4(block: Block) -> Block {
    flatten(passes(baseline(), block, |[a, b, c, d]| {
        let (s, t, u, v) = (a + b, a - b, c + d, c - d);
        [s + u, s - u, t - v, t + v]
    }))
}

/// Forward core transform for 8-bit pixel differences in -255..=255.
#[inline]
pub fn forward(b: Block) -> Block {
    flatten(passes(baseline(), b, |[a, b, c, d]| {
        let (s, t, u, v) = (a + d, b + c, b - c, a - d);
        [s + t, v + v + u, s - t, v - u - u]
    }))
}

#[inline(always)]
pub(super) fn inverse_axis<T>([a, b, c, d]: [T; 4]) -> [T; 4]
where
    T: Copy
        + std::ops::Add<Output = T>
        + std::ops::Sub<Output = T>
        + std::ops::Shr<u32, Output = T>,
{
    let (s, t, u, v) = (a + c, a - c, (b >> 1) - d, b + (d >> 1));
    [s + v, t + u, t - u, s - v]
}

/// Reconstruct residuals from scaled coefficients per H.264 §8.5.
/// Input is restricted to valid dequantized 8-bit residual blocks.
#[inline]
pub fn inverse(b: Block) -> Block {
    flatten(passes(baseline(), b, inverse_axis).map(|v| (v + 32) >> 6))
}

/// 4×4 inverse before the final rounding shift, in 1/64 residual units.
/// The input restrictions are the same as for [`inverse`].
#[inline]
pub fn inverse_unrounded(b: Block) -> Block {
    flatten(passes(baseline(), b, inverse_axis))
}

#[test]
fn satd_flat_and_impulse() {
    assert_eq!(satd([3; 16]), 24);
    let mut b = [0; 16];
    b[7] = -7;
    assert_eq!(satd(b), 56);
}

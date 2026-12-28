use crate::pixel::types::{U, WIDTH};
use fearless_simd::prelude::*;

#[inline(always)]
pub(in crate::pixel) fn interleave<S: Simd>(s: S, u: &[u8], v: &[u8], uv: &mut [u8]) {
    for ((a, b), dst) in u
        .as_chunks::<WIDTH>()
        .0
        .iter()
        .zip(v.as_chunks::<WIDTH>().0)
        .zip(uv.as_chunks_mut::<{ 2 * WIDTH }>().0)
    {
        let (lo, hi) = U::from_slice(s, a).interleave(U::from_slice(s, b));
        lo.store_slice(&mut dst[..WIDTH]);
        hi.store_slice(&mut dst[WIDTH..]);
    }
}

#[inline(always)]
pub(in crate::pixel) fn deinterleave<S: Simd>(s: S, uv: &[u8], u: &mut [u8], v: &mut [u8]) {
    for ((a, b), src) in u
        .as_chunks_mut::<WIDTH>()
        .0
        .iter_mut()
        .zip(v.as_chunks_mut::<WIDTH>().0)
        .zip(uv.as_chunks::<{ 2 * WIDTH }>().0)
    {
        let (lo, hi) =
            U::from_slice(s, &src[..WIDTH]).deinterleave(U::from_slice(s, &src[WIDTH..]));
        lo.store_slice(a);
        hi.store_slice(b);
    }
}

/// Swap red and blue in a complete row of RGBA or BGRA pixels, preserving
/// hidden colors and alpha exactly.
#[inline(always)]
pub fn swap_rb<S: Simd>(s: S, src: &[u8], dst: &mut [u8]) {
    assert_eq!(src.len(), dst.len());
    assert!(src.len().is_multiple_of(4));
    let (src, tail) = src.as_chunks::<WIDTH>();
    let (dst, rest) = dst.as_chunks_mut::<WIDTH>();
    const SWAP: [u8; 16] = [2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15];
    let swap = U::from_fn(s, |i| SWAP[i % 16]);
    for (a, b) in src.iter().zip(dst) {
        U::from_slice(s, a)
            .swizzle_dyn_within_blocks(swap)
            .store_slice(b);
    }
    for (&[r, g, b, a], pixel) in tail
        .as_chunks::<4>()
        .0
        .iter()
        .zip(rest.as_chunks_mut::<4>().0)
    {
        *pixel = [b, g, r, a];
    }
}

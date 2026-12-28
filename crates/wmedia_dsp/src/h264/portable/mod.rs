//! The same base kernels run on every target, including the library fallback.
use super::{Block, types::*};
use crate::vectors::baseline;
use fearless_simd::{i32x4 as V, i32x8 as W, prelude::*};

pub(super) mod blocks;
#[cfg(test)]
mod coeff_tests;
mod cost;
mod filter;
mod prediction;
pub(super) mod preview;
mod quant;
mod stats;
mod transform;
pub(super) mod transform8;
pub(super) use cost::*;
pub use cost::{intra_sad, reconstructed_error};
pub(super) use filter::*;
pub use prediction::intra_plane;
pub(super) use prediction::*;
pub(super) use quant::{candidates, chroma_levels, intra16_levels, levels};
pub use quant::{inverse_step, nearest_levels, quantize, rescale};
pub(super) use stats::*;
pub use stats::{edge_strength, residual_pairs};
pub use transform::{
    forward, hadamard, hadamard4, inverse, inverse_chroma_dc, inverse_unrounded, satd,
};
pub use transform8::add_dc8;

use fearless_simd::{Bytes as _, i16x8 as H, u8x16 as Bytes, u16x8};

// Load only the active bytes. Explicit widening and narrowing let the
// compiler use contiguous loads and stores even with a short final row.
#[inline(always)]
fn load<S: Simd, const N: usize>(s: S, row: &[u8]) -> H<S> {
    let mut bytes = [0; 16];
    bytes[..N].copy_from_slice(&row[..N]);
    Bytes::from_slice(s, &bytes).widen().0.bitcast()
}

#[inline(always)]
fn pack<S: Simd>(v: H<S>) -> Bytes<S> {
    let v: u16x8<S> = v.bitcast();
    v.narrow(v)
}

#[inline(always)]
fn pixels<S: Simd>(s: S, row: &[u8]) -> V<S> {
    load::<_, 4>(s, row).widen().0
}

#[inline(always)]
fn wide<S: Simd>(s: S, row: &[u8]) -> W<S> {
    let (a, b) = load::<_, 8>(s, row).widen();
    a.combine(b)
}

#[inline(always)]
fn store<S: Simd>(row: &mut [u8], v: V<S>) {
    row[..4].copy_from_slice(&pack(v.narrow(v)).as_slice()[..4]);
}

#[inline]
fn difference<const N: usize>(
    src: &[[u8; N]; N],
    pred: &[[u8; N]; N],
    x: usize,
    y: usize,
) -> Block {
    let s = baseline();
    let mut out = [0; 16];
    for (i, row) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        (pixels(s, &src[y + i][x..]) - pixels(s, &pred[y + i][x..])).store_slice(row);
    }
    out
}

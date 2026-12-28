//! Portable VP9 kernels. See the parent module for attribution.
use super::{Coefficient, Edge, Limits, Sample, Taps, transform::*};
use crate::vectors::baseline;
use fearless_simd::{i32x4 as V, prelude::*};
mod filter;
mod intra;
mod inverse;
mod prediction;
pub(crate) use filter::*;
pub(crate) use intra::*;
pub(crate) use inverse::*;
pub(crate) use prediction::*;

#[inline(always)]
fn read<S: Sample, B: Simd>(s: B, row: &[S]) -> V<B> {
    V::from_fn(s, |x| row[x].to_i32())
}

#[inline(always)]
fn store<S: Sample, B: Simd>(row: &mut [S], v: V<B>) {
    row[..4].copy_from_slice(&v.to_array().map(S::from_i32));
}

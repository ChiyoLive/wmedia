use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, prelude::*};

/// Undo one coupling step in two equally long spectral planes. A Vorbis
/// half-block has a whole number of groups of four. Both zero signs take
/// the nonpositive branch in the Vorbis I section 4.3.5 decision tree.
pub fn decouple(magnitude: &mut [f32], angle: &mut [f32]) {
    assert!(magnitude.len().is_multiple_of(4) && magnitude.len() == angle.len());
    let s = baseline();
    for (m, a) in magnitude
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(angle.as_chunks_mut::<4>().0)
    {
        let x = V::from_slice(s, m);
        let y = V::from_slice(s, a);
        let delta = x.simd_gt(0.).select(y, -y);
        let positive = y.simd_gt(0.);
        positive.select(x, x + delta).store_slice(m);
        positive.select(x - delta, x).store_slice(a);
    }
}

/// Complete the inverse MDCT from a DCT-IV output. The input spans half
/// of a Vorbis block, with both quarters divisible by four.
pub fn unfold(x: &[f32]) -> Vec<f32> {
    assert!(x.len().is_multiple_of(8));
    let s = baseline();
    let (a, b) = x.split_at(x.len() / 2);
    let mut out = Vec::with_capacity(x.len() * 2);
    out.extend_from_slice(b);
    for v in x.as_chunks::<4>().0.iter().rev() {
        out.extend_from_slice(&(-V::from_slice(s, v).reverse()).to_array());
    }
    for v in a.as_chunks::<4>().0 {
        out.extend_from_slice(&(-V::from_slice(s, v)).to_array());
    }
    out
}

/// Overlap two adjacent blocks, copying the flat part of the longer one.
/// The rising slope spans half the shorter block, in groups of four.
pub fn lap(prev: &[f32], current: &[f32], slope: &[f32]) -> Vec<f32> {
    let n = slope.len();
    assert!(n.is_multiple_of(4) && prev.len().min(current.len()) == 2 * n);
    assert!(prev.len().is_multiple_of(4) && current.len().is_multiple_of(4));
    let len = (prev.len() + current.len()) / 4;
    let start = (prev.len() - 2 * n) / 4;
    let end = start + n;
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&prev[prev.len() / 2..prev.len() / 2 + start]);
    let a = &prev[prev.len() / 2 + start..][..n];
    let b = &current[current.len() / 2 + start - len..][..n];
    let s = baseline();
    for i in (0..n).step_by(4) {
        let load = |x: &[f32], at: usize| V::from_slice(s, &x[at..][..4]);
        let sum = load(a, i) * load(slope, n - i - 4).reverse() + load(b, i) * load(slope, i);
        out.extend_from_slice(&sum.to_array());
    }
    out.extend_from_slice(&current[current.len() / 2 + end - len..current.len() / 2]);
    out
}

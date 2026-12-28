use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, prelude::*};

/// Multiply each sample by a gain.
#[inline]
pub fn scale(samples: &mut [f32], gain: f32) {
    let s = baseline();
    let (groups, tail) = samples.as_chunks_mut::<4>();
    for x in groups {
        (V::from_slice(s, x) * gain).store_slice(x);
    }
    for x in tail {
        *x *= gain;
    }
}

/// Multiply the corresponding samples of two equal-length slices.
/// The result replaces the first slice.
#[inline]
pub fn multiply(dst: &mut [f32], factors: &[f32]) {
    pair_impl(baseline(), dst, factors, |x, y| x * y, |x, y| x * y);
}

/// Replace each sample of `dst` by the corresponding input times `gain`.
/// Both slices must have the same length.
#[inline]
pub fn scale_to(dst: &mut [f32], src: &[f32], gain: f32) {
    pair_impl(baseline(), dst, src, |_, y| y * gain, |_, y| y * gain);
}

/// Add the corresponding input times `gain` to each sample of `dst`.
/// Both slices must have the same length.
#[inline]
pub fn mix(dst: &mut [f32], src: &[f32], gain: f32) {
    pair_impl(
        baseline(),
        dst,
        src,
        |x, y| x + y * gain,
        |x, y| x + y * gain,
    );
}

#[inline(always)]
fn pair_impl<S: Simd>(
    s: S,
    dst: &mut [f32],
    src: &[f32],
    groups: impl Fn(V<S>, V<S>) -> V<S>,
    one: impl Fn(f32, f32) -> f32,
) {
    assert_eq!(dst.len(), src.len());
    let (out, tail) = dst.as_chunks_mut::<4>();
    let (input, end) = src.as_chunks::<4>();
    for (x, y) in out.iter_mut().zip(input) {
        groups(V::from_slice(s, x), V::from_slice(s, y)).store_slice(x);
    }
    for (x, &y) in tail.iter_mut().zip(end) {
        *x = one(*x, y);
    }
}

/// Apply a rising window to the beginning and its reverse to the end.
/// The two slopes must fit without overlapping.
#[inline]
pub fn window(samples: &mut [f32], slope: &[f32]) {
    let (rise, rest) = samples.split_at_mut(slope.len());
    multiply(rise, slope);
    let begin = rest.len() - slope.len();
    reversed(&mut rest[begin..], slope);
}

/// Apply a reversed slope to an equal number of samples.
#[inline]
pub fn reversed(samples: &mut [f32], slope: &[f32]) {
    assert_eq!(samples.len(), slope.len());
    let s = baseline();
    let (out, tail) = samples.as_chunks_mut::<4>();
    let (first, last) = slope.split_at(tail.len());
    for (x, y) in out.iter_mut().zip(last.as_chunks::<4>().0.iter().rev()) {
        (V::from_slice(s, x) * V::from_slice(s, y).reverse()).store_slice(x);
    }
    for (x, y) in tail.iter_mut().zip(first.iter().rev()) {
        *x *= y;
    }
}

/// Dot product through the end of the shorter slice. Accumulate products
/// from left to right, even for inputs with large cancellation.
#[inline]
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let s = baseline();
    let (x, xt) = a[..n].as_chunks::<4>();
    let (y, yt) = b[..n].as_chunks::<4>();
    let mut sum = 0.;
    for (l, r) in x.iter().zip(y) {
        let products = V::from_slice(s, l) * V::from_slice(s, r);
        for p in products.to_array() {
            sum += p;
        }
    }
    for (l, r) in xt.iter().zip(yt) {
        sum += l * r;
    }
    sum
}

/// Check all samples for infinities and NaNs without changing their bits.
pub fn finite(x: &[f32]) -> bool {
    let s = baseline();
    let (groups, tail) = x.as_chunks::<4>();
    groups
        .iter()
        .all(|x| V::from_slice(s, x).abs().simd_le(f32::MAX).all_true())
        && tail.iter().all(|x| x.is_finite())
}

/// Energy of the sum and difference after applying a gain to each.
/// Accumulate in sample order up to the shorter input.
#[inline]
pub fn stereo_energy(left: &[f32], right: &[f32], gain: f32) -> (f32, f32) {
    let n = left.len().min(right.len());
    let (left, lt) = left[..n].as_chunks::<4>();
    let (right, rt) = right[..n].as_chunks::<4>();
    let s = baseline();
    let (mut mid, mut side) = (0., 0.);
    for (l, r) in left.iter().zip(right) {
        let (a, b) = (V::from_slice(s, l), V::from_slice(s, r));
        let (m, d) = ((a + b) * gain, (a - b) * gain);
        for x in (m * m).to_array() {
            mid += x;
        }
        for x in (d * d).to_array() {
            side += x;
        }
    }
    for (a, b) in lt.iter().zip(rt) {
        let (m, d) = ((a + b) * gain, (a - b) * gain);
        mid += m * m;
        side += d * d;
    }
    (mid, side)
}

/// Replace two equal-length bands with their sum and difference, then
/// scale each by the same gain. AAC analysis uses 0.5 and synthesis 1.0.
#[inline]
pub fn mid_side(left: &mut [f32], right: &mut [f32], gain: f32) {
    assert_eq!(left.len(), right.len());
    let s = baseline();
    let (left, lt) = left.as_chunks_mut::<4>();
    let (right, rt) = right.as_chunks_mut::<4>();
    for (l, r) in left.iter_mut().zip(right) {
        let (a, b) = (V::from_slice(s, l), V::from_slice(s, r));
        ((a + b) * gain).store_slice(l);
        ((a - b) * gain).store_slice(r);
    }
    for (l, r) in lt.iter_mut().zip(rt) {
        (*l, *r) = ((*l + *r) * gain, (*l - *r) * gain);
    }
}

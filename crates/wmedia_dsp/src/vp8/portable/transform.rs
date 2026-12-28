use super::*;
use crate::vectors::transpose;

// Damaged input can wrap after either axis and after rounding.
#[inline]
fn passes<S: Simd>(
    s: S,
    block: &[i16; 16],
    bias: i32,
    pass: impl Fn([V<S>; 4]) -> [V<S>; 4],
) -> [V<S>; 4] {
    let rows = std::array::from_fn(|y| V::from_fn(s, |x| i32::from(block[4 * y + x])));
    let columns = pass(rows).map(|v| (v << 16) >> 16);
    let result = transpose(pass(transpose(columns)));
    result.map(|v| ((v + bias) << 16) >> 19)
}

#[inline(always)]
fn butterfly<S: Simd>([a, b, c, d]: [V<S>; 4]) -> [V<S>; 4] {
    let sin = |v: V<S>| (v * 35468) >> 16;
    let cos = |v: V<S>| v + ((v * 20091) >> 16);
    let (s, t) = (a + c, a - c);
    let u = sin(b) - cos(d);
    let v = cos(b) + sin(d);
    [s + v, t + u, t - u, s - v]
}

pub(in crate::vp8) fn add(dst: &mut [u8], stride: usize, block: &[i16; 16]) {
    let s = baseline();
    for (row, v) in dst.chunks_mut(stride).zip(passes(s, block, 4, butterfly)) {
        let p = V::from_fn(s, |i| i32::from(row[i]));
        row[..4].copy_from_slice(&(p + v).clamp(0, 255).to_array().map(|n| n as u8));
    }
}

pub(in crate::vp8) fn add_pair(dst: &mut [u8], stride: usize, blocks: &[i16; 32]) {
    let (blocks, _) = blocks.as_chunks();
    add(dst, stride, &blocks[0]);
    add(&mut dst[4..], stride, &blocks[1]);
}

pub(crate) fn walsh(block: &[i16; 16]) -> [i16; 16] {
    let result = passes(baseline(), block, 3, |[a, b, c, d]| {
        let (s, t, u, v) = (a + d, b + c, b - c, a - d);
        [s + t, u + v, s - t, v - u]
    });
    let mut out = [0; 16];
    for (row, v) in out.as_chunks_mut::<4>().0.iter_mut().zip(result) {
        *row = v.to_array().map(|n| n as i16);
    }
    out
}

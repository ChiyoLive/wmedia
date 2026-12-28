//! Four independent edge lines per vector. A chroma group covers two strengths.
use super::*;
use crate::h264::{LIMITS, thresholds};

#[inline]
fn group(data: &mut [u8], along: usize, step: usize, at: [u8; 2], strength: [u8; 4], chroma: bool) {
    if strength == [0; 4] || at.iter().any(|q| !(16..=51).contains(q)) {
        return;
    }
    let s = baseline();
    let get = |i: usize| V::from_fn(s, |j| i32::from(data[i * step + j * along]));
    let mut taps = [V::splat(s, 0); 8];
    let start = if chroma { 2 } else { 0 };
    for (i, v) in taps[start..8 - start].iter_mut().enumerate() {
        *v = get(i);
    }
    let [p3, p2, p1, p, q, q1, q2, q3] = taps;
    let [alpha, beta] = thresholds(at);
    let bs = V::from_fn(s, |i| i32::from(strength[i]));
    let enabled = bs.simd_ne(0)
        & (p - q).abs().simd_lt(alpha)
        & (p - p1).abs().simd_lt(beta)
        & (q - q1).abs().simd_lt(beta);
    let outer = if chroma { 0 } else { beta };
    let ap = (p2 - p).abs().simd_lt(outer);
    let aq = (q2 - q).abs().simd_lt(outer);
    // Validation allows strength four only on an entire intra boundary.
    if strength[0] == 4 {
        let close = (p - q).abs().simd_lt((alpha >> 2) + 2);
        let sp = ap & close;
        let sq = aq & close;
        taps[1] = sp.select((p3 * 2 + p2 * 3 + p1 + p + q + 4) >> 3, p2);
        taps[2] = sp.select((p2 + p1 + p + q + 2) >> 2, p1);
        taps[3] = sp.select(
            (p2 + p1 * 2 + p * 2 + q * 2 + q1 + 4) >> 3,
            (p1 * 2 + p + q1 + 2) >> 2,
        );
        taps[4] = sq.select(
            (q2 + q1 * 2 + q * 2 + p * 2 + p1 + 4) >> 3,
            (q1 * 2 + q + p1 + 2) >> 2,
        );
        taps[5] = sq.select((q2 + q1 + q + p + 2) >> 2, q1);
        taps[6] = sq.select((q3 * 2 + q2 * 3 + q1 + q + p + 4) >> 3, q2);
    } else {
        let tc0 = V::from_fn(s, |i| {
            LIMITS[usize::from(strength[i]) + 1][usize::from(at[0] - 16)]
        });
        let one = V::splat(s, 1);
        let zero = V::splat(s, 0);
        let tc = tc0 + i32::from(chroma) + ap.select(one, zero) + aq.select(one, zero);
        let delta = (((q - p) * 4 + p1 - q1 + 4) >> 3).clamp(-tc, tc);
        taps[3] = (p + delta).clamp(0, 255);
        taps[4] = (q - delta).clamp(0, 255);
        let avg = (p + q + 1) >> 1;
        taps[2] = ap.select(p1 + ((p2 + avg - p1 * 2) >> 1).clamp(-tc0, tc0), p1);
        taps[5] = aq.select(q1 + ((q2 + avg - q1 * 2) >> 1).clamp(-tc0, tc0), q1);
    }
    let old = [p3, p2, p1, p, q, q1, q2, q3];
    for i in start + 1..7 - start {
        let v = enabled.select(taps[i], old[i]).to_array();
        for (j, x) in v.into_iter().enumerate() {
            data[(i - start) * step + j * along] = x as u8;
        }
    }
}

pub(in crate::h264) fn luma_edge(
    pixels: &mut [u8],
    stride: usize,
    vertical: bool,
    at: [u8; 2],
    bs: [u8; 4],
) {
    let (along, step) = if vertical { (stride, 1) } else { (1, stride) };
    for (i, b) in bs.into_iter().enumerate() {
        group(&mut pixels[4 * i * along..], along, step, at, [b; 4], false);
    }
}

pub(in crate::h264) fn chroma_edge(
    pixels: &mut [u8],
    stride: usize,
    vertical: bool,
    at: [u8; 2],
    bs: [u8; 4],
) {
    let (along, step) = if vertical { (stride, 1) } else { (1, stride) };
    for i in [0, 2] {
        let (a, b) = (bs[i], bs[i + 1]);
        group(
            &mut pixels[2 * i * along..],
            along,
            step,
            at,
            [a, a, b, b],
            true,
        );
    }
}

pub(in crate::h264) fn weak_luma(
    pixels: &mut [u8],
    stride: usize,
    vertical: bool,
    qp: u8,
    strength: u8,
) {
    let (along, step) = if vertical { (stride, 1) } else { (1, stride) };
    group(pixels, along, step, [qp; 2], [strength; 4], false);
}

pub(in crate::h264) fn weak_edge(
    pixels: &mut [u8],
    stride: usize,
    vertical: bool,
    qp: u8,
    bs: [u8; 4],
    chroma: bool,
) {
    if chroma {
        let step = if vertical { 1 } else { stride };
        chroma_edge(&mut pixels[2 * step..], stride, vertical, [qp; 2], bs);
    } else {
        luma_edge(pixels, stride, vertical, [qp; 2], bs);
    }
}

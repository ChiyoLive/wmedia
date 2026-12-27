//! VP8 kernels for all vectors.
use super::*;
use crate::{
    simd::Words,
    vp8::{AROUND, BEFORE, SIX_TAP, Vp8Fns, walsh},
};

type W8 = <X16 as Bytes>::Words;

pub(in crate::simd) static TABLE: Vp8Fns = Vp8Fns {
    six_tap,
    bilinear,
    add,
    add_pair,
    walsh,
    luma: [
        [luma_columns::<false>, luma_columns::<true>],
        [luma_rows::<false>, luma_rows::<true>],
    ],
    chroma: [
        [chroma_columns::<false>, chroma_columns::<true>],
        [chroma_rows::<false>, chroma_rows::<true>],
    ],
    simple: [simple_columns, simple_rows],
};

// Both filters. The source begins `BEFORE` rows and columns before the block.
#[inline(always)]
fn predict<const TAPS: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    size: [usize; 2],
    phase: [u8; 2],
    taps: [&[i16; 8]; 2],
) {
    let [w, h] = size;
    debug_assert!(w <= 16 && h <= 16 && w % 4 == 0);
    match phase.map(|p| p & 7 > 0) {
        [false, false] => {
            let src = &src[BEFORE * stride + BEFORE..];
            copy(dst, dst_stride, src, stride, size, false);
        }
        [true, false] => {
            let src = &src[BEFORE * stride..];
            filter::<TAPS, 1>(dst, dst_stride, src, stride, 1, size, taps[0], false);
        }
        [false, true] => {
            let src = &src[BEFORE..];
            filter::<TAPS, 1>(dst, dst_stride, src, stride, stride, size, taps[1], false);
        }
        [true, true] => {
            let mut rows = [0; 16 * (16 + AROUND)];
            let all = [w, h + AROUND];
            filter::<TAPS, 1>(&mut rows, 16, src, stride, 1, all, taps[0], false);
            filter::<TAPS, 1>(dst, dst_stride, &rows, 16, 16, size, taps[1], false);
        }
    }
}

entry! {
    fn six_tap(
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
        phase: [u8; 2],
    ) {
        let [x, y] = phase.map(|p| usize::from(p & 7));
        let taps = [&SIX_TAPS[x], &SIX_TAPS[y]];
        predict::<6>(dst, dst_stride, src, stride, size, phase, taps);
    }

    fn bilinear(
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
        phase: [u8; 2],
    ) {
        let taps = phase.map(|p| {
            let p = i16::from(p & 7) * 16;
            [0, 0, 0, 128 - p, p, 0, 0, 0]
        });
        let taps = [&taps[0], &taps[1]];
        predict::<2>(dst, dst_stride, src, stride, size, phase, taps);
    }

    fn add(dst: &mut [u8], stride: usize, block: &[i16; 16]) {
        let mut v = [W8::splat(0); 4];
        let mut y = 0;
        while y < 4 {
            v[y] = W8::load_four(&block[4 * y..]);
            y += 1;
        }
        let v = inverse(v);
        let mut y = 0;
        while y < 4 {
            let dst = &mut dst[y * stride..];
            v[y].add(W8::load_four_bytes(dst)).store_four_bytes(dst);
            y += 1;
        }
    }

    fn add_pair(dst: &mut [u8], stride: usize, blocks: &[i16; 32]) {
        let mut v = [W8::splat(0); 4];
        let mut y = 0;
        while y < 4 {
            v[y] = W8::load_four(&blocks[4 * y..]).lows(W8::load_four(&blocks[16 + 4 * y..]));
            y += 1;
        }
        let v = inverse(v);
        let mut y = 0;
        while y < 4 {
            let dst = &mut dst[y * stride..];
            v[y].add(W8::load_bytes(dst)).store_bytes(dst);
            y += 1;
        }
    }

    fn luma_rows[const WIDE: bool][WIDE](s: &mut [u8], stride: usize, limits: Limits) {
        let mut v = [X16::splat(0); 8];
        let mut y = 0;
        while y < 8 {
            v[y] = X16::load(&s[y * stride..]);
            y += 1;
        }
        let v = edge::<WIDE>(v, limits);
        let mut y = 1;
        while y < 7 {
            v[y].store(&mut s[y * stride..]);
            y += 1;
        }
    }

    fn luma_columns[const WIDE: bool][WIDE](s: &mut [u8], stride: usize, limits: Limits) {
        let mut rows = [&s[..]; 16];
        let mut y = 0;
        while y < 16 {
            rows[y] = &s[y * stride..];
            y += 1;
        }
        let v = pairs_of_rows(edge::<WIDE>(load_columns(rows), limits));
        let mut y = 0;
        while y < 8 {
            v[y].store_part::<8>(&mut s[2 * y * stride..]);
            v[y].highs(v[y]).store_part::<8>(&mut s[(2 * y + 1) * stride..]);
            y += 1;
        }
    }

    fn chroma_rows[const WIDE: bool][WIDE](
        cb: &mut [u8],
        cr: &mut [u8],
        stride: usize,
        limits: Limits,
    ) {
        let mut v = [X16::splat(0); 8];
        let mut y = 0;
        while y < 8 {
            let cb = X16::load_part::<8>(&cb[y * stride..]);
            v[y] = cb.lows(X16::load_part::<8>(&cr[y * stride..]));
            y += 1;
        }
        let v = edge::<WIDE>(v, limits);
        let mut y = 1;
        while y < 7 {
            v[y].store_part::<8>(&mut cb[y * stride..]);
            v[y].highs(v[y]).store_part::<8>(&mut cr[y * stride..]);
            y += 1;
        }
    }

    fn chroma_columns[const WIDE: bool][WIDE](
        cb: &mut [u8],
        cr: &mut [u8],
        stride: usize,
        limits: Limits,
    ) {
        let mut rows = [&cb[..]; 16];
        let mut y = 0;
        while y < 8 {
            rows[y] = &cb[y * stride..];
            rows[y + 8] = &cr[y * stride..];
            y += 1;
        }
        let v = pairs_of_rows(edge::<WIDE>(load_columns(rows), limits));
        let mut y = 0;
        while y < 4 {
            v[y].store_part::<8>(&mut cb[2 * y * stride..]);
            v[y].highs(v[y]).store_part::<8>(&mut cb[(2 * y + 1) * stride..]);
            v[y + 4].store_part::<8>(&mut cr[2 * y * stride..]);
            v[y + 4].highs(v[y + 4]).store_part::<8>(&mut cr[(2 * y + 1) * stride..]);
            y += 1;
        }
    }

    fn simple_rows(s: &mut [u8], stride: usize, limits: Limits) {
        let mut v = [X16::splat(0); 4];
        let mut y = 0;
        while y < 4 {
            v[y] = X16::load(&s[y * stride..]);
            y += 1;
        }
        let [p0, q0] = simple(v, limits);
        p0.store(&mut s[stride..]);
        q0.store(&mut s[2 * stride..]);
    }

    fn simple_columns(s: &mut [u8], stride: usize, limits: Limits) {
        let mut half = [X16::splat(0); 8];
        let mut y = 0;
        while y < 8 {
            let row = X16::load_part::<4>(&s[y * stride..]);
            [half[y], _] = row.zip(X16::load_part::<4>(&s[(y + 8) * stride..]));
            y += 1;
        }
        let mut v = [X16::splat(0); 4];
        let mut y = 0;
        while y < 4 {
            [v[y], _] = half[y].zip(half[y + 4]);
            y += 1;
        }
        shuffle(&mut v, X16::zip, 2);
        let [p0, q0] = simple(v, limits);
        let [low, high] = p0.zip(q0);
        let mut pairs = [0; 32];
        low.store(&mut pairs);
        high.store(&mut pairs[16..]);
        let mut y = 0;
        while y < 16 {
            s[y * stride + 1..][..2].copy_from_slice(&pairs[2 * y..2 * y + 2]);
            y += 1;
        }
    }
}

// Taps for eight samples, the outer ones zero.
static SIX_TAPS: [[i16; 8]; 8] = {
    let mut taps = [[0; 8]; 8];
    let mut i = 0;
    while i < 48 {
        taps[i / 6][i % 6 + 1] = SIX_TAP[i / 6][i % 6] as i16;
        i += 1;
    }
    taps
};

// Transform the rows or columns of one or two blocks.
#[inline(always)]
fn butterfly([a, b, c, d]: [W8; 4]) -> [W8; 4] {
    // The factor is above 2¹⁵, so it counts as 2¹⁶ less.
    let sin = |v: W8| v.mul_high(W8::splat((35468 - 65536) as i16)).add(v);
    let cos = |v: W8| v.mul_high(W8::splat(20091)).add(v);
    let (s, t) = (a.add(c), a.sub(c));
    let u = sin(b).sub(cos(d));
    let v = cos(b).add(sin(d));
    [s.add(v), t.add(u), t.sub(u), s.sub(v)]
}

#[inline(always)]
fn transpose([a, b, c, d]: [W8; 4]) -> [W8; 4] {
    let ([a, e], [b, f]) = (a.zip(c), b.zip(d));
    let ([a, b], [e, f]) = (a.zip(b), e.zip(f));
    [a.lows(e), a.highs(e), b.lows(f), b.highs(f)]
}

#[inline(always)]
fn inverse(v: [W8; 4]) -> [W8; 4] {
    // Columns, then rows.
    let mut v = transpose(butterfly(transpose(butterfly(v))));
    let mut y = 0;
    while y < 4 {
        v[y] = v[y].add(W8::splat(4)).shr::<3>();
        y += 1;
    }
    v
}

// The samples p3 to q3 after filtering.
#[inline(always)]
fn edge<const WIDE: bool>(v: [X16; 8], limits: Limits) -> [X16; 8] {
    let limits = Thresholds::<X16>::all(limits);
    let mask = even(v, limits);
    let [p3, mut p2, mut p1, mut p0, mut q0, mut q1, mut q2, q3] = v;
    let detail = detail([p1, p0, q0, q1], limits.variance);
    if !WIDE {
        [p1, p0, q0, q1] = narrow([p1, p0, q0, q1], mask, detail);
        return [p3, p2, p1, p0, q0, q1, q2, q3];
    }
    let sign = X16::splat(128);
    let ones = X16::splat(255);
    let [mut a, mut b] = [p0.xor(sign), q0.xor(sign)];
    let (p1s, q1s) = (p1.xor(sign), q1.xor(sign));
    let change = change([p1s, a, b, q1s], ones).and(mask);
    adjust(&mut a, &mut b, change.and(detail));
    let [low, high] = change.unless(detail).widen_signed();
    let part = |factor: i16| {
        let part = |v: W8| v.mul(W8::splat(factor)).add(W8::splat(63)).shr::<7>();
        X16::pack_signed([part(low), part(high)])
    };
    let v = part(27);
    q0 = b.sub_signed(v).xor(sign);
    p0 = a.add_signed(v).xor(sign);
    let v = part(18);
    q1 = q1s.sub_signed(v).xor(sign);
    p1 = p1s.add_signed(v).xor(sign);
    let v = part(9);
    q2 = q2.xor(sign).sub_signed(v).xor(sign);
    p2 = p2.xor(sign).add_signed(v).xor(sign);
    [p3, p2, p1, p0, q0, q1, q2, q3]
}

// The samples p0 and q0 after the simple filter.
#[inline(always)]
fn simple([p1, p0, q0, q1]: [X16; 4], limits: Limits) -> [X16; 2] {
    let mask = small_step([p1, p0, q0, q1], X16::splat(limits.edge));
    let sign = X16::splat(128);
    let (mut a, mut b) = (p0.xor(sign), q0.xor(sign));
    let outer = X16::splat(255);
    let change = change([p1.xor(sign), a, b, q1.xor(sign)], outer).and(mask);
    adjust(&mut a, &mut b, change);
    [a.xor(sign), b.xor(sign)]
}

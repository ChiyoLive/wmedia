//! The reference implementations.
use super::{Coefficient, Edge, Limits, Sample, Taps, transform::*};

#[inline(always)]
fn clip<S: Sample>(v: i32) -> S {
    S::from_i32(v.clamp(0, S::MOST))
}

#[inline(always)]
fn put<S: Sample>(dst: &mut S, v: i32, average: bool) {
    let v = clip::<S>(v);
    *dst = match average {
        true => S::from_i32((dst.to_i32() + v.to_i32() + 1) >> 1),
        false => v,
    };
}

#[inline(always)]
pub(crate) fn copy<S: Sample>(
    dst: &mut [S],
    dst_stride: usize,
    src: &[S],
    stride: usize,
    [w, h]: [usize; 2],
    average: bool,
) {
    for (dst, src) in dst.chunks_mut(dst_stride).zip(src.chunks(stride)).take(h) {
        for (dst, src) in dst[..w].iter_mut().zip(&src[..w]) {
            put(dst, src.to_i32(), average);
        }
    }
}

#[inline(always)]
fn sum<S: Sample>(taps: &[i16; 8], sample: impl Fn(usize) -> S) -> i32 {
    let sum: i32 = (0..8)
        .map(|k| i32::from(taps[k]) * sample(k).to_i32())
        .sum();
    (sum + 64) >> 7
}

#[inline(always)]
pub(crate) fn horizontal<S: Sample>(
    dst: &mut [S],
    dst_stride: usize,
    src: &[S],
    stride: usize,
    [w, h]: [usize; 2],
    taps: &[i16; 8],
    average: bool,
) {
    for (dst, src) in dst.chunks_mut(dst_stride).zip(src.chunks(stride)).take(h) {
        for (dst, src) in dst[..w].iter_mut().zip(src.windows(8)) {
            put(dst, sum(taps, |k| src[k]), average);
        }
    }
}

#[inline(always)]
pub(crate) fn vertical<S: Sample>(
    dst: &mut [S],
    dst_stride: usize,
    src: &[S],
    stride: usize,
    [w, h]: [usize; 2],
    taps: &[i16; 8],
    average: bool,
) {
    for (y, dst) in dst.chunks_mut(dst_stride).take(h).enumerate() {
        let src = &src[y * stride..];
        for (x, dst) in dst[..w].iter_mut().enumerate() {
            put(dst, sum(taps, |k| src[k * stride + x]), average);
        }
    }
}

/// Prediction from a picture of another size.
pub(crate) fn scaled<S: Sample>(
    dst: &mut [S],
    dst_stride: usize,
    src: &[S],
    stride: usize,
    [w, h]: [usize; 2],
    taps: &Taps,
    phase: [usize; 2],
    step: [usize; 2],
    average: bool,
) {
    let mut rows = [S::default(); 64 * 135];
    let count = ((h - 1) * step[1] + phase[1]) / 16 + 8;
    for (row, src) in rows.chunks_mut(64).zip(src.chunks(stride)).take(count) {
        for (x, v) in row[..w].iter_mut().enumerate() {
            let at = phase[0] + x * step[0];
            let src = &src[at / 16..][..8];
            *v = clip(sum(&taps[at % 16], |k| src[k]));
        }
    }
    for (y, dst) in dst.chunks_mut(dst_stride).take(h).enumerate() {
        let at = phase[1] + y * step[1];
        let src = &rows[at / 16 * 64..];
        for (x, dst) in dst[..w].iter_mut().enumerate() {
            put(dst, sum(&taps[at % 16], |k| src[k * 64 + x]), average);
        }
    }
}

type Line<C, const N: usize> = fn([C; N]) -> [C; N];

// Transform rows, then columns, and add the result. Only the first `extent`
// rows and columns have coefficients.
#[inline(always)]
fn separable<S: Sample, const N: usize>(
    coefficients: &mut [S::Coefficient],
    extent: usize,
    rows: Line<S::Coefficient, N>,
    columns: Line<S::Coefficient, N>,
    shift: u32,
    dst: &mut [S],
    stride: usize,
) {
    let mut lines = [[S::Coefficient::default(); N]; N];
    let input = coefficients.as_chunks_mut::<N>().0.iter_mut();
    for (line, input) in lines.iter_mut().zip(input).take(extent) {
        line[..extent].copy_from_slice(&input[..extent]);
        input[..extent].fill(S::Coefficient::default());
        *line = rows(*line);
    }
    for x in 0..N {
        let column = columns(std::array::from_fn(|y| lines[y][x]));
        for (y, v) in column.into_iter().enumerate() {
            let dst = &mut dst[y * stride + x];
            let v = (v.to_i32() + (1 << (shift - 1))) >> shift;
            *dst = clip(dst.to_i32() + v);
        }
    }
}

/// By the kind of the transform, which is 1 with sines in the columns, 2 with
/// sines in the rows and 3 with both.
#[inline(always)]
pub(crate) fn inverse4<S: Sample, const KIND: usize>(
    coefficients: &mut [S::Coefficient],
    extent: usize,
    dst: &mut [S],
    stride: usize,
) {
    let rows = [dct4::<_, false>, sine4][KIND >> 1];
    let columns = [dct4::<_, false>, sine4][KIND & 1];
    separable::<S, 4>(coefficients, extent, rows, columns, 4, dst, stride);
}

#[inline(always)]
pub(crate) fn inverse8<S: Sample, const KIND: usize>(
    coefficients: &mut [S::Coefficient],
    extent: usize,
    dst: &mut [S],
    stride: usize,
) {
    let rows = [dct8::<_, false>, sine8][KIND >> 1];
    let columns = [dct8::<_, false>, sine8][KIND & 1];
    separable::<S, 8>(coefficients, extent, rows, columns, 5, dst, stride);
}

#[inline(always)]
pub(crate) fn inverse16<S: Sample, const KIND: usize>(
    coefficients: &mut [S::Coefficient],
    extent: usize,
    dst: &mut [S],
    stride: usize,
) {
    let rows = [dct16::<_, false>, sine16][KIND >> 1];
    let columns = [dct16::<_, false>, sine16][KIND & 1];
    separable::<S, 16>(coefficients, extent, rows, columns, 6, dst, stride);
}

#[inline(always)]
pub(crate) fn inverse32<S: Sample>(
    coefficients: &mut [S::Coefficient],
    extent: usize,
    dst: &mut [S],
    stride: usize,
) {
    let line = dct32::<_, false>;
    separable::<S, 32>(coefficients, extent, line, line, 6, dst, stride);
}

/// The lossless transform.
pub(crate) fn walsh<S: Sample>(coefficients: &mut [S::Coefficient], dst: &mut [S], stride: usize) {
    let line = |[a, c, d, b]: [i32; 4]| {
        let (a, d) = (a + c, d - b);
        let e = (a - d) >> 1;
        let (b, c) = (e - b, e - c);
        [a - b, b, c, d + c]
    };
    let mut rows = [[0; 4]; 4];
    for (row, input) in rows.iter_mut().zip(coefficients.as_chunks_mut::<4>().0) {
        *row = line(std::array::from_fn(|i| input[i].to_i32() >> 2));
        input.fill(S::Coefficient::default());
    }
    for x in 0..4 {
        let column = line(std::array::from_fn(|y| rows[y][x]));
        for (y, v) in column.into_iter().enumerate() {
            let dst = &mut dst[y * stride + x];
            *dst = clip(dst.to_i32() + v);
        }
    }
}

struct Thresholds {
    edge: i32,
    interior: i32,
    variance: i32,
    flat: i32,
    // Middle of the range.
    middle: i32,
}

#[inline(always)]
fn near(limit: i32, center: i32, others: &[i32]) -> bool {
    others.iter().all(|v| (v - center).abs() <= limit)
}

#[inline(always)]
fn line<S: Sample, const WIDTH: usize>(s: &mut [S], at: usize, d: usize, t: &Thresholds) {
    let p = |i: usize| s[at - (i + 1) * d].to_i32();
    let q = |i: usize| s[at + i * d].to_i32();
    let ps: [i32; 4] = std::array::from_fn(p);
    let qs: [i32; 4] = std::array::from_fn(q);
    let steps = |v: [i32; 4]| v.windows(2).all(|v| (v[0] - v[1]).abs() <= t.interior);
    let across = (ps[0] - qs[0]).abs() * 2 + (ps[1] - qs[1]).abs() / 2;
    if !steps(ps) || !steps(qs) || across > t.edge {
        return;
    }
    if WIDTH > 4 && near(t.flat, ps[0], &ps[1..]) && near(t.flat, qs[0], &qs[1..]) {
        if WIDTH > 8 {
            let far: [[i32; 4]; 2] = [
                std::array::from_fn(|i| p(i + 4)),
                std::array::from_fn(|i| q(i + 4)),
            ];
            if near(t.flat, ps[0], &far[0]) && near(t.flat, qs[0], &far[1]) {
                return smooth::<S, 8>(s, at, d);
            }
        }
        return smooth::<S, 4>(s, at, d);
    }
    let clamp = |v: i32| v.clamp(-t.middle, t.middle - 1);
    let [p1, p0, q0, q1] = [ps[1], ps[0], qs[0], qs[1]].map(|v| v - t.middle);
    let detail = !near(t.variance, p0, &[p1]) || !near(t.variance, q0, &[q1]);
    let outer = if detail { clamp(p1 - q1) } else { 0 };
    let filter = clamp(outer + 3 * (q0 - p0));
    let a = clamp(filter + 4) >> 3;
    let b = clamp(filter + 3) >> 3;
    s[at] = S::from_i32(clamp(q0 - a) + t.middle);
    s[at - d] = S::from_i32(clamp(p0 + b) + t.middle);
    if !detail {
        let a = (a + 1) >> 1;
        s[at + d] = S::from_i32(clamp(q1 - a) + t.middle);
        s[at - 2 * d] = S::from_i32(clamp(p1 + a) + t.middle);
    }
}

// Average each sample with its neighbors up to a distance of `N` - 1. The
// outermost samples stand for those behind them.
#[inline(always)]
fn smooth<S: Sample, const N: usize>(s: &mut [S], at: usize, d: usize) {
    let mut v = [0; 16];
    let v = &mut v[..2 * N];
    for (i, v) in v.iter_mut().enumerate() {
        *v = s[at + i * d - N * d].to_i32();
    }
    let round = N as i32;
    for i in 1..2 * N - 1 {
        let near = i as isize + 1 - N as isize..i as isize + N as isize;
        let sum: i32 = near
            .map(|k| v[k.clamp(0, 2 * N as isize - 1) as usize])
            .sum();
        s[at + i * d - N * d] = S::from_i32((sum + v[i] + round) >> (round.ilog2() + 1));
    }
}

#[inline(always)]
pub(crate) fn filter<S: Sample, const WIDTH: usize>(
    s: &mut [S],
    stride: usize,
    edge: Edge,
    limits: &[Limits],
) {
    let before = if WIDTH > 8 { 8 } else { 4 };
    let (across, along) = match edge {
        Edge::Vertical => (1, stride),
        Edge::Horizontal => (stride, 1),
    };
    let scale = (S::MOST + 1) >> 8;
    for (i, limits) in limits.iter().enumerate() {
        let t = Thresholds {
            edge: i32::from(limits.edge) * scale,
            interior: i32::from(limits.interior) * scale,
            variance: i32::from(limits.variance) * scale,
            flat: scale,
            middle: 128 * scale,
        };
        for k in 8 * i..8 * i + 8 {
            line::<S, WIDTH>(s, before * across + k * along, across, &t);
        }
    }
}

#[inline(always)]
fn fill<S: Sample, const N: usize>(dst: &mut [S], stride: usize, v: impl Fn(usize, usize) -> i32) {
    for (y, dst) in dst.chunks_mut(stride).take(N).enumerate() {
        for (x, dst) in dst[..N].iter_mut().enumerate() {
            *dst = S::from_i32(v(x, y));
        }
    }
}

/// Intra prediction. `above` begins with the sample above and to the left and
/// has twice as many others as the block has columns.
#[inline(always)]
pub(crate) fn intra<S: Sample, const N: usize, const MODE: usize>(
    dst: &mut [S],
    stride: usize,
    above: &[S],
    left: &[S],
) {
    let above = &above[..2 * N + 1];
    let left = &left[..N];
    let two = |a: S, b: S| (a.to_i32() + b.to_i32() + 1) >> 1;
    let three = |a: S, b: S, c: S| (a.to_i32() + 2 * b.to_i32() + c.to_i32() + 2) >> 2;
    let total = |v: &[S]| v.iter().map(|v| v.to_i32()).sum::<i32>();
    let n = N as i32;
    // From the lower left along the edge to the upper right.
    let edge = |i: usize| match i < N {
        true => left[N - 1 - i],
        false => above[i - N],
    };
    match MODE {
        0 => {
            let v = (total(&above[1..=N]) + total(left) + n) / (2 * n);
            fill::<S, N>(dst, stride, |_, _| v);
        }
        1 => {
            for dst in dst.chunks_mut(stride).take(N) {
                dst[..N].copy_from_slice(&above[1..=N]);
            }
        }
        2 => {
            for (dst, &v) in dst.chunks_mut(stride).zip(left) {
                dst[..N].fill(v);
            }
        }
        3 => {
            let above = &above[1..];
            let mut line = [S::default(); 64];
            for (v, a) in line.iter_mut().zip(above.windows(3)) {
                *v = S::from_i32(three(a[0], a[1], a[2]));
            }
            line[2 * N - 2] = above[2 * N - 1];
            for (y, dst) in dst.chunks_mut(stride).take(N).enumerate() {
                dst[..N].copy_from_slice(&line[y..y + N]);
            }
        }
        4 => {
            let line: [S; 64] = std::array::from_fn(|i| match i < 2 * N - 1 {
                true => S::from_i32(three(edge(i), edge(i + 1), edge(i + 2))),
                false => S::default(),
            });
            for (y, dst) in dst.chunks_mut(stride).take(N).enumerate() {
                dst[..N].copy_from_slice(&line[N - 1 - y..2 * N - 1 - y]);
            }
        }
        5 => fill::<S, N>(dst, stride, |x, y| {
            // Position on the edge above.
            let at = N + x;
            match (2 * x + 1).checked_sub(y) {
                Some(d) if d & 1 == 1 => two(edge(at - y / 2), edge(at - y / 2 + 1)),
                Some(_) => {
                    let at = at - y / 2;
                    three(edge(at - 1), edge(at), edge(at + 1))
                }
                None => {
                    let at = N + 2 * x - y;
                    three(edge(at), edge(at + 1), edge(at + 2))
                }
            }
        }),
        6 => fill::<S, N>(dst, stride, |x, y| {
            let at = N + x / 2 - y;
            match 2 * y + 1 >= x {
                true if x & 1 == 0 => two(edge(at - 1), edge(at)),
                true => three(edge(at - 1), edge(at), edge(at + 1)),
                false => {
                    let at = N + x - 2 * y;
                    three(edge(at - 2), edge(at - 1), edge(at))
                }
            }
        }),
        7 => fill::<S, N>(dst, stride, |x, y| {
            let at = |i: usize| left[i.min(N - 1)];
            let i = y + x / 2;
            match x & 1 {
                0 => two(at(i), at(i + 1)),
                _ => three(at(i), at(i + 1), at(i + 2)),
            }
        }),
        8 => {
            let above = &above[1..];
            fill::<S, N>(dst, stride, |x, y| {
                let a = &above[x + y / 2..][..3];
                match y & 1 {
                    0 => two(a[0], a[1]),
                    _ => three(a[0], a[1], a[2]),
                }
            });
        }
        9 => {
            let corner = above[0].to_i32();
            fill::<S, N>(dst, stride, |x, y| {
                let v = left[y].to_i32() + above[x + 1].to_i32() - corner;
                v.clamp(0, S::MOST)
            });
        }
        10 => {
            let v = (total(left) + n / 2) / n;
            fill::<S, N>(dst, stride, |_, _| v);
        }
        11 => {
            let v = (total(&above[1..=N]) + n / 2) / n;
            fill::<S, N>(dst, stride, |_, _| v);
        }
        _ => fill::<S, N>(dst, stride, |_, _| (S::MOST + 1) / 2),
    }
}

#[inline(always)]
pub(crate) fn both<S: Sample>(
    dst: &mut [S],
    dst_stride: usize,
    src: &[S],
    stride: usize,
    [w, h]: [usize; 2],
    taps: [&[i16; 8]; 2],
    average: bool,
) {
    let mut rows = [S::default(); 64 * (64 + 7)];
    horizontal(&mut rows, 64, src, stride, [w, h + 7], taps[0], false);
    vertical(dst, dst_stride, &rows, 64, [w, h], taps[1], average);
}

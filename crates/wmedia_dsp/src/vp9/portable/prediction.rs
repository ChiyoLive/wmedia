use super::*;

#[inline(always)]
fn put<S: Sample, B: Simd>(dst: &mut [S], v: V<B>, average: bool) {
    let v = v.clamp(0, S::MOST);
    let out = if average {
        (v + read(v.simd, dst) + 1) >> 1
    } else {
        v
    };
    store(dst, out);
}

#[inline(always)]
fn tail<S: Sample>(v: &mut S, n: i32, average: bool) {
    let n = n.clamp(0, S::MOST);
    *v = S::from_i32(if average {
        (n + v.to_i32() + 1) >> 1
    } else {
        n
    });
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
    let s = baseline();
    for (dst, src) in dst.chunks_mut(dst_stride).zip(src.chunks(stride)).take(h) {
        let (groups, rest) = dst[..w].as_chunks_mut::<4>();
        for (x, group) in groups.iter_mut().enumerate() {
            put(group, read(s, &src[4 * x..]), average);
        }
        for (p, v) in rest.iter_mut().zip(&src[4 * groups.len()..]) {
            tail(p, v.to_i32(), average);
        }
    }
}

#[inline(always)]
fn row<S: Sample>(dst: &mut [S], src: &[S], step: usize, taps: &[i16; 8], average: bool) {
    let s = baseline();
    let (groups, rest) = dst.as_chunks_mut::<4>();
    for (x, group) in groups.iter_mut().enumerate() {
        let mut sum = V::splat(s, 64);
        for (k, &tap) in taps.iter().enumerate() {
            sum += read(s, &src[4 * x + k * step..]) * i32::from(tap);
        }
        put(group, sum >> 7, average);
    }
    for (x, p) in rest.iter_mut().enumerate() {
        let sum = taps
            .iter()
            .enumerate()
            .map(|(k, &t)| src[4 * groups.len() + x + k * step].to_i32() * i32::from(t))
            .sum::<i32>();
        tail(p, (sum + 64) >> 7, average);
    }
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
        row(&mut dst[..w], src, 1, taps, average);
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
        row(&mut dst[..w], &src[y * stride..], stride, taps, average);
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
    if w == 0 || h == 0 {
        return;
    }
    let s = baseline();
    let mut rows = [S::default(); 64 * 135];
    let count = ((h - 1) * step[1] + phase[1]) / 16 + 8;
    // Each sample has its own phase. Reduce two groups of four taps.
    for (dst, line) in rows.chunks_mut(64).zip(src.chunks(stride)).take(count) {
        for (x, v) in dst[..w].iter_mut().enumerate() {
            let at = phase[0] + x * step[0];
            let a = &line[at / 16..][..8];
            let b = &taps[at % 16];
            let product = |k: usize| read(s, &a[k..]) * V::from_fn(s, |i| i32::from(b[k + i]));
            *v =
                S::from_i32((((product(0) + product(4)).reduce_sum() + 64) >> 7).clamp(0, S::MOST));
        }
    }
    for (y, dst) in dst.chunks_mut(dst_stride).take(h).enumerate() {
        let at = phase[1] + y * step[1];
        row(
            &mut dst[..w],
            &rows[at / 16 * 64..],
            64,
            &taps[at % 16],
            average,
        );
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

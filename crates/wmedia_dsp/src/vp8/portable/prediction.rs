use super::*;

#[inline]
fn predict<const N: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    taps: [[i32; N]; 2],
) {
    let s = baseline();
    let mut rows = [[0u8; 16]; 16 + AROUND];
    let offset = if N == 2 { BEFORE } else { 0 };
    for (row, line) in rows
        .iter_mut()
        .zip(src.chunks(stride).skip(offset))
        .take(h + N - 1)
    {
        convolve(&mut row[..w], s, taps[0], |x, k| line[offset + x + k]);
    }
    for (y, row) in dst.chunks_mut(dst_stride).take(h).enumerate() {
        convolve(&mut row[..w], s, taps[1], |x, k| rows[y + k][x]);
    }
}

#[inline(always)]
fn convolve<S: Simd, const N: usize>(
    row: &mut [u8],
    s: S,
    taps: [i32; N],
    sample: impl Fn(usize, usize) -> u8,
) {
    let (groups, tail) = row.as_chunks_mut::<4>();
    for (i, group) in groups.iter_mut().enumerate() {
        let mut sum = V::splat(s, 64);
        for (k, tap) in taps.into_iter().enumerate() {
            sum += V::from_fn(s, |x| i32::from(sample(4 * i + x, k))) * tap;
        }
        *group = (sum >> 7).clamp(0, 255).to_array().map(|v| v as u8);
    }
    for (j, p) in tail.iter_mut().enumerate() {
        let x = groups.len() * 4 + j;
        let sum = taps
            .iter()
            .enumerate()
            .map(|(k, &t)| i32::from(sample(x, k)) * t)
            .sum::<i32>();
        *p = ((sum + 64) >> 7).clamp(0, 255) as u8;
    }
}

pub(in crate::vp8) fn six_tap(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    size: [usize; 2],
    phase: [u8; 2],
) {
    predict(
        dst,
        dst_stride,
        src,
        stride,
        size,
        phase.map(|p| SIX_TAP[usize::from(p & 7)]),
    );
}

pub(in crate::vp8) fn bilinear(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    size: [usize; 2],
    phase: [u8; 2],
) {
    let taps = phase.map(|p| {
        let v = i32::from(p & 7) * 16;
        [128 - v, v]
    });
    predict(dst, dst_stride, src, stride, size, taps);
}

//! Picture writes. All row accesses stop at the requested block width.
use super::prediction::{eighth, quarter};
use super::*;
use fearless_simd::Bytes as _;

#[inline(always)]
pub(in crate::h264) fn luma(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    [dx, dy]: [u8; 2],
) {
    let s = baseline();
    let width = match w {
        8 | 16 => w,
        _ => 4,
    };
    for y in 0..h.min(16) {
        let row = &mut dst[y * dst_stride..][..width];
        for x in (0..width).step_by(4) {
            let v = quarter(dx, dy, |i, j| {
                let pos = (y + (2 + j) as usize) * stride + x + (2 + i) as usize;
                pixels(s, &src[pos..])
            });
            store(&mut row[x..], v);
        }
    }
}

#[inline(always)]
pub(in crate::h264) fn chroma(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    phase: [u8; 2],
) {
    let s = baseline();
    let [dx, dy] = phase.map(|d| d & 7);
    let width = match w {
        4 | 8 => w,
        _ => 2,
    };
    for y in 0..h {
        let a = &src[y * stride..][..width + 1];
        let b = &src[(y + 1) * stride..][..width + 1];
        let row = &mut dst[y * dst_stride..][..width];
        if width == 2 {
            for i in 0..2 {
                row[i] = crate::h264::chroma_eighth([a[i], a[i + 1], b[i], b[i + 1]], dx, dy) as u8;
            }
        } else {
            for x in (0..width).step_by(4) {
                let v = eighth(
                    dx,
                    dy,
                    [&a[x..], &a[x + 1..], &b[x..], &b[x + 1..]].map(|p| pixels(s, p)),
                );
                store(&mut row[x..], v);
            }
        }
    }
}

// The width is fixed for the whole block. Keeping it constant inside
// the row loop lets the compiler eliminate the per-lane bounds checks.
macro_rules! by_width {
    ($w:expr, $f:ident($($arg:expr),*)) => {
        match $w {
            16 => $f::<16>($($arg),*),
            8 => $f::<8>($($arg),*),
            4 => $f::<4>($($arg),*),
            _ => $f::<2>($($arg),*),
        }
    };
}

#[inline(always)]
fn lanes<S: Simd>(s: S, row: &[u8]) -> H<S> {
    load::<_, 8>(s, row)
}

#[inline(always)]
fn store8<S: Simd>(row: &mut [u8], v: H<S>) {
    row[..8].copy_from_slice(&pack(v).as_slice()[..8]);
}

#[inline(always)]
fn avg_width<const N: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    h: usize,
) {
    let s = baseline();
    for y in 0..h {
        let a = &mut dst[y * dst_stride..][..N];
        let b = &src[y * stride..][..N];
        match N {
            16 => {
                let (l, r) = Bytes::from_slice(s, a).widening_add(Bytes::from_slice(s, b));
                ((l + 1) >> 1).narrow((r + 1) >> 1).store_slice(a);
            }
            8 => store8(a, (lanes(s, a) + lanes(s, b) + 1) >> 1),
            4 => {
                let avg = (load::<_, 4>(s, a) + load::<_, 4>(s, b) + 1) >> 1;
                a.copy_from_slice(&pack(avg).as_slice()[..4]);
            }
            _ => {
                for i in 0..2 {
                    a[i] = ((u16::from(a[i]) + u16::from(b[i]) + 1) >> 1) as u8;
                }
            }
        }
    }
}

#[inline(always)]
pub(in crate::h264) fn average(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
) {
    by_width!(w, avg_width(dst, dst_stride, src, stride, h));
}

// Implicit weights sum to 64. The signed product plus bias fits in
// sixteen bits even at the extreme weights and sample values.
#[inline(always)]
fn implicit<const N: usize>(
    s: impl Simd,
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    h: usize,
    weight: i16,
) {
    for y in 0..h {
        let a = &mut dst[y * dst_stride..][..N];
        let b = &src[y * stride..][..N];
        if N == 16 {
            // Widen the full row before mixing, and pack it only once.
            let (al, ah) = Bytes::from_slice(s, a).widen();
            let (bl, bh) = Bytes::from_slice(s, b).widen();
            let a16 = al.combine(ah).bitcast::<fearless_simd::i16x16<_>>();
            let b16 = bl.combine(bh).bitcast::<fearless_simd::i16x16<_>>();
            let v = (a16 + (((b16 - a16) * weight + 32) >> 6)).clamp(0, 255);
            let (lo, hi) = v.bitcast::<fearless_simd::u16x16<_>>().split();
            lo.narrow(hi).store_slice(a);
        } else if N == 8 {
            let left = lanes(s, a);
            let diff = lanes(s, b) - left;
            store8(a, (left + ((diff * weight + 32) >> 6)).clamp(0, 255));
        } else if N == 4 {
            let left = load::<_, 4>(s, a);
            let diff = load::<_, 4>(s, b) - left;
            let out = (left + ((diff * weight + 32) >> 6)).clamp(0, 255);
            a.copy_from_slice(&pack(out).as_slice()[..4]);
        } else {
            for i in 0..2 {
                let left = i16::from(a[i]);
                let diff = i16::from(b[i]) - left;
                a[i] = (left + ((diff * weight + 32) >> 6)).clamp(0, 255) as u8;
            }
        }
    }
}

#[inline(always)]
pub(in crate::h264) fn scale(
    s: impl Simd,
    dst: &mut [u8],
    stride: usize,
    [w, h]: [usize; 2],
    weight: i32,
    offset: i32,
    shift: u32,
) {
    by_width!(
        w,
        weighted(s, dst, stride, None, h, [weight, 0], offset, shift)
    );
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(in crate::h264) fn combine(
    s: impl Simd,
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    weights: [i32; 2],
    offset: i32,
    shift: u32,
) {
    let [a, b] = weights;
    if shift & 15 == 6 && offset == 0 && (-64..=128).contains(&b) && a == 64 - b {
        by_width!(w, implicit(s, dst, dst_stride, src, stride, h, b as i16));
    } else {
        by_width!(
            w,
            weighted(
                s,
                dst,
                dst_stride,
                Some((src, stride)),
                h,
                weights,
                offset,
                shift
            )
        );
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn weighted<const N: usize>(
    s: impl Simd,
    dst: &mut [u8],
    stride: usize,
    other: Option<(&[u8], usize)>,
    h: usize,
    [a, b]: [i32; 2],
    offset: i32,
    shift: u32,
) {
    let shift = shift & 15;
    let round = (1 << shift) >> 1;
    // For ordinary weights one signed 16-bit lane holds the sum.
    // 128 * 255 + 64 fits before the shift. At shift zero the largest
    // positive value including offset is 32640 + 127. The most negative
    // result is -32640 - 128. Keep the wider path for all other inputs.
    if N >= 8
        && shift <= 7
        && a.unsigned_abs().saturating_add(b.unsigned_abs()) <= 128
        && i8::try_from(offset).is_ok()
    {
        let (a, b, bias, post) = (a as i16, b as i16, round as i16, offset as i16);
        for y in 0..h {
            let row = &mut dst[y * stride..][..N];
            if N == 16 {
                let read = |p: &[u8]| {
                    let (l, r) = Bytes::from_slice(s, p).widen();
                    l.combine(r).bitcast::<fearless_simd::i16x16<_>>()
                };
                let mut sum = read(row) * a;
                if let Some((src, k)) = other {
                    sum += read(&src[y * k..][..N]) * b;
                }
                let v = (((sum + bias) >> shift) + post).clamp(0, 255);
                let (l, r) = v.bitcast::<fearless_simd::u16x16<_>>().split();
                l.narrow(r).store_slice(row);
            } else {
                let mut sum = lanes(s, row) * a;
                if let Some((src, k)) = other {
                    sum += lanes(s, &src[y * k..]) * b;
                }
                store8(row, (((sum + bias) >> shift) + post).clamp(0, 255));
            }
        }
        return;
    }
    for y in 0..h {
        let row = &mut dst[y * stride..][..N];
        let src = other.map(|(p, k)| &p[y * k..][..N]);
        if N == 2 {
            for (x, p) in row.iter_mut().enumerate() {
                let sum = i32::from(*p) * a + src.map_or(0, |v| i32::from(v[x]) * b);
                *p = (((sum + round) >> shift) + offset).clamp(0, 255) as u8;
            }
        } else if N == 4 {
            let mut sum = pixels(s, row) * a;
            if let Some(v) = src {
                sum += pixels(s, v) * b;
            }
            store(row, (((sum + round) >> shift) + offset).clamp(0, 255));
        } else {
            for x in (0..N).step_by(8) {
                let mut sum = wide(s, &row[x..]) * a;
                if let Some(v) = src {
                    sum += wide(s, &v[x..]) * b;
                }
                let (lo, hi) = (((sum + round) >> shift) + offset).split();
                store8(&mut row[x..], lo.saturating_narrow(hi).clamp(0, 255));
            }
        }
    }
}

// Keep the samples in i16 throughout. Damaged streams can wrap before
// the signed half shifts and again when adding the final rounding bias.
#[inline(always)]
pub(in crate::h264) fn add_4x4(dst: &mut [u8], stride: usize, block: &[i16; 16]) {
    use transform::inverse_axis;
    let s = baseline();
    let top = H::from_slice(s, &block[..8]);
    let bottom = H::from_slice(s, &block[8..]);
    let (even, odd) = top.interleave(bottom);
    let (ab, cd) = even.interleave(odd);
    // Only the first four lanes of each column or row are live.
    let [a, b, c, d] = inverse_axis([ab, ab.slide::<4>(ab), cd, cd.slide::<4>(cd)]);
    let (ab, cd) = a.zip_low(c).interleave(b.zip_low(d));
    let rows = inverse_axis([ab, ab.slide::<4>(ab), cd, cd.slide::<4>(cd)]);
    for (y, v) in rows.into_iter().enumerate() {
        let p = &mut dst[y * stride..][..4];
        let out = (load::<_, 4>(s, p) + ((v + 32) >> 6)).clamp(0, 255);
        p.copy_from_slice(&pack(out).as_slice()[..4]);
    }
}

#[inline(always)]
pub(in crate::h264) fn add_8x8(dst: &mut [u8], stride: usize, block: &[i16; 64]) {
    let s = baseline();
    let rows = std::array::from_fn(|y| {
        let (a, b) = H::from_slice(s, &block[8 * y..][..8]).widen();
        a.combine(b)
    });
    for (y, row) in transform8::inverse_rows(rows).into_iter().enumerate() {
        let p = &mut dst[y * stride..][..8];
        let (a, b) = row.split();
        let r = (a.narrow(b) + 32) >> 6;
        store8(p, (lanes(s, p) + r).clamp(0, 255));
    }
}

#[inline(always)]
pub(in crate::h264) fn add_flat(dst: &mut [u8], stride: usize, size: usize, dc: i16) {
    let s = baseline();
    let r = dc.wrapping_add(32) >> 6;
    if size == 8 {
        for y in 0..8 {
            let p = &mut dst[y * stride..][..8];
            store8(p, (lanes(s, p) + r).clamp(0, 255));
        }
    } else {
        for y in 0..4 {
            let p = &mut dst[y * stride..][..4];
            let v = (load::<_, 4>(s, p) + r).clamp(0, 255);
            p.copy_from_slice(&pack(v).as_slice()[..4]);
        }
    }
}

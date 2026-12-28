use super::*;

// Four independent output samples. Keep the horizontal intermediate
// unrounded for the diagonal half sample (H.264 §8.4.2.2.1).
#[inline(always)]
pub(super) fn quarter<S: Simd>(dx: u8, dy: u8, p: impl Fn(i32, i32) -> V<S>) -> V<S> {
    #[inline(always)]
    fn six<S: Simd>(f: impl Fn(i32) -> V<S>) -> V<S> {
        f(-2) + f(3) - (f(-1) + f(2)) * 5 + (f(0) + f(1)) * 20
    }
    let raw = |y| six(|x| p(x, y));
    let h = |y| ((raw(y) + 16) >> 5).clamp(0, 255);
    let v = |x| ((six(|y| p(x, y)) + 16) >> 5).clamp(0, 255);
    let mid = || ((six(raw) + 512) >> 10).clamp(0, 255);
    let avg = |a: V<S>, b: V<S>| (a + b + 1) >> 1;
    let (x, y) = (i32::from(dx == 3), i32::from(dy == 3));
    match (dx, dy) {
        (0, 0) => p(0, 0),
        (2, 0) => h(0),
        (0, 2) => v(0),
        (2, 2) => mid(),
        (_, 0) => avg(h(0), p(x, 0)),
        (0, _) => avg(v(0), p(0, y)),
        (2, _) => avg(mid(), h(y)),
        (_, 2) => avg(mid(), v(x)),
        _ => avg(h(y), v(x)),
    }
}

#[inline(always)]
pub(super) fn eighth<S: Simd>(dx: u8, dy: u8, [a, b, c, d]: [V<S>; 4]) -> V<S> {
    let (x, y) = (i32::from(dx), i32::from(dy));
    let top = a * (8 - x) + b * x;
    let bottom = c * (8 - x) + d * x;
    (top * (8 - y) + bottom * y + 32) >> 6
}

#[inline]
fn sample<S: Simd, const EDGE: bool>(s: S, r: Window<'_>, x: usize, y: usize, step: usize) -> V<S> {
    let (col, row) = (r.col + x, r.row + y);
    let p = r.plane;
    quarter(r.dx, r.dy, |i, j| {
        let pos = |n: usize, d: i32, len: usize| {
            if EDGE {
                n.saturating_add_signed(d as isize).min(len - 1)
            } else {
                n.wrapping_add_signed(d as isize)
            }
        };
        let start = pos(row, j, p.height) * p.stride;
        V::from_fn(s, |k| {
            i32::from(p.data[start + pos(col + k * step, i, p.width)])
        })
    })
}

pub(in crate::h264) fn luma_block(r: Window<'_>) -> Block {
    let s = baseline();
    let mut out = [0; 16];
    let inside = r.interior(4, 4);
    for (y, row) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let v = if inside {
            sample::<_, false>(s, r, 0, y, 1)
        } else {
            sample::<_, true>(s, r, 0, y, 1)
        };
        v.store_slice(row);
    }
    out
}

pub(in crate::h264) fn chroma_block(r: Window<'_>) -> Block {
    let s = baseline();
    let p = r.plane;
    let mut out = [0; 16];
    for (j, row) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let y = r.row + j;
        let next = (y + 1).min(p.height - 1);
        let pair = |y: usize| {
            let row = &p.data[y * p.stride..][..p.width];
            [
                pixels(s, &row[r.col..]),
                V::from_fn(s, |i| i32::from(row[(r.col + i + 1).min(p.width - 1)])),
            ]
        };
        let [a, b] = pair(y);
        let [c, d] = pair(next);
        eighth(r.dx, r.dy, [a, b, c, d]).store_slice(row);
    }
    out
}

pub(in crate::h264) fn predict_mb(r: Window<'_>, dst: &mut Luma16) {
    let s = baseline();
    for (y, row) in dst.iter_mut().enumerate() {
        for x in (0..16).step_by(4) {
            store(&mut row[x..], sample::<_, true>(s, r, x, y, 1));
        }
    }
}

pub(in crate::h264) fn integer_sad(
    src: Plane8<'_>,
    r: Window<'_>,
    width: usize,
    limit: u32,
) -> u32 {
    let s = baseline();
    let mut sad = 0;
    for y in 0..src.height {
        let a = &src.data[y * src.stride..][..width];
        let b = &r.plane.data[r.offset(0, y)..][..width];
        let mut sum = V::splat(s, 0);
        let mut x = 0;
        while x + 4 <= width {
            sum += (pixels(s, &a[x..]) - pixels(s, &b[x..])).abs();
            x += 4;
        }
        sad += sum.reduce_sum() as u32;
        for i in x..width {
            sad += u32::from(a[i].abs_diff(b[i]));
        }
        if sad >= limit {
            return limit;
        }
    }
    sad
}

pub(in crate::h264) fn fractional_sad(
    src: Plane8<'_>,
    r: Window<'_>,
    sampling: Sampling,
    limit: u32,
) -> u32 {
    if r.interior(src.width, src.height) {
        score::<false>(src, r, sampling, limit)
    } else {
        score::<true>(src, r, sampling, limit)
    }
}

fn score<const EDGE: bool>(src: Plane8<'_>, r: Window<'_>, sampling: Sampling, limit: u32) -> u32 {
    let s = baseline();
    let step = if sampling == Sampling::Staggered {
        2
    } else {
        1
    };
    let mut sad = 0;
    for y in (0..src.height).step_by(step) {
        let line = &src.data[y * src.stride..][..src.width];
        let mut x = (y / 2) % step;
        let mut sum = V::splat(s, 0);
        while x + 3 * step < src.width {
            let v = V::from_fn(s, |i| i32::from(line[x + i * step]));
            sum += (v - sample::<_, EDGE>(s, r, x, y, step)).abs();
            x += 4 * step;
        }
        sad += sum.reduce_sum() as u32;
        for i in (x..src.width).step_by(step) {
            sad += i32::from(line[i]).abs_diff(r.luma::<EDGE>(i, y));
        }
        if sad >= limit {
            return limit;
        }
    }
    sad
}

/// Intra16 plane prediction and its SAD. The encoder derives `[a, b, c]`
/// from the top and left samples. For 8-bit luma both slopes are at
/// most 717 in magnitude and each unshifted value fits in i16.
#[inline]
pub fn intra_plane(src: &Luma16, [a, b, c]: [i16; 3]) -> (Luma16, u32) {
    let s = baseline();
    let x = H::from_fn(s, |i| i as i16 - 7) * b;
    let mut plane = [[0; 16]; 16];
    let mut cost = 0;
    for (j, (row, dst)) in src.iter().zip(&mut plane).enumerate() {
        let v = x + (a + c * (j as i16 - 7) + 16);
        let pixel = |v: H<_>| (v >> 5).clamp(0, 255).bitcast::<u16x8<_>>();
        pixel(v).narrow(pixel(v + 8 * b)).store_slice(dst);
        cost += preview::packed_sad(row, dst);
    }
    (plane, cost)
}

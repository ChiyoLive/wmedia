//! What the vector kernels of VP8 and VP9 have in common, for 8-bit samples.
//!
//! Everything here has to be inlined into the entry points, see [crate::simd].
use super::{Bytes, Widest, X16, shuffle};
use crate::edge::Limits;

/// Define functions that enable the instructions of the vectors, and their
/// safe wrappers. The body has to be inlined everywhere. Type parameters come
/// twice, first with their bounds.
macro_rules! entry {
    ($($v:vis fn $name:ident $([$($bounds:tt)*][$($generics:tt)*])? ($($arg:ident: $ty:ty),* $(,)?) $body:block)*) => {
        $(#[allow(unsafe_code, clippy::too_many_arguments)]
        $v fn $name $(<$($bounds)*>)? ($($arg: $ty),*) {
            #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2"))]
            #[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
            #[cfg_attr(target_arch = "wasm32", target_feature(enable = "simd128"))]
            fn inner $(<$($bounds)*>)? ($($arg: $ty),*) $body
            // SAFETY: the table with this function is only used if the
            // processor has the instructions.
            #[allow(unused_unsafe)]
            unsafe { inner $(::<$($generics)*>)? ($($arg),*) }
        })*
    };
}

#[cfg(feature = "vp8")]
pub(super) mod vp8;
#[cfg(feature = "vp9")]
pub(super) mod vp9;

// Call a function for the parts of a row that fit in one vector. All widths
// are multiples of four.
macro_rules! parts {
    ($w:expr, $f:ident $(::<$($g:ident),*>)? ($($arg:expr),*)) => {{
        let w = $w;
        let mut x = 0;
        while Widest::LANES > 16 && x + 32 <= w {
            $f::<Widest, 32 $($(, $g)*)?>($($arg,)* x);
            x += 32;
        }
        while x + 16 <= w {
            $f::<X16, 16 $($(, $g)*)?>($($arg,)* x);
            x += 16;
        }
        if x + 8 <= w {
            $f::<X16, 8 $($(, $g)*)?>($($arg,)* x);
            x += 8;
        }
        if x + 4 <= w {
            $f::<X16, 4 $($(, $g)*)?>($($arg,)* x);
        }
    }};
}

#[inline(always)]
fn load<B: Bytes, const N: usize>(s: &[u8]) -> B {
    match N == B::LANES {
        true => B::load(s),
        false => B::load_part::<N>(s),
    }
}

#[inline(always)]
fn store<B: Bytes, const N: usize>(v: B, s: &mut [u8]) {
    match N == B::LANES {
        true => v.store(s),
        false => v.store_part::<N>(s),
    }
}

/// The `N` bytes from `at` on. The caller has checked that they exist.
#[inline(always)]
#[allow(unsafe_code)]
unsafe fn part<const N: usize>(s: &[u8], at: usize) -> &[u8] {
    debug_assert!(at + N <= s.len());
    // SAFETY: as the caller says.
    unsafe { s.get_unchecked(at..at + N) }
}

#[inline(always)]
#[allow(unsafe_code)]
unsafe fn part_mut<const N: usize>(s: &mut [u8], at: usize) -> &mut [u8] {
    debug_assert!(at + N <= s.len());
    // SAFETY: as the caller says.
    unsafe { s.get_unchecked_mut(at..at + N) }
}

// Check that rows of `n` bytes are inside a slice. Afterwards every position
// is below its length, so none overflows.
#[inline(always)]
fn check_rows(s: &[u8], stride: usize, x: usize, n: usize, h: usize) {
    let end = (h - 1)
        .checked_mul(stride)
        .and_then(|v| v.checked_add(x + n));
    assert!(end.is_some_and(|end| end <= s.len()));
}

#[inline(always)]
#[allow(unsafe_code)]
fn copy_part<B: Bytes, const N: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    h: usize,
    average: bool,
    x: usize,
) {
    if h == 0 {
        return;
    }
    check_rows(src, stride, x, N, h);
    check_rows(dst, dst_stride, x, N, h);
    let mut y = 0;
    while y < h {
        // SAFETY: both are checked above.
        let src = unsafe { part::<N>(src, y * stride + x) };
        // SAFETY: as above.
        let dst = unsafe { part_mut::<N>(dst, y * dst_stride + x) };
        let mut v = load::<B, N>(src);
        if average {
            v = v.average(load::<B, N>(dst));
        }
        store::<B, N>(v, dst);
        y += 1;
    }
}

/// Copy a block or average it with the destination.
#[inline(always)]
pub(super) fn copy(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    average: bool,
) {
    parts!(w, copy_part(dst, dst_stride, src, stride, h, average));
}

#[inline(always)]
#[allow(unsafe_code, clippy::too_many_arguments)]
fn filter_part<B: Bytes, const N: usize, const TAPS: usize, const START: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    distance: usize,
    h: usize,
    taps: &[i16; 8],
    average: bool,
    x: usize,
) {
    if h == 0 {
        return;
    }
    let first = (8 - TAPS) / 2;
    // With six taps, two neighbors can add up to more than 128. In this order
    // they do not, and one pair is left out.
    let order: [usize; 8] = match TAPS {
        6 => [1, 6, 2, 4, 3, 5, 0, 7],
        _ => [0, 1, 2, 3, 4, 5, 6, 7],
    };
    let mut ordered = [0; 8];
    let mut i = 0;
    while i < 8 {
        ordered[i] = taps[order[i]];
        i += 1;
    }
    let taps = B::taps(&ordered);
    let reach = (first + TAPS - 1 - START).checked_mul(distance);
    check_rows(src, stride, x, reach.unwrap_or(usize::MAX / 2) + N, h);
    check_rows(dst, dst_stride, x, N, h);
    // Two rows at once if they fit. The last one can stand for both.
    let two = 2 * N <= B::LANES;
    let mut y = 0;
    while y < h {
        let other = if two && y + 1 < h { y + 1 } else { y };
        let mut rows = [B::splat(0); 8];
        let mut i = 0;
        while i < 8 {
            let tap = order[i];
            if tap >= first && tap < first + TAPS {
                let at = x + (tap - START) * distance;
                // SAFETY: checked above, up to the last tap.
                rows[i] = load::<B, N>(unsafe { part::<N>(src, y * stride + at) });
                if two {
                    // SAFETY: as above.
                    let other = unsafe { part::<N>(src, other * stride + at) };
                    rows[i] = rows[i].lows(load::<B, N>(other));
                }
            }
            i += 1;
        }
        let mut v = B::filter(rows, taps);
        if average {
            // SAFETY: checked above.
            let mut old = load::<B, N>(unsafe { part_mut::<N>(dst, y * dst_stride + x) });
            if two {
                // SAFETY: as above.
                let other = unsafe { part_mut::<N>(dst, other * dst_stride + x) };
                old = old.lows(load::<B, N>(other));
            }
            v = v.average(old);
        }
        // SAFETY: checked above.
        store::<B, N>(v, unsafe { part_mut::<N>(dst, y * dst_stride + x) });
        if two {
            // SAFETY: as above.
            let other = unsafe { part_mut::<N>(dst, other * dst_stride + x) };
            store::<B, N>(v.highs(v), other);
        }
        y += if two { 2 } else { 1 };
    }
}

/// Filter rows with a `distance` of 1 or columns with that of a row. Only the
/// middle `TAPS` of the eight differ from zero, and no tap is 128. The source
/// begins at the tap `START`.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(super) fn filter<const TAPS: usize, const START: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    distance: usize,
    [w, h]: [usize; 2],
    taps: &[i16; 8],
    average: bool,
) {
    if Widest::LANES > 16 && w == 16 {
        let x = 0;
        return filter_part::<Widest, 16, TAPS, START>(
            dst, dst_stride, src, stride, distance, h, taps, average, x,
        );
    }
    parts!(
        w,
        filter_part::<TAPS, START>(dst, dst_stride, src, stride, distance, h, taps, average)
    );
}

/// The limits for each lane.
#[derive(Clone, Copy)]
pub(super) struct Thresholds<B> {
    pub edge: B,
    pub interior: B,
    pub variance: B,
}

impl<B: Bytes> Thresholds<B> {
    /// Each entry is for eight lanes.
    #[inline(always)]
    pub fn new(limits: &[Limits]) -> Self {
        let mut v = [[0; 32]; 3];
        let mut i = 0;
        while i < limits.len() && i < B::LANES / 8 {
            let Limits {
                edge,
                interior,
                variance,
            } = limits[i];
            v[0][8 * i..8 * i + 8].copy_from_slice(&[edge; 8]);
            v[1][8 * i..8 * i + 8].copy_from_slice(&[interior; 8]);
            v[2][8 * i..8 * i + 8].copy_from_slice(&[variance; 8]);
            i += 1;
        }
        Self {
            edge: B::load(&v[0]),
            interior: B::load(&v[1]),
            variance: B::load(&v[2]),
        }
    }
    #[inline(always)]
    pub fn all(limits: Limits) -> Self {
        Self {
            edge: B::splat(limits.edge),
            interior: B::splat(limits.interior),
            variance: B::splat(limits.variance),
        }
    }
}

// Ones where no lane is above its limit.
#[inline(always)]
pub(super) fn within<B: Bytes>(v: B, limit: B) -> B {
    v.sub(limit).equals(B::splat(0))
}

/// Where the step across the edge is within its limit.
#[inline(always)]
pub(super) fn small_step<B: Bytes>([p1, p0, q0, q1]: [B; 4], edge: B) -> B {
    let step = p0.difference(q0);
    let outer = p1.difference(q1).halve();
    within(step.add(step).add(outer), edge)
}

/// Where the samples p3 to q3 have no steps above the limits.
#[inline(always)]
pub(super) fn even<B: Bytes>(v: [B; 8], limits: Thresholds<B>) -> B {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = v;
    let steps = p3.difference(p2).max(p2.difference(p1));
    let steps = steps.max(p1.difference(p0)).max(q1.difference(q0));
    let steps = steps.max(q2.difference(q1)).max(q3.difference(q2));
    small_step([p1, p0, q0, q1], limits.edge).and(within(steps, limits.interior))
}

/// Where a step next to the edge is above the limit.
#[inline(always)]
pub(super) fn detail<B: Bytes>([p1, p0, q0, q1]: [B; 4], variance: B) -> B {
    let steps = p1.difference(p0).max(q1.difference(q0));
    within(steps, variance).xor(B::splat(255))
}

/// The change across the edge from signed samples.
#[inline(always)]
pub(super) fn change<B: Bytes>([p1, p0, q0, q1]: [B; 4], outer: B) -> B {
    let step = q0.sub_signed(p0);
    let outer = p1.sub_signed(q1).and(outer);
    outer.add_signed(step).add_signed(step).add_signed(step)
}

/// Change the inner samples, which are signed. Returns the change of q0.
#[inline(always)]
pub(super) fn adjust<B: Bytes>(p0: &mut B, q0: &mut B, change: B) -> B {
    let a = change.add_signed(B::splat(4)).eighth_signed();
    let b = change.add_signed(B::splat(3)).eighth_signed();
    *q0 = q0.sub_signed(a);
    *p0 = p0.add_signed(b);
    a
}

/// The normal filter for the samples p1 to q1.
#[inline(always)]
pub(super) fn narrow<B: Bytes>(v: [B; 4], mask: B, detail: B) -> [B; 4] {
    let sign = B::splat(128);
    let [mut p1, mut p0, mut q0, mut q1] = v;
    p1 = p1.xor(sign);
    p0 = p0.xor(sign);
    q0 = q0.xor(sign);
    q1 = q1.xor(sign);
    let change = change([p1, p0, q0, q1], detail).and(mask);
    let a = adjust(&mut p0, &mut q0, change);
    // (a + 1) >> 1 for signed numbers.
    let outer = a.xor(sign).average(sign).xor(sign).unless(detail);
    q1 = q1.sub_signed(outer);
    p1 = p1.add_signed(outer);
    [p1.xor(sign), p0.xor(sign), q0.xor(sign), q1.xor(sign)]
}

/// Load eight samples of each of 16 rows as eight columns.
#[inline(always)]
pub(super) fn load_columns<B: Bytes>(rows: [&[u8]; 16]) -> [B; 8] {
    let mut v = [B::splat(0); 8];
    let mut i = 0;
    while i < 8 {
        let (a, b) = (rows[i], rows[i + 8]);
        [v[i], _] = B::load_part::<8>(a).zip(B::load_part::<8>(b));
        i += 1;
    }
    shuffle(&mut v, B::zip, 3);
    v
}

/// Turn eight columns into pairs of rows.
#[inline(always)]
pub(super) fn pairs_of_rows<B: Bytes>(mut v: [B; 8]) -> [B; 8] {
    shuffle(&mut v, B::zip, 3);
    v
}

//! VP9 kernels for all vectors.
use super::*;
use crate::{
    simd::Words,
    vp9::{
        Edge, Sample, Vp9Fns, table,
        transform::{C, Lane, dct4, dct8, dct16, dct32, sine4, sine8, sine16},
    },
};

type W8 = <X16 as Bytes>::Words;
type Wide = <Widest as Bytes>::Words;

pub(in crate::simd) static EIGHT: Vp9Fns<u8> = Vp9Fns {
    copy: copy_block,
    horizontal,
    vertical,
    both,
    inverse: [
        [
            inverse4::<false, false>,
            inverse4::<false, true>,
            inverse4::<true, false>,
            inverse4::<true, true>,
        ],
        [
            inverse8::<false, false>,
            inverse8::<false, true>,
            inverse8::<true, false>,
            inverse8::<true, true>,
        ],
        [
            inverse16::<false, false>,
            inverse16::<false, true>,
            inverse16::<true, false>,
            inverse16::<true, true>,
        ],
        [inverse32; 4],
    ],
    filter: [edges::<4>, edges::<8>, edges::<16>],
    ..table!(portable, u8)
};

pub(in crate::simd) static TEN: Vp9Fns<u16> = table!(portable, u16);

/// The portable kernels, translated for this instruction set.
mod portable {
    use super::{Edge, Limits, Sample};
    use crate::vp9::scalar;

    entry! {
        pub fn copy[S: Sample][S](
            dst: &mut [S],
            dst_stride: usize,
            src: &[S],
            stride: usize,
            size: [usize; 2],
            average: bool,
        ) {
            scalar::copy(dst, dst_stride, src, stride, size, average);
        }

        pub fn horizontal[S: Sample][S](
            dst: &mut [S],
            dst_stride: usize,
            src: &[S],
            stride: usize,
            size: [usize; 2],
            taps: &[i16; 8],
            average: bool,
        ) {
            scalar::horizontal(dst, dst_stride, src, stride, size, taps, average);
        }

        pub fn vertical[S: Sample][S](
            dst: &mut [S],
            dst_stride: usize,
            src: &[S],
            stride: usize,
            size: [usize; 2],
            taps: &[i16; 8],
            average: bool,
        ) {
            scalar::vertical(dst, dst_stride, src, stride, size, taps, average);
        }

        pub fn both[S: Sample][S](
            dst: &mut [S],
            dst_stride: usize,
            src: &[S],
            stride: usize,
            size: [usize; 2],
            taps: [&[i16; 8]; 2],
            average: bool,
        ) {
            scalar::both(dst, dst_stride, src, stride, size, taps, average);
        }

        pub fn inverse4[S: Sample, const KIND: usize][S, KIND](
            coefficients: &mut [S::Coefficient],
            extent: usize,
            dst: &mut [S],
            stride: usize,
        ) {
            scalar::inverse4::<S, KIND>(coefficients, extent, dst, stride);
        }

        pub fn inverse8[S: Sample, const KIND: usize][S, KIND](
            coefficients: &mut [S::Coefficient],
            extent: usize,
            dst: &mut [S],
            stride: usize,
        ) {
            scalar::inverse8::<S, KIND>(coefficients, extent, dst, stride);
        }

        pub fn inverse16[S: Sample, const KIND: usize][S, KIND](
            coefficients: &mut [S::Coefficient],
            extent: usize,
            dst: &mut [S],
            stride: usize,
        ) {
            scalar::inverse16::<S, KIND>(coefficients, extent, dst, stride);
        }

        pub fn inverse32[S: Sample][S](
            coefficients: &mut [S::Coefficient],
            extent: usize,
            dst: &mut [S],
            stride: usize,
        ) {
            scalar::inverse32(coefficients, extent, dst, stride);
        }

        pub fn intra[S: Sample, const N: usize, const MODE: usize][S, N, MODE](
            dst: &mut [S],
            stride: usize,
            above: &[S],
            left: &[S],
        ) {
            scalar::intra::<S, N, MODE>(dst, stride, above, left);
        }

        pub fn filter[S: Sample, const WIDTH: usize][S, WIDTH](
            s: &mut [S],
            stride: usize,
            edge: Edge,
            limits: &[Limits],
        ) {
            scalar::filter::<S, WIDTH>(s, stride, edge, limits);
        }
    }
}

entry! {
    fn copy_block(
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
        average: bool,
    ) {
        copy(dst, dst_stride, src, stride, size, average);
    }

    fn horizontal(
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
        taps: &[i16; 8],
        average: bool,
    ) {
        filter::<8, 0>(dst, dst_stride, src, stride, 1, size, taps, average);
    }

    fn vertical(
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
        taps: &[i16; 8],
        average: bool,
    ) {
        filter::<8, 0>(dst, dst_stride, src, stride, stride, size, taps, average);
    }

    fn both(
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
        taps: [&[i16; 8]; 2],
        average: bool,
    ) {
        // Clearing the room for the largest block takes long.
        if size[0].max(size[1]) <= 16 {
            twice::<16, { 16 * 23 }>(dst, dst_stride, src, stride, size, taps, average);
        } else {
            twice::<64, { 64 * 71 }>(dst, dst_stride, src, stride, size, taps, average);
        }
    }

    fn inverse4[const ROWS: bool, const COLUMNS: bool][ROWS, COLUMNS](
        coefficients: &mut [i16],
        extent: usize,
        dst: &mut [u8],
        stride: usize,
    ) {
        if extent == 1 && !ROWS && !COLUMNS {
            return constant::<4, 4>(coefficients, dst, stride);
        }
        let coefficients = &mut coefficients[..16];
        let mut v = [W8::splat(0); 4];
        let mut y = 0;
        while y < 4 {
            v[y] = W8::load_four(&coefficients[4 * y..]);
            y += 1;
        }
        coefficients.fill(0);
        let v = transpose4(v);
        let v = if ROWS { sine4(v) } else { dct4::<_, false>(v) };
        let v = transpose4(v);
        let v = if COLUMNS { sine4(v) } else { dct4::<_, false>(v) };
        let mut y = 0;
        while y < 4 {
            let dst = &mut dst[y * stride..];
            let v = v[y].shr::<3>().add(W8::splat(1)).shr::<1>();
            v.add(W8::load_four_bytes(dst)).store_four_bytes(dst);
            y += 1;
        }
    }

    fn inverse8[const ROWS: bool, const COLUMNS: bool][ROWS, COLUMNS](
        coefficients: &mut [i16],
        extent: usize,
        dst: &mut [u8],
        stride: usize,
    ) {
        if extent == 1 && !ROWS && !COLUMNS {
            return constant::<8, 5>(coefficients, dst, stride);
        }
        let half = extent <= 4;
        separable::<W8, 8, 64, 4>(
            coefficients,
            extent,
            #[inline(always)]
            |v| match (ROWS, half) {
                (true, _) => sine8(v),
                (_, true) => dct8::<_, true>(v),
                _ => dct8::<_, false>(v),
            },
            #[inline(always)]
            |v| match (COLUMNS, half) {
                (true, _) => sine8(v),
                (_, true) => dct8::<_, true>(v),
                _ => dct8::<_, false>(v),
            },
            dst,
            stride,
        );
    }

    fn inverse16[const ROWS: bool, const COLUMNS: bool][ROWS, COLUMNS](
        coefficients: &mut [i16],
        extent: usize,
        dst: &mut [u8],
        stride: usize,
    ) {
        if extent == 1 && !ROWS && !COLUMNS {
            return constant::<16, 6>(coefficients, dst, stride);
        }
        let half = extent <= 8;
        separable::<Wide, 16, 256, 5>(
            coefficients,
            extent,
            #[inline(always)]
            |v| match (ROWS, half) {
                (true, _) => sine16(v),
                (_, true) => dct16::<_, true>(v),
                _ => dct16::<_, false>(v),
            },
            #[inline(always)]
            |v| match (COLUMNS, half) {
                (true, _) => sine16(v),
                (_, true) => dct16::<_, true>(v),
                _ => dct16::<_, false>(v),
            },
            dst,
            stride,
        );
    }

    fn inverse32(coefficients: &mut [i16], extent: usize, dst: &mut [u8], stride: usize) {
        if extent == 1 {
            return constant::<32, 6>(coefficients, dst, stride);
        }
        let half = extent <= 16;
        separable::<Wide, 32, 1024, 5>(
            coefficients,
            extent,
            #[inline(always)]
            |v| if half { dct32::<_, true>(v) } else { dct32::<_, false>(v) },
            #[inline(always)]
            |v| if half { dct32::<_, true>(v) } else { dct32::<_, false>(v) },
            dst,
            stride,
        );
    }

    fn edges[const WIDTH: usize][WIDTH](
        s: &mut [u8],
        stride: usize,
        edge: Edge,
        limits: &[Limits],
    ) {
        let mut i = 0;
        if edge == Edge::Horizontal {
            while Widest::LANES > 16 && i + 4 <= limits.len() {
                rows::<Widest, 32, WIDTH>(&mut s[8 * i..], stride, &limits[i..]);
                i += 4;
            }
            while i + 2 <= limits.len() {
                rows::<X16, 16, WIDTH>(&mut s[8 * i..], stride, &limits[i..]);
                i += 2;
            }
            if i < limits.len() {
                rows::<X16, 8, WIDTH>(&mut s[8 * i..], stride, &limits[i..]);
            }
            return;
        }
        while i < limits.len() {
            let s = &mut s[8 * i * stride..];
            match WIDTH {
                16 => sixteen_columns(s, stride, &limits[i..]),
                _ => columns::<WIDTH>(s, stride, &limits[i..]),
            }
            i += 2;
        }
    }
}

#[inline(always)]
fn twice<const SIZE: usize, const ROOM: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    taps: [&[i16; 8]; 2],
    average: bool,
) {
    let mut rows = [0; ROOM];
    filter::<8, 0>(&mut rows, SIZE, src, stride, 1, [w, h + 7], taps[0], false);
    filter::<8, 0>(dst, dst_stride, &rows, SIZE, SIZE, [w, h], taps[1], average);
}

impl<W: Words> Lane for W {
    #[inline(always)]
    fn zero() -> Self {
        W::splat(0)
    }
    #[inline(always)]
    fn plus(self, other: Self) -> Self {
        self.add(other)
    }
    #[inline(always)]
    fn minus(self, other: Self) -> Self {
        self.sub(other)
    }
    #[inline(always)]
    fn scale(self, a: i32) -> Self {
        Words::scale(self, a as i16)
    }
    #[inline(always)]
    fn mix(self, a: i32, other: Self, b: i32) -> Self {
        Words::mix(self, a as i16, other, b as i16)
    }
    #[inline(always)]
    fn mix_two(x: Self, a: i32, y: Self, b: i32, z: Self, c: i32, w: Self, d: i32) -> [Self; 2] {
        Words::mix_two([x, y, z, w], [a as i16, b as i16, c as i16, d as i16])
    }
}

#[inline(always)]
fn transpose4([a, b, c, d]: [W8; 4]) -> [W8; 4] {
    let ([a, _], [b, _]) = (a.zip(c), b.zip(d));
    let [a, b] = a.zip(b);
    [a, a.highs(a), b, b.highs(b)]
}

// Only the first coefficient, so the residual is the same everywhere.
#[inline(always)]
fn constant<const N: usize, const SHIFT: u32>(
    coefficients: &mut [i16],
    dst: &mut [u8],
    stride: usize,
) {
    let v = Lane::scale(Lane::scale(coefficients[0], C[16]), C[16]);
    coefficients[0] = 0;
    let v = (i32::from(v) + (1 << (SHIFT - 1))) >> SHIFT;
    let size = v.unsigned_abs().min(255) as u8;
    match N {
        32 if Widest::LANES == 32 => raise::<Widest, N>(dst, stride, v < 0, size, 0),
        32 => {
            raise::<X16, 16>(dst, stride, v < 0, size, 0);
            raise::<X16, 16>(dst, stride, v < 0, size, 16);
            raise::<X16, 16>(&mut dst[16 * stride..], stride, v < 0, size, 0);
            raise::<X16, 16>(&mut dst[16 * stride..], stride, v < 0, size, 16);
        }
        _ => raise::<X16, N>(dst, stride, v < 0, size, 0),
    }
}

#[inline(always)]
fn raise<B: Bytes, const N: usize>(dst: &mut [u8], stride: usize, lower: bool, size: u8, x: usize) {
    let size = B::splat(size);
    let mut y = 0;
    while y < N {
        let dst = &mut dst[y * stride + x..];
        let v = load::<B, N>(dst);
        let v = if lower { v.sub(size) } else { v.add(size) };
        store::<B, N>(v, dst);
        y += 1;
    }
}

// Transform `N` rows, then columns, and add the result. `ALL` is `N`² and
// `SHIFT` one less than what the result is shifted by.
#[inline(always)]
fn separable<W: Words, const N: usize, const ALL: usize, const SHIFT: i32>(
    coefficients: &mut [i16],
    extent: usize,
    rows: impl Fn([W; N]) -> [W; N],
    columns: impl Fn([W; N]) -> [W; N],
    dst: &mut [u8],
    stride: usize,
) {
    let coefficients = &mut coefficients[..ALL];
    let zero = W::splat(0);
    // Groups of rows and columns, of one vector each.
    let groups = N / W::LANES;
    let used = extent.div_ceil(W::LANES);
    let mut lines = [[zero; N]; 4];
    let mut group = 0;
    while group < used {
        let mut v = [zero; N];
        let mut part = 0;
        while part < used {
            let v = &mut v[part * W::LANES..][..W::LANES];
            let mut y = 0;
            while y < W::LANES {
                let at = (group * W::LANES + y) * N + part * W::LANES;
                v[y] = W::load(&coefficients[at..]);
                zero.store(&mut coefficients[at..]);
                y += 1;
            }
            W::transpose(v);
            part += 1;
        }
        let mut v = rows(v);
        let mut part = 0;
        while part < groups {
            let v = &mut v[part * W::LANES..][..W::LANES];
            W::transpose(v);
            lines[part][group * W::LANES..][..W::LANES].copy_from_slice(v);
            part += 1;
        }
        group += 1;
    }
    let mut part = 0;
    while part < groups {
        let v = columns(lines[part]);
        let mut y = 0;
        while y < N {
            let dst = &mut dst[y * stride + part * W::LANES..];
            let v = v[y].shr::<SHIFT>().add(W::splat(1)).shr::<1>();
            // The largest numbers end below 2¹⁰.
            v.add(W::load_bytes(dst)).store_bytes(dst);
            y += 1;
        }
        part += 1;
    }
}

// Average each number with its neighbors up to a distance of `N` - 1, of twice
// as many.
#[inline(always)]
fn smooth<W: Words, const N: usize, const SHIFT: i32>(v: &[W], out: &mut [W]) {
    let mut sum = v[0].mul(W::splat(N as i16 - 1)).add(W::splat(N as i16));
    let mut i = 1;
    while i <= N {
        sum = sum.add(v[i]);
        i += 1;
    }
    let mut i = 1;
    while i < 2 * N - 1 {
        out[i] = sum.add(v[i]).shr::<SHIFT>();
        let next = if i + N < 2 * N { i + N } else { 2 * N - 1 };
        let last = (i + 1).saturating_sub(N);
        sum = sum.add(v[next]).sub(v[last]);
        i += 1;
    }
}

// Replace the inner samples of `v` by smooth ones where the mask is set.
#[inline(always)]
fn smoothen<B: Bytes, const N: usize, const SHIFT: i32>(v: &mut [B], from: &[B], mask: B) {
    let zero = B::Words::splat(0);
    let (mut low, mut high) = ([zero; 16], [zero; 16]);
    let mut i = 0;
    while i < 2 * N {
        [low[i], high[i]] = from[i].widen();
        i += 1;
    }
    let (mut a, mut b) = ([zero; 16], [zero; 16]);
    smooth::<_, N, SHIFT>(&low, &mut a);
    smooth::<_, N, SHIFT>(&high, &mut b);
    let mut i = 1;
    while i < 2 * N - 1 {
        v[i] = v[i].select(B::pack([a[i], b[i]]), mask);
        i += 1;
    }
}

// Filter the samples p7 to q7. The outer ones only matter for a width of 16.
// Returns how many samples can have changed on each side.
#[inline(always)]
fn edge<B: Bytes, const WIDTH: usize>(v: &mut [B; 16], limits: Thresholds<B>) -> usize {
    let old = *v;
    let mask = even([v[4], v[5], v[6], v[7], v[8], v[9], v[10], v[11]], limits);
    if mask.is_zero() {
        return 0;
    }
    let near = [v[6], v[7], v[8], v[9]];
    let [p0, q0] = [v[7], v[8]];
    let one = B::splat(1);
    let mut flat = B::splat(0);
    if WIDTH > 4 {
        let p = v[4].difference(p0).max(v[5].difference(p0));
        let q = v[11].difference(q0).max(v[10].difference(q0));
        let steps = p.max(q).max(v[6].difference(p0)).max(v[9].difference(q0));
        flat = within(steps, one).and(mask);
    }
    if WIDTH == 4 || !mask.unless(flat).is_zero() {
        let detail = detail(near, limits.variance);
        [v[6], v[7], v[8], v[9]] = narrow(near, mask.unless(flat), detail);
    }
    if WIDTH == 4 || flat.is_zero() {
        return 2;
    }
    let mut far = B::splat(0);
    if WIDTH > 8 {
        let mut steps = v[0].difference(p0).max(v[15].difference(q0));
        let mut i = 1;
        while i < 4 {
            steps = steps.max(v[i].difference(p0)).max(v[15 - i].difference(q0));
            i += 1;
        }
        far = within(steps, one).and(flat);
    }
    if WIDTH < 16 || !flat.unless(far).is_zero() {
        smoothen::<B, 4, 3>(&mut v[4..12], &old[4..12], flat.unless(far));
    }
    if WIDTH < 16 || far.is_zero() {
        return 3;
    }
    smoothen::<B, 8, 4>(v, &old, far);
    7
}

// Filter between two rows.
#[inline(always)]
fn rows<B: Bytes, const N: usize, const WIDTH: usize>(
    s: &mut [u8],
    stride: usize,
    limits: &[Limits],
) {
    let before = if WIDTH == 16 { 8 } else { 4 };
    let mut v = [B::splat(0); 16];
    let mut i = 8 - before;
    while i < 8 + before {
        v[i] = load::<B, N>(&s[(i + before - 8) * stride..]);
        i += 1;
    }
    let changed = edge::<B, WIDTH>(&mut v, Thresholds::new(limits));
    let mut i = 8 - changed;
    while i < 8 + changed {
        store::<B, N>(v[i], &mut s[(i + before - 8) * stride..]);
        i += 1;
    }
}

// Stand for rows that are not filtered.
static NONE: [u8; 16] = [0; 16];

// Filter 8 or 16 rows between two columns.
#[inline(always)]
fn columns<const WIDTH: usize>(s: &mut [u8], stride: usize, limits: &[Limits]) {
    let count = if limits.len() > 1 { 16 } else { 8 };
    let mut lines = [&NONE[..]; 16];
    let mut y = 0;
    while y < count {
        lines[y] = &s[y * stride..];
        y += 1;
    }
    let mut v = [X16::splat(0); 16];
    v[4..12].copy_from_slice(&load_columns::<X16>(lines));
    if edge::<X16, WIDTH>(&mut v, Thresholds::new(limits)) == 0 {
        return;
    }
    let mut inner = [X16::splat(0); 8];
    inner.copy_from_slice(&v[4..12]);
    let v = pairs_of_rows(inner);
    let mut y = 0;
    while y < count {
        let pair = v[y / 2];
        pair.store_part::<8>(&mut s[y * stride..]);
        pair.highs(pair).store_part::<8>(&mut s[(y + 1) * stride..]);
        y += 2;
    }
}

#[inline(always)]
fn sixteen_columns(s: &mut [u8], stride: usize, limits: &[Limits]) {
    let count = if limits.len() > 1 { 16 } else { 8 };
    let mut v = [X16::splat(0); 16];
    let mut y = 0;
    while y < count {
        v[y] = X16::load(&s[y * stride..]);
        y += 1;
    }
    shuffle(&mut v, X16::zip, 4);
    if edge::<X16, 16>(&mut v, Thresholds::new(limits)) == 0 {
        return;
    }
    shuffle(&mut v, X16::zip, 4);
    let mut y = 0;
    while y < count {
        v[y].store(&mut s[y * stride..]);
        y += 1;
    }
}

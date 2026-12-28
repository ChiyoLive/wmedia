use super::*;
use crate::vectors::transpose;
use std::marker::PhantomData;

// One coefficient from each of four transforms. The shared butterfly
// schedule constructs zero lanes without a token, so keep the four values
// here and obtain the compile-time token at the arithmetic boundary.
#[derive(Clone, Copy)]
struct Four<S: Sample>([i32; 4], PhantomData<S>);

impl<S: Sample> Four<S> {
    #[inline(always)]
    fn from(v: V<impl Simd>) -> Self {
        Self(v.to_array(), PhantomData)
    }

    #[inline(always)]
    fn values<B: Simd>(self, s: B) -> V<B> {
        V::from_slice(s, &self.0)
    }

    #[inline(always)]
    fn wrap(v: V<impl Simd>) -> Self {
        Self::from(if S::MOST == 255 { (v << 16) >> 16 } else { v })
    }
}

impl<S: Sample> Lane for Four<S> {
    #[inline(always)]
    fn zero() -> Self {
        Self([0; 4], PhantomData)
    }
    #[inline(always)]
    fn plus(self, other: Self) -> Self {
        let s = baseline();
        Self::wrap(self.values(s) + other.values(s))
    }
    #[inline(always)]
    fn minus(self, other: Self) -> Self {
        let s = baseline();
        Self::wrap(self.values(s) - other.values(s))
    }
    #[inline(always)]
    fn scale(self, a: i32) -> Self {
        self.mix(a, Self::zero(), 0)
    }
    #[inline(always)]
    fn mix(self, a: i32, other: Self, b: i32) -> Self {
        Self::mix_two(self, a, other, b, Self::zero(), 0, Self::zero(), 0)[0]
    }
    #[inline(always)]
    fn mix_two(x: Self, a: i32, y: Self, b: i32, z: Self, c: i32, w: Self, d: i32) -> [Self; 2] {
        let s = baseline();
        let [x, y, z, w] = [x, y, z, w].map(|v| v.values(s));
        if S::MOST == 255 {
            // Match saturation of the 8-bit transform for damaged streams.
            let (p, q) = (x * a + y * b, z * c + w * d);
            [p + q, p - q].map(|v| Self::from(((v + 8192) >> 14).clamp(-32768, 32767)))
        } else {
            let (xl, xh) = x.widening_mul(a);
            let (yl, yh) = y.widening_mul(b);
            let (zl, zh) = z.widening_mul(c);
            let (wl, wh) = w.widening_mul(d);
            let (p, q) = (xl + yl, xh + yh);
            let (r, t) = (zl + wl, zh + wh);
            [(p + r, q + t), (p - r, q - t)]
                .map(|(l, h)| Self::from(((l + 8192) >> 14).narrow((h + 8192) >> 14)))
        }
    }
}

// A block with only a DC coefficient has the same residual everywhere.
// Use the same rounding as the full transform after each axis.
fn constant<S: Sample, const N: usize>(
    coefficients: &mut [S::Coefficient],
    shift: u32,
    dst: &mut [S],
    stride: usize,
) {
    let s = baseline();
    let dc = std::mem::take(&mut coefficients[0]).to_i32();
    let dc = Four::<S>::from(V::splat(s, dc)).scale(C[16]).scale(C[16]);
    let offset = (dc.values(s) + (1 << (shift - 1))) >> shift;
    for row in dst.chunks_mut(stride).take(N) {
        for p in row[..N].as_chunks_mut::<4>().0 {
            let value = (read(s, p) + offset).clamp(0, S::MOST);
            store(p, value);
        }
    }
}

type Line<S, const N: usize> = fn([Four<S>; N]) -> [Four<S>; N];

// Row transforms first. Only the upper left extent is read or cleared.
#[inline(always)]
fn separable<S: Sample, const N: usize>(
    coefficients: &mut [S::Coefficient],
    extent: usize,
    rows: Line<S, N>,
    columns: Line<S, N>,
    shift: u32,
    dst: &mut [S],
    stride: usize,
) {
    let s = baseline();
    if extent == 0 {
        return;
    }
    let mut lines = [[0; N]; N];
    let input = coefficients.as_chunks_mut::<N>().0;
    for y in (0..extent).step_by(4) {
        let mut v = [Four::zero(); N];
        for (x, lane) in v[..extent].iter_mut().enumerate() {
            *lane = Four::from(V::from_fn(s, |j| {
                if y + j < extent && y + j < input.len() {
                    std::mem::take(&mut input[y + j][x]).to_i32()
                } else {
                    0
                }
            }));
        }
        for (x, col) in rows(v).into_iter().enumerate() {
            for j in 0..4 {
                lines[y + j][x] = col.0[j];
            }
        }
    }
    for x in (0..N).step_by(4) {
        let v = columns(std::array::from_fn(|y| {
            Four::from(V::from_slice(s, &lines[y][x..x + 4]))
        }));
        for (y, col) in v.into_iter().enumerate() {
            let p = &mut dst[y * stride + x..][..4];
            let residual = (col.values(s) + (1 << (shift - 1))) >> shift;
            store(p, (read(s, p) + residual).clamp(0, S::MOST));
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
    if KIND == 0 && extent == 1 {
        return constant::<S, 4>(coefficients, 4, dst, stride);
    }
    let line: Line<S, 4> = if extent <= 2 {
        dct4::<_, true>
    } else {
        dct4::<_, false>
    };
    let rows = [line, sine4][KIND >> 1];
    let columns = [line, sine4][KIND & 1];
    separable::<S, 4>(coefficients, extent, rows, columns, 4, dst, stride);
}

#[inline(always)]
pub(crate) fn inverse8<S: Sample, const KIND: usize>(
    coefficients: &mut [S::Coefficient],
    extent: usize,
    dst: &mut [S],
    stride: usize,
) {
    if KIND == 0 && extent == 1 {
        return constant::<S, 8>(coefficients, 5, dst, stride);
    }
    let line: Line<S, 8> = if extent <= 4 {
        dct8::<_, true>
    } else {
        dct8::<_, false>
    };
    let rows = [line, sine8][KIND >> 1];
    let columns = [line, sine8][KIND & 1];
    separable::<S, 8>(coefficients, extent, rows, columns, 5, dst, stride);
}

#[inline(always)]
pub(crate) fn inverse16<S: Sample, const KIND: usize>(
    coefficients: &mut [S::Coefficient],
    extent: usize,
    dst: &mut [S],
    stride: usize,
) {
    if KIND == 0 && extent == 1 {
        return constant::<S, 16>(coefficients, 6, dst, stride);
    }
    let line: Line<S, 16> = if extent <= 8 {
        dct16::<_, true>
    } else {
        dct16::<_, false>
    };
    let rows = [line, sine16][KIND >> 1];
    let columns = [line, sine16][KIND & 1];
    separable::<S, 16>(coefficients, extent, rows, columns, 6, dst, stride);
}

#[inline(always)]
pub(crate) fn inverse32<S: Sample>(
    coefficients: &mut [S::Coefficient],
    extent: usize,
    dst: &mut [S],
    stride: usize,
) {
    if extent == 1 {
        return constant::<S, 32>(coefficients, 6, dst, stride);
    }
    let line: Line<S, 32> = if extent <= 16 {
        dct32::<_, true>
    } else {
        dct32::<_, false>
    };
    separable::<S, 32>(coefficients, extent, line, line, 6, dst, stride);
}

/// Lossless 4×4 transform. Discard the low two bits on input only.
pub(crate) fn walsh<S: Sample>(coefficients: &mut [S::Coefficient], dst: &mut [S], stride: usize) {
    fn pass<B: Simd>([a, c, d, b]: [V<B>; 4]) -> [V<B>; 4] {
        let (a, d) = (a + c, d - b);
        let e = (a - d) >> 1;
        let (b, c) = (e - b, e - c);
        [a - b, b, c, d + c]
    }
    let s = baseline();
    let mut rows = [V::splat(s, 0); 4];
    for (row, input) in rows.iter_mut().zip(coefficients.as_chunks_mut::<4>().0) {
        *row = V::from_fn(s, |i| input[i].to_i32()) >> 2;
        input.fill(S::Coefficient::default());
    }
    let result = pass(transpose(pass(transpose(rows))));
    for (y, v) in result.into_iter().enumerate() {
        let row = &mut dst[y * stride..][..4];
        store(row, (read(s, row) + v).clamp(0, S::MOST));
    }
}

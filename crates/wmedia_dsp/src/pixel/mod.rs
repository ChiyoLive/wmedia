//! Kernels shared by image converters. RGB and YUV components use byte units.

use fearless_simd::{f32x4 as F, i32x4, prelude::*};

#[cfg(not(target_arch = "x86_64"))]
use fearless_simd::u8x16 as U;
#[cfg(target_arch = "x86_64")]
use fearless_simd::u8x32 as U;

#[cfg(target_arch = "x86_64")]
const WIDTH: usize = 32;
#[cfg(not(target_arch = "x86_64"))]
const WIDTH: usize = 16;

mod layout;
pub use layout::Layout;

/// Clamp to a byte after rounding to nearest (positive ties up).
#[inline]
pub fn quantize(value: f32) -> u8 {
    (value + 0.5) as u8
}

/// A linear filter at one position along a single axis.
#[derive(Clone, Copy)]
pub struct Tap {
    samples: [u32; 2],
    right: f32,
}

impl Tap {
    /// Source position in sample units. Integers denote sample centers.
    /// Repeat the nearest sample outside the image. Length must be positive.
    pub fn linear(at: f64, length: usize) -> Self {
        let last = (length - 1) as u32;
        let x = at.clamp(0., last as f64);
        let left = x as u32;
        Self {
            samples: [left, left.saturating_add(1).min(last)],
            right: (x - left as f64) as f32,
        }
    }
}

/// Filter four columns at the same height. Each channel holds four independent
/// pixels. Repeated column indices are valid, including in a short final group.
#[inline(always)]
pub fn sample<S: Simd, const N: usize>(
    s: S,
    x: [Tap; 4],
    y: Tap,
    read: impl Fn([usize; 4], usize) -> [F<S>; N],
) -> [F<S>; N] {
    let left = x.map(|t| t.samples[0] as usize);
    let right = x.map(|t| t.samples[1] as usize);
    let w = F::from_fn(s, |i| x[i].right);
    let [top, bottom] = y.samples.map(|row| {
        let a = read(left, row as usize);
        let b = read(right, row as usize);
        std::array::from_fn::<_, N, _>(|i| a[i] + (b[i] - a[i]) * w)
    });
    std::array::from_fn(|i| top[i] + (bottom[i] - top[i]) * y.right)
}

/// Four coefficients of a Catmull-Rom cubic convolution (a = -0.5).
#[derive(Clone, Copy)]
pub struct Cubic {
    samples: [u32; 4],
    weights: [f32; 4],
}

impl Cubic {
    /// Filter at a source sample coordinate, repeating border samples.
    /// The axis must contain at least one sample and fit in a u32.
    pub fn new(at: f64, length: usize) -> Self {
        let x = at.floor();
        let t = at - x;
        let weights = [
            -0.5 * t * (1. - t) * (1. - t),
            1. + t * t * (1.5 * t - 2.5),
            0.5 * t * (1. + t * (4. - 3. * t)),
            -0.5 * t * t * (1. - t),
        ]
        .map(|w| w as f32);
        let samples =
            std::array::from_fn(|i| (x + i as f64 - 1.).clamp(0., (length - 1) as f64) as u32);
        Self { samples, weights }
    }
}

// Difference form preserves constant fields exactly. Keep the horizontal
// and vertical evaluation order identical for all vector backends.
#[inline(always)]
fn weighted<S: Simd, const N: usize>(
    [a, b, c, d]: [[F<S>; N]; 4],
    [p, r, t]: [F<S>; 3],
) -> [F<S>; N] {
    std::array::from_fn(|i| b[i] + (a[i] - b[i]) * p + (c[i] - b[i]) * r + (d[i] - b[i]) * t)
}

/// Filter four columns with separable Catmull-Rom weights. May overshoot at edges.
#[inline(always)]
pub fn cubic<S: Simd, const N: usize>(
    s: S,
    x: [Cubic; 4],
    y: Cubic,
    read: impl Fn([usize; 4], usize) -> [F<S>; N],
) -> [F<S>; N] {
    let horizontal = [0, 2, 3].map(|j| F::from_fn(s, |i| x[i].weights[j]));
    let rows = y.samples.map(|row| {
        weighted(
            std::array::from_fn(|j| read(x.map(|t| t.samples[j] as usize), row as usize)),
            horizontal,
        )
    });
    weighted(rows, [0, 2, 3].map(|i| F::splat(s, y.weights[i])))
}

/// Forward and inverse non-constant luminance transforms for nonlinear components.
#[derive(Clone, Copy)]
pub struct Matrix {
    kr: f32,
    kb: f32,
    offset: f32,
    scale: f32,
    blue: f32,
    red: f32,
}

impl Matrix {
    /// Select BT.709 (1) BT.601 (5 or 6) or BT.2020 NCL (9) by H.273 code point.
    pub fn new(code: u8, full: bool) -> Option<Self> {
        let (kr, kb) = match code {
            1 => (0.2126, 0.0722),
            5 | 6 => (0.299, 0.114),
            9 => (0.2627, 0.0593),
            _ => return None,
        };
        let excursion = if full { 0.5 } else { 112. / 255. };
        Some(Self {
            kr,
            kb,
            offset: if full { 0. } else { 16. },
            scale: if full { 1. } else { 219. / 255. },
            blue: excursion / (1. - kb),
            red: excursion / (1. - kr),
        })
    }

    /// Convert RGB to continuous Y, Cb and Cr. Average chroma before quantization.
    #[inline(always)]
    pub fn yuv<S: Simd>(self, [r, g, b]: [F<S>; 3]) -> [F<S>; 3] {
        let l = g + (r - g) * self.kr + (b - g) * self.kb;
        [
            l * self.scale + self.offset,
            (b - l) * self.blue + 128.,
            (r - l) * self.red + 128.,
        ]
    }

    /// Convert four Y, Cb and Cr samples to continuous full-range RGB.
    #[inline(always)]
    pub fn rgb<S: Simd>(self, [y, u, v]: [F<S>; 3]) -> [F<S>; 3] {
        let l = (y - self.offset) / self.scale;
        let db = (u - 128.) / self.blue;
        let dr = (v - 128.) / self.red;
        [
            l + dr,
            l - (dr * self.kr + db * self.kb) / (1. - self.kr - self.kb),
            l + db,
        ]
    }
}

/// Swap red and blue in a complete row of RGBA or BGRA pixels, preserving
/// hidden colors and alpha exactly.
#[inline(always)]
pub fn swap_rb<S: Simd>(s: S, src: &[u8], dst: &mut [u8]) {
    assert_eq!(src.len(), dst.len());
    assert!(src.len().is_multiple_of(4));
    let (src, tail) = src.as_chunks::<WIDTH>();
    let (dst, rest) = dst.as_chunks_mut::<WIDTH>();
    const SWAP: [u8; 16] = [2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15];
    let swap = U::from_fn(s, |i| SWAP[i % 16]);
    for (a, b) in src.iter().zip(dst) {
        U::from_slice(s, a)
            .swizzle_dyn_within_blocks(swap)
            .store_slice(b);
    }
    for (&[r, g, b, a], pixel) in tail
        .as_chunks::<4>()
        .0
        .iter()
        .zip(rest.as_chunks_mut::<4>().0)
    {
        *pixel = [b, g, r, a];
    }
}

/// Load four RGBA or BGRA pixels in byte order, dropping alpha.
#[inline(always)]
pub fn unpack<S: Simd>(s: S, src: &[u8; 16], bgr: bool) -> [F<S>; 3] {
    let pixel = i32x4::from_fn(s, |i| {
        i32::from_le_bytes(src[4 * i..4 * i + 4].try_into().unwrap())
    });
    let r = (pixel & 255).to_float();
    let g = ((pixel >> 8u32) & 255).to_float();
    let b = ((pixel >> 16u32) & 255).to_float();
    if bgr { [b, g, r] } else { [r, g, b] }
}

/// Round to byte codes in wide lanes before packing.
#[inline(always)]
pub fn codes<S: Simd>(v: F<S>) -> i32x4<S> {
    (v + 0.5).max(0.).min(255.).to_int()
}

/// Store up to four complete RGBA or BGRA pixels, leaving no extra bytes.
#[inline(always)]
pub fn store<S: Simd>(dst: &mut [u8], [r, g, b, a]: [F<S>; 4], bgr: bool) {
    assert!(dst.len() <= 16 && dst.len().is_multiple_of(4));
    let (lo, hi) = if bgr { (b, r) } else { (r, b) };
    let packed = codes(lo) | (codes(g) << 8u32) | (codes(hi) << 16u32) | (codes(a) << 24u32);
    for (i, pixel) in dst.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *pixel = packed[i].to_le_bytes();
    }
}

/// Reduce two equal source rows to one row at half width. The sum with
/// rounding bias fits in ten bits, so narrowing never loses a high bit.
#[inline(always)]
pub fn half_row<S: Simd>(s: S, top: &[u8], bottom: &[u8], out: &mut [u8]) {
    let w = out.len();
    assert_eq!(top.len(), 2 * w);
    assert_eq!(bottom.len(), 2 * w);
    let block = |i: usize| {
        let a = U::from_slice(s, &top[i..i + WIDTH]).pairwise_widening_add();
        let b = U::from_slice(s, &bottom[i..i + WIDTH]).pairwise_widening_add();
        (a + b + 2) >> 2u32
    };
    for (i, group) in out.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
        let x = 2 * i * WIDTH;
        block(x).narrow(block(x + WIDTH)).store_slice(group);
    }
    for (x, dst) in out.iter_mut().enumerate().skip(w / WIDTH * WIDTH) {
        let sum = |p: &[u8]| u16::from(p[2 * x]) + u16::from(p[2 * x + 1]);
        *dst = ((sum(top) + sum(bottom) + 2) >> 2) as u8;
    }
}

use crate::pixel::Matrix;
use fearless_simd::{f32x4 as F, i32x4, prelude::*};

/// Clamp to a byte after rounding to nearest (positive ties up).
#[inline]
pub fn quantize(value: f32) -> u8 {
    (value + 0.5) as u8
}

impl Matrix {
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

//! Kernels shared by image converters. RGB and YUV components use byte units.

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

    #[inline]
    fn apply<const N: usize>(self, mut read: impl FnMut(usize) -> [f32; N]) -> [f32; N] {
        let [l, r] = self.samples;
        let a = read(l as usize);
        let b = read(r as usize);
        std::array::from_fn(|i| a[i] + self.right * (b[i] - a[i]))
    }
}

/// Interpolate N components at once, horizontally first. No intermediate rounding.
#[inline]
pub fn sample<const N: usize>(x: Tap, y: Tap, read: impl Fn(usize, usize) -> [f32; N]) -> [f32; N] {
    y.apply(|row| x.apply(|col| read(col, row)))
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
    /// Select BT.709 (1) or BT.601 (5 or 6) by H.273 code point.
    pub fn new(code: u8, full: bool) -> Option<Self> {
        let (kr, kb) = match code {
            1 => (0.2126, 0.0722),
            5 | 6 => (0.299, 0.114),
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
    #[inline]
    pub fn yuv(self, [r, g, b]: [f32; 3]) -> [f32; 3] {
        let l = g + self.kr * (r - g) + self.kb * (b - g);
        [
            self.offset + self.scale * l,
            128. + self.blue * (b - l),
            128. + self.red * (r - l),
        ]
    }

    /// Convert Y, Cb and Cr to continuous full-range RGB.
    #[inline]
    pub fn rgb(self, [y, u, v]: [f32; 3]) -> [f32; 3] {
        let l = (y - self.offset) / self.scale;
        let db = (u - 128.) / self.blue;
        let dr = (v - 128.) / self.red;
        [
            l + dr,
            l - (self.kr * dr + self.kb * db) / (1. - self.kr - self.kb),
            l + db,
        ]
    }
}

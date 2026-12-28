#[cfg(not(target_arch = "x86_64"))]
pub(super) use fearless_simd::u8x16 as U;
#[cfg(target_arch = "x86_64")]
pub(super) use fearless_simd::u8x32 as U;

#[cfg(target_arch = "x86_64")]
pub(super) const WIDTH: usize = 32;
#[cfg(not(target_arch = "x86_64"))]
pub(super) const WIDTH: usize = 16;

/// A linear filter at one position along a single axis.
#[derive(Clone, Copy)]
pub struct Tap {
    pub(super) samples: [u32; 2],
    pub(super) right: f32,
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

/// Four coefficients of a Catmull-Rom cubic convolution (a = -0.5).
#[derive(Clone, Copy)]
pub struct Cubic {
    pub(super) samples: [u32; 4],
    pub(super) weights: [f32; 4],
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

/// Forward and inverse non-constant luminance transforms for nonlinear components.
#[derive(Clone, Copy)]
pub struct Matrix {
    pub(super) kr: f32,
    pub(super) kb: f32,
    pub(super) offset: f32,
    pub(super) scale: f32,
    pub(super) blue: f32,
    pub(super) red: f32,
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
}

/// Borrowed horizontal and vertical taps prepared for one plane.
#[derive(Clone, Copy)]
pub enum Grid<'a> {
    /// Bilinear interpolation.
    Linear(&'a [Tap], &'a [Tap]),
    /// Catmull-Rom interpolation.
    Cubic(&'a [Cubic], &'a [Cubic]),
}

/// One operation on validated planes. RGB bytes are RGBA unless the
/// corresponding BGR flag is set. YUV 4:2:0 uses I420 or NV12 plane order.
#[derive(Clone, Copy)]
pub enum Conversion<'a> {
    /// Halve all three I420 planes with one rounding of each 2×2 mean.
    /// Both output dimensions must be even.
    HalfI420,
    /// Swap red and blue without changing alpha or hidden color.
    Swap,
    /// Resize packed RGBA with straight alpha. Optionally swap red and blue.
    Packed {
        /// Sample packed pixels at output centers.
        full: Grid<'a>,
        /// Exchange red and blue after filtering.
        swap: bool,
    },
    /// Resize 4:2:0 and optionally change its plane layout.
    Planar {
        /// One position per output luma sample.
        full: Grid<'a>,
        /// One position per output chroma pair.
        chroma: Grid<'a>,
    },
    /// Read packed RGB, optionally resize it and write 4:2:0.
    ToYuv {
        /// Resize before conversion, or read the original pixels directly.
        full: Option<Grid<'a>>,
        /// Matrix and range for the output.
        matrix: Matrix,
        /// Input bytes are in BGRA order.
        bgr: bool,
    },
    /// Read 4:2:0 with optional planar alpha and write packed RGB.
    ToRgb {
        /// Resize luma, or premultiplied color and alpha for YUVA.
        full: Option<Grid<'a>>,
        /// Sample chroma at output centers, or at source luma centers for YUVA.
        chroma: Grid<'a>,
        /// Matrix and range of the input.
        matrix: Matrix,
        /// Write BGRA instead of RGBA.
        bgr: bool,
    },
    /// Read packed Y0 U Y1 V and write packed RGB.
    Yuy2 {
        /// One luma position per output pixel.
        full: Grid<'a>,
        /// One chroma position per output pixel, with half-width source chroma.
        chroma: Grid<'a>,
        /// Matrix and range of the input.
        matrix: Matrix,
        /// Write BGRA instead of RGBA.
        bgr: bool,
    },
}

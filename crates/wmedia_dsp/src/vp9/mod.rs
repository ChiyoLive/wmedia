//! VP9 kernels that work directly on a picture. The results are those of the
//! specification.
//!
//! Ported in part from libvpx 1.17.0: `vpx_dsp/vpx_convolve.c`,
//! `inv_txfm.c`, `intrapred.c` and `loopfilter.c`, and `vp9/common/vp9_idct.c`
//! and `vp9_filter.c`. See `LICENSE-libvpx`.

mod dispatch;
pub(crate) mod portable;
pub(crate) mod transform;
pub use dispatch::Vp9Fns;
#[allow(unused_imports)]
pub(crate) use dispatch::table;

pub use crate::edge::{Edge, Limits};

/// Rows and columns that a source window has before the block.
pub const BEFORE: usize = 3;
/// Rows and columns that a source window has more than the block.
pub const AROUND: usize = 7;

/// Taps for each sixteenth of a sample.
pub type Taps = [[i16; 8]; 16];

/// Interpolation filters, with the numbers of the bitstream.
pub static FILTERS: [Taps; 4] = [
    // Regular.
    [
        [0, 0, 0, 128, 0, 0, 0, 0],
        [0, 1, -5, 126, 8, -3, 1, 0],
        [-1, 3, -10, 122, 18, -6, 2, 0],
        [-1, 4, -13, 118, 27, -9, 3, -1],
        [-1, 4, -16, 112, 37, -11, 4, -1],
        [-1, 5, -18, 105, 48, -14, 4, -1],
        [-1, 5, -19, 97, 58, -16, 5, -1],
        [-1, 6, -19, 88, 68, -18, 5, -1],
        [-1, 6, -19, 78, 78, -19, 6, -1],
        [-1, 5, -18, 68, 88, -19, 6, -1],
        [-1, 5, -16, 58, 97, -19, 5, -1],
        [-1, 4, -14, 48, 105, -18, 5, -1],
        [-1, 4, -11, 37, 112, -16, 4, -1],
        [-1, 3, -9, 27, 118, -13, 4, -1],
        [0, 2, -6, 18, 122, -10, 3, -1],
        [0, 1, -3, 8, 126, -5, 1, 0],
    ],
    // Smooth.
    [
        [0, 0, 0, 128, 0, 0, 0, 0],
        [-3, -1, 32, 64, 38, 1, -3, 0],
        [-2, -2, 29, 63, 41, 2, -3, 0],
        [-2, -2, 26, 63, 43, 4, -4, 0],
        [-2, -3, 24, 62, 46, 5, -4, 0],
        [-2, -3, 21, 60, 49, 7, -4, 0],
        [-1, -4, 18, 59, 51, 9, -4, 0],
        [-1, -4, 16, 57, 53, 12, -4, -1],
        [-1, -4, 14, 55, 55, 14, -4, -1],
        [-1, -4, 12, 53, 57, 16, -4, -1],
        [0, -4, 9, 51, 59, 18, -4, -1],
        [0, -4, 7, 49, 60, 21, -3, -2],
        [0, -4, 5, 46, 62, 24, -3, -2],
        [0, -4, 4, 43, 63, 26, -2, -2],
        [0, -3, 2, 41, 63, 29, -2, -2],
        [0, -3, 1, 38, 64, 32, -1, -3],
    ],
    // Sharp.
    [
        [0, 0, 0, 128, 0, 0, 0, 0],
        [-1, 3, -7, 127, 8, -3, 1, 0],
        [-2, 5, -13, 125, 17, -6, 3, -1],
        [-3, 7, -17, 121, 27, -10, 5, -2],
        [-4, 9, -20, 115, 37, -13, 6, -2],
        [-4, 10, -23, 108, 48, -16, 8, -3],
        [-4, 10, -24, 100, 59, -19, 9, -3],
        [-4, 11, -24, 90, 70, -21, 10, -4],
        [-4, 11, -23, 80, 80, -23, 11, -4],
        [-4, 10, -21, 70, 90, -24, 11, -4],
        [-3, 9, -19, 59, 100, -24, 10, -4],
        [-3, 8, -16, 48, 108, -23, 10, -4],
        [-2, 6, -13, 37, 115, -20, 9, -4],
        [-2, 5, -10, 27, 121, -17, 7, -3],
        [-1, 3, -6, 17, 125, -13, 5, -2],
        [0, 1, -3, 8, 127, -7, 3, -1],
    ],
    // Bilinear.
    [
        [0, 0, 0, 128, 0, 0, 0, 0],
        [0, 0, 0, 120, 8, 0, 0, 0],
        [0, 0, 0, 112, 16, 0, 0, 0],
        [0, 0, 0, 104, 24, 0, 0, 0],
        [0, 0, 0, 96, 32, 0, 0, 0],
        [0, 0, 0, 88, 40, 0, 0, 0],
        [0, 0, 0, 80, 48, 0, 0, 0],
        [0, 0, 0, 72, 56, 0, 0, 0],
        [0, 0, 0, 64, 64, 0, 0, 0],
        [0, 0, 0, 56, 72, 0, 0, 0],
        [0, 0, 0, 48, 80, 0, 0, 0],
        [0, 0, 0, 40, 88, 0, 0, 0],
        [0, 0, 0, 32, 96, 0, 0, 0],
        [0, 0, 0, 24, 104, 0, 0, 0],
        [0, 0, 0, 16, 112, 0, 0, 0],
        [0, 0, 0, 8, 120, 0, 0, 0],
    ],
];

/// Kinds of the intra prediction, with the numbers of the bitstream. The last
/// three replace DC when an edge is missing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Intra {
    /// Mean of both edges.
    Dc,
    /// Repeats the row above.
    Vertical,
    /// Repeats the column to the left.
    Horizontal,
    /// Down to the left with 45 degrees.
    D45,
    /// Down to the right with 45 degrees.
    D135,
    /// Down to the right, steeper.
    D117,
    /// Down to the right, flatter.
    D153,
    /// Up to the right, flatter.
    D207,
    /// Down to the left, steeper.
    D63,
    /// Left plus above minus the corner.
    TrueMotion,
    /// Mean of the column to the left.
    DcLeft,
    /// Mean of the row above.
    DcAbove,
    /// The middle of the range.
    Gray,
}

/// A coefficient before the inverse transform.
pub trait Coefficient: Copy + Default + Send + Sync + 'static {
    /// Keep what fits.
    fn from_i32(v: i32) -> Self;
    /// The value.
    fn to_i32(self) -> i32;
}

impl Coefficient for i16 {
    #[inline(always)]
    fn from_i32(v: i32) -> Self {
        v as i16
    }
    #[inline(always)]
    fn to_i32(self) -> i32 {
        self.into()
    }
}

impl Coefficient for i32 {
    #[inline(always)]
    fn from_i32(v: i32) -> Self {
        v
    }
    #[inline(always)]
    fn to_i32(self) -> i32 {
        self
    }
}

/// A sample of 8 bits as `u8` or of 10 bits as `u16`.
pub trait Sample: Copy + Default + Send + Sync + 'static {
    /// What the inverse transform works with.
    type Coefficient: Coefficient;
    /// The largest value.
    const MOST: i32;
    /// The lower bits.
    fn from_i32(v: i32) -> Self;
    /// The value.
    fn to_i32(self) -> i32;
    /// Kernels for the current processor.
    fn kernels() -> &'static Vp9Fns<Self>;
}

impl Sample for u8 {
    type Coefficient = i16;
    const MOST: i32 = 255;
    #[inline(always)]
    fn from_i32(v: i32) -> Self {
        v as u8
    }
    #[inline(always)]
    fn to_i32(self) -> i32 {
        self.into()
    }
    fn kernels() -> &'static Vp9Fns<u8> {
        crate::simd::vp9().map_or(Vp9Fns::portable(), |fns| fns.0)
    }
}

impl Sample for u16 {
    type Coefficient = i32;
    const MOST: i32 = 1023;
    #[inline(always)]
    fn from_i32(v: i32) -> Self {
        v as u16
    }
    #[inline(always)]
    fn to_i32(self) -> i32 {
        self.into()
    }
    fn kernels() -> &'static Vp9Fns<u16> {
        crate::simd::vp9().map_or(Vp9Fns::portable(), |fns| fns.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_bilinear_tracks_the_input_grid_including_a_short_tail() {
        // The ramp rises by two per column and 32 per row. Starting half
        // a pixel in, each step covers 1.5 columns and two rows.
        let src: [u16; 160] = std::array::from_fn(|i| 2 * i as u16);
        let mut dst = [999; 12];
        Vp9Fns::<u16>::portable().predict_scaled(
            &mut dst,
            6,
            &src,
            16,
            [5, 2],
            &FILTERS[3],
            [8, 8],
            [24, 32],
            false,
        );
        assert_eq!(
            dst,
            [119, 122, 125, 128, 131, 999, 183, 186, 189, 192, 195, 999]
        );
    }

    #[test]
    fn ten_bit_dc_transform_preserves_precision_and_clears_only_the_extent() {
        let mut c = [-1; 16];
        c[0] = 25_600;
        let mut dst = [0; 16];
        dst[0] = 256;
        Vp9Fns::<u16>::portable().inverse(0, 0, &mut c, 1, &mut dst, 4);
        assert_eq!(c[0], 0);
        assert_eq!(c[1..], [-1; 15]);
        assert_eq!(dst[0], 1023);
        assert_eq!(dst[1..], [800; 15]);
    }

    #[test]
    fn wide_filter_smooths_only_the_eligible_lines() {
        let mut pixels: [u8; 128] = std::array::from_fn(|i| match (i / 16 % 2, i % 16) {
            (_, 0..=7) => 100,
            (0, _) => 116,
            _ => 250,
        });
        let limit = Limits {
            edge: 60,
            interior: 8,
            variance: 3,
        };
        Vp9Fns::<u8>::portable().filter(&mut pixels, 16, Edge::Vertical, 16, &[limit]);
        for pair in pixels.as_chunks::<32>().0 {
            assert_eq!(
                pair[..16],
                [
                    100, 101, 102, 103, 104, 105, 106, 107, 109, 110, 111, 112, 113, 114, 115, 116
                ]
            );
            assert_eq!(pair[16..24], [100; 8]);
            assert_eq!(pair[24..], [250; 8]);
        }
    }
}

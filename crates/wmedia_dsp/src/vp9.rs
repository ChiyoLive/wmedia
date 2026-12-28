//! VP9 kernels that work directly on a picture. The results are those of the
//! specification.
//!
//! Ported in part from libvpx 1.17.0: `vpx_dsp/vpx_convolve.c`,
//! `inv_txfm.c`, `intrapred.c` and `loopfilter.c`, and `vp9/common/vp9_idct.c`
//! and `vp9_filter.c`. See `LICENSE-libvpx`.
pub(crate) mod scalar;
pub(crate) mod transform;

use transform::Lane;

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
    type Coefficient: Coefficient + Lane;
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
        crate::simd::vp9().map_or(Vp9Fns::scalar(), |fns| fns.0)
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
        crate::simd::vp9().map_or(Vp9Fns::scalar(), |fns| fns.1)
    }
}

// Destination and source with their strides, the size and whether to average
// with the destination.
pub(crate) type Move<S> = fn(&mut [S], usize, &[S], usize, [usize; 2], bool);
pub(crate) type Filtered<S> = fn(&mut [S], usize, &[S], usize, [usize; 2], &[i16; 8], bool);
pub(crate) type FilteredTwice<S> =
    fn(&mut [S], usize, &[S], usize, [usize; 2], [&[i16; 8]; 2], bool);
pub(crate) type Inverse<S> = fn(&mut [<S as Sample>::Coefficient], usize, &mut [S], usize);
pub(crate) type Predict<S> = fn(&mut [S], usize, &[S], &[S]);
pub(crate) type Filter<S> = fn(&mut [S], usize, Edge, &[Limits]);

/// Kernels for one instruction set.
///
/// Sizes and strides are checked by slicing. A slice that is too short for a
/// block panics.
pub struct Vp9Fns<S: Sample> {
    pub(crate) copy: Move<S>,
    pub(crate) horizontal: Filtered<S>,
    pub(crate) vertical: Filtered<S>,
    pub(crate) both: FilteredTwice<S>,
    // By size and kind. The largest has only one.
    pub(crate) inverse: [[Inverse<S>; 4]; 4],
    // By size and kind.
    pub(crate) intra: [[Predict<S>; 13]; 4],
    // By width.
    pub(crate) filter: [Filter<S>; 3],
}

/// A table of kernels for samples of the type `$s`.
macro_rules! table {
    ($k:ident, $s:ty) => {
        Vp9Fns {
            copy: $k::copy::<$s>,
            horizontal: $k::horizontal::<$s>,
            vertical: $k::vertical::<$s>,
            both: $k::both::<$s>,
            inverse: [
                [
                    $k::inverse4::<$s, 0>,
                    $k::inverse4::<$s, 1>,
                    $k::inverse4::<$s, 2>,
                    $k::inverse4::<$s, 3>,
                ],
                [
                    $k::inverse8::<$s, 0>,
                    $k::inverse8::<$s, 1>,
                    $k::inverse8::<$s, 2>,
                    $k::inverse8::<$s, 3>,
                ],
                [
                    $k::inverse16::<$s, 0>,
                    $k::inverse16::<$s, 1>,
                    $k::inverse16::<$s, 2>,
                    $k::inverse16::<$s, 3>,
                ],
                [$k::inverse32::<$s>; 4],
            ],
            intra: [
                table!(@intra $k, $s, 4),
                table!(@intra $k, $s, 8),
                table!(@intra $k, $s, 16),
                table!(@intra $k, $s, 32),
            ],
            filter: [
                $k::filter::<$s, 4>,
                $k::filter::<$s, 8>,
                $k::filter::<$s, 16>,
            ],
        }
    };
    (@intra $k:ident, $s:ty, $n:literal) => {
        table!(@intra $k, $s, $n, 0 1 2 3 4 5 6 7 8 9 10 11 12)
    };
    (@intra $k:ident, $s:ty, $n:literal, $($mode:literal)*) => {
        [$($k::intra::<$s, $n, $mode>),*]
    };
}
// Targets without vectors only have the portable table.
#[allow(unused_imports)]
pub(crate) use table;

impl<S: Sample> Vp9Fns<S> {
    const SCALAR: Self = table!(scalar, S);

    /// The reference kernels.
    pub fn scalar() -> &'static Self {
        const { &Self::SCALAR }
    }

    /// Predict a block of up to 64×64 samples from another picture. The source
    /// begins [BEFORE] rows and columns before the block and is [AROUND] rows
    /// and columns larger. The phase is horizontal, then vertical, in
    /// sixteenths. With `average`, the mean with the destination is stored.
    #[inline]
    pub fn predict(
        &self,
        dst: &mut [S],
        dst_stride: usize,
        src: &[S],
        stride: usize,
        size: [usize; 2],
        taps: &Taps,
        phase: [u8; 2],
        average: bool,
    ) {
        let [x, y] = phase.map(|p| usize::from(p & 15));
        let above = BEFORE * stride;
        match [x > 0, y > 0] {
            [false, false] => {
                let src = &src[above + BEFORE..];
                (self.copy)(dst, dst_stride, src, stride, size, average);
            }
            [true, false] => {
                let src = &src[above..];
                (self.horizontal)(dst, dst_stride, src, stride, size, &taps[x], average);
            }
            [false, true] => {
                let src = &src[BEFORE..];
                (self.vertical)(dst, dst_stride, src, stride, size, &taps[y], average);
            }
            [true, true] => {
                let taps = [&taps[x], &taps[y]];
                (self.both)(dst, dst_stride, src, stride, size, taps, average);
            }
        }
    }

    /// Predict a block from a picture of another size. `step` is the distance
    /// of the samples there in sixteenths, up to 32. The source has as many
    /// rows and columns as the steps cover and [AROUND] more.
    pub fn predict_scaled(
        &self,
        dst: &mut [S],
        dst_stride: usize,
        src: &[S],
        stride: usize,
        size: [usize; 2],
        taps: &Taps,
        phase: [u8; 2],
        step: [u8; 2],
        average: bool,
    ) {
        let phase = phase.map(|p| usize::from(p & 15));
        let step = step.map(|s| usize::from(s.min(32)));
        scalar::scaled(
            dst, dst_stride, src, stride, size, taps, phase, step, average,
        );
    }

    /// Transform a block of 4×4 << `size` coefficients and add it. The kind is
    /// 1 with sines in the columns, 2 with sines in the rows and 3 with both.
    /// All coefficients are in the first `extent` rows and columns, and become
    /// zero.
    #[inline]
    pub fn inverse(
        &self,
        size: usize,
        kind: usize,
        coefficients: &mut [S::Coefficient],
        extent: usize,
        dst: &mut [S],
        stride: usize,
    ) {
        (self.inverse[size][kind])(coefficients, extent, dst, stride);
    }

    /// The same for the lossless transform of 4×4 coefficients.
    pub fn walsh(&self, coefficients: &mut [S::Coefficient], dst: &mut [S], stride: usize) {
        scalar::walsh(coefficients, dst, stride);
    }

    /// Predict a block of 4×4 << `size` samples from its edges. `above` begins
    /// with the corner and has twice as many samples as the block is wide.
    #[inline]
    pub fn intra(
        &self,
        size: usize,
        kind: Intra,
        dst: &mut [S],
        stride: usize,
        above: &[S],
        left: &[S],
    ) {
        (self.intra[size][kind as usize])(dst, stride, above, left);
    }

    /// Filter an edge, eight samples for each entry of `limits`. The filter
    /// changes up to `width` / 2 samples on each side, with a width of 4, 8 or
    /// 16. `s` begins eight samples before the edge with the last and four
    /// samples before it with the others.
    #[inline]
    pub fn filter(&self, s: &mut [S], stride: usize, edge: Edge, width: usize, limits: &[Limits]) {
        (self.filter[width / 8])(s, stride, edge, limits);
    }
}

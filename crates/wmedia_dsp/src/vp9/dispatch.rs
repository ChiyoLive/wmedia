use super::*;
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
    const PORTABLE: Self = table!(portable, S);

    /// The reference kernels.
    pub fn portable() -> &'static Self {
        const { &Self::PORTABLE }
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
        portable::scaled(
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
        portable::walsh(coefficients, dst, stride);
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

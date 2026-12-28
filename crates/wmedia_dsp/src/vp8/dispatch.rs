use super::{Edge, Limits, portable::*};
// Destination and source with their strides, the size and the phase.
pub(crate) type Predict = fn(&mut [u8], usize, &[u8], usize, [usize; 2], [u8; 2]);

pub(crate) type Filter = fn(&mut [u8], usize, Limits);
pub(crate) type FilterPair = fn(&mut [u8], &mut [u8], usize, Limits);

/// Kernels for one instruction set.
///
/// Sizes and strides are checked by slicing. A slice that is too short for a
/// block panics.
pub struct Vp8Fns {
    pub(crate) six_tap: Predict,
    pub(crate) bilinear: Predict,
    pub(crate) add: fn(&mut [u8], usize, &[i16; 16]),
    pub(crate) add_pair: fn(&mut [u8], usize, &[i16; 32]),
    pub(crate) walsh: fn(&[i16; 16]) -> [i16; 16],
    // By direction, first for the edges of blocks, then of macroblocks.
    pub(crate) luma: [[Filter; 2]; 2],
    pub(crate) chroma: [[FilterPair; 2]; 2],
    pub(crate) simple: [Filter; 2],
}

static PORTABLE: Vp8Fns = Vp8Fns {
    six_tap,
    bilinear,
    add,
    add_pair,
    walsh,
    luma: [
        [edge::<true, false, 16>, edge::<true, true, 16>],
        [edge::<false, false, 16>, edge::<false, true, 16>],
    ],
    chroma: [
        [edge_pair::<true, false>, edge_pair::<true, true>],
        [edge_pair::<false, false>, edge_pair::<false, true>],
    ],
    simple: [simple::<true>, simple::<false>],
};

impl Vp8Fns {
    /// Portable kernels that define the results.
    pub fn portable() -> &'static Self {
        &PORTABLE
    }

    /// The fastest kernels for this processor.
    pub fn detect() -> &'static Self {
        crate::simd::vp8().unwrap_or(&PORTABLE)
    }

    /// Predict a block up to 16×16 with the six-tap filter, or copy it. The
    /// phase is in eighths. Use widths divisible by four with [Self::detect].
    /// The source is larger than the block by [crate::vp8::AROUND]
    /// and begins [crate::vp8::BEFORE] rows above it and columns to the left.
    #[inline]
    pub fn six_tap(
        &self,
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
        phase: [u8; 2],
    ) {
        (self.six_tap)(dst, dst_stride, src, stride, size, phase);
    }

    /// As [six_tap](Self::six_tap), with the bilinear filter.
    #[inline]
    pub fn bilinear(
        &self,
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
        phase: [u8; 2],
    ) {
        (self.bilinear)(dst, dst_stride, src, stride, size, phase);
    }

    /// Transform a 4×4 block and add it to the prediction.
    #[inline]
    pub fn add(&self, dst: &mut [u8], stride: usize, block: &[i16; 16]) {
        (self.add)(dst, stride, block);
    }

    /// The same for two blocks side by side.
    #[inline]
    pub fn add_pair(&self, dst: &mut [u8], stride: usize, blocks: &[i16; 32]) {
        (self.add_pair)(dst, stride, blocks);
    }

    /// The DC coefficients of the luma blocks from the second transform.
    #[inline]
    pub fn walsh(&self, block: &[i16; 16]) -> [i16; 16] {
        (self.walsh)(block)
    }

    /// Filter 16 luma samples along an edge of a macroblock or, if it is not
    /// `wide`, of a block. The slice begins four samples before the edge.
    #[inline]
    pub fn luma(&self, s: &mut [u8], stride: usize, edge: Edge, wide: bool, limits: Limits) {
        self.luma[edge as usize][usize::from(wide)](s, stride, limits);
    }

    /// The same for 8 samples in both chroma planes.
    #[inline]
    pub fn chroma(
        &self,
        [cb, cr]: [&mut [u8]; 2],
        stride: usize,
        edge: Edge,
        wide: bool,
        limits: Limits,
    ) {
        self.chroma[edge as usize][usize::from(wide)](cb, cr, stride, limits);
    }

    /// The simple filter for 16 luma samples. The slice begins two samples
    /// before the edge.
    #[inline]
    pub fn simple(&self, s: &mut [u8], stride: usize, edge: Edge, limits: Limits) {
        self.simple[edge as usize](s, stride, limits);
    }
}

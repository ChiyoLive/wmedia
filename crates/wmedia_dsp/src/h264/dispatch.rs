//! Block-level dispatch for single-reference, progressive 8-bit motion.
use super::{Block, portable::*, types::*};
mod blocks;
pub use blocks::BlockFns;
#[cfg(test)]
mod tests;
use wmedia_core::Plane;

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
#[path = "x86/avx2.rs"]
mod avx2;

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[allow(unsafe_code)]
#[path = "aarch64/neon.rs"]
mod neon;

type Quadrants = fn(&Luma16, Window<'_>) -> [[i32; 2]; 4];
type BlockError = fn(Plane8<'_>, Plane8<'_>, Option<(&mut [u8], usize)>, u32) -> u32;
type DiamondCosts = fn(Plane8<'_>, Window<'_>, usize) -> [u16; 4];
type HorizontalSads = fn(&[(usize, u8); 256], &[u8], usize, u16) -> Option<[[u16; 2]; 16]>;
type TileSearch = fn([u8; 16], Window<'_>, u8) -> [i32; 2];
type SparseSearch = fn([[u8; 4]; 4], Window<'_>) -> [i32; 2];
type ChromaLevels = fn(&Chroma8, &Chroma8, Quant4, &mut [Block; 4]) -> ([i32; 4], u8);
type Intra16Levels = fn(&Luma16, &Luma16, Quant4, &mut [Block; 16]) -> (Block, u16);

#[cfg(all(
    test,
    any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little")
    )
))]
fn check_satd4(check: impl Fn([u8; 16], [u8; 16])) {
    check([255; 16], [0; 16]);
    for i in 0..16 {
        let mut impulse = [0; 16];
        impulse[i] = 255;
        check(impulse, [255; 16]);
    }
    let mut state = 90531u32;
    let mut samples = || {
        std::array::from_fn(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        })
    };
    for _ in 0..2048 {
        check(samples(), samples());
    }
}

// Intra4x4 in portable tie order. Axes index the extended edge. Angles
// index the smoothed edge (0..15) or the half-sample edge (16..31).
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
))]
const INTRA4_AXES: [(u8, [u8; 16]); 2] = [
    (0, [7, 8, 9, 10, 7, 8, 9, 10, 7, 8, 9, 10, 7, 8, 9, 10]),
    (1, [5, 5, 5, 5, 4, 4, 4, 4, 3, 3, 3, 3, 2, 2, 2, 2]),
];
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
))]
const INTRA4_ANGLES: [(u8, [u8; 16]); 6] = [
    (
        3,
        [8, 9, 10, 11, 9, 10, 11, 12, 10, 11, 12, 13, 11, 12, 13, 14],
    ),
    (
        7,
        [23, 24, 25, 26, 8, 9, 10, 11, 24, 25, 26, 27, 9, 10, 11, 12],
    ),
    (8, [20, 4, 19, 3, 19, 3, 18, 2, 18, 2, 17, 1, 17, 1, 16, 1]),
    (4, [6, 7, 8, 9, 5, 6, 7, 8, 4, 5, 6, 7, 3, 4, 5, 6]),
    (5, [22, 23, 24, 25, 6, 7, 8, 9, 5, 22, 23, 24, 4, 6, 7, 8]),
    (6, [21, 6, 7, 8, 20, 5, 21, 6, 19, 4, 20, 5, 18, 3, 19, 4]),
];
type Intra4Search = fn(&[u8; 16], [u8; 8], [u8; 4], u8, u8, u32) -> (u8, [u8; 16]);
type Intra8Angles = fn(&Pixels8, [u8; 16], [u8; 8], u8, u8, u32) -> (u32, u8, Pixels8);
type Intra8Satd = fn(&Pixels8, [u8; 8], [u8; 8], u8) -> [u32; 3];
type AxialCosts = fn(Plane8<'_>, Window<'_>) -> [u16; 13];
type QuadrantMoments = fn(Plane8<'_>, Plane8<'_>) -> [[u32; 5]; 4];

/// Function table selected once when opening an encoder. Kernels operate on
/// validated blocks, without indirect calls inside the pixel loop.
pub struct DspFns {
    gradient: fn(Plane8<'_>, Window<'_>) -> [i32; 5],
    forward_block: fn([i32; 64]) -> [i32; 64],
    inverse8: fn([i32; 64]) -> [i32; 64],
    cost_dc: fn(&Luma16, &Luma16) -> [u32; 4],
    intra_cost: fn(&Luma16, &[u8; 16], &[u8; 16], u32) -> u32,
    weak_edge: fn(&mut [u8], usize, bool, u8, [u8; 4], bool),
    quadrants: Option<Quadrants>,
    cross: Option<fn(Plane8<'_>, Window<'_>) -> [u32; 9]>,
    variance: fn(Plane8<'_>) -> u32,
    gradients: fn(&Luma16, &Luma16, bool) -> [[i32; 5]; 4],
    quadrant_variance: fn(Plane8<'_>) -> [u32; 4],
    quadrant_moments: QuadrantMoments,
    luma8_variance: fn(&Luma16, usize) -> u32,
    luma_cross: Option<fn(Window<'_>, &mut [Luma16; 5]) -> bool>,
    block_error: Option<BlockError>,
    diamond_costs: Option<DiamondCosts>,
    horizontal_sads: Option<HorizontalSads>,
    tile_search: Option<TileSearch>,
    sparse_search: Option<SparseSearch>,
    axial_costs: Option<AxialCosts>,
    luma8: Option<fn(Window<'_>) -> Pixels8>,
    luma: fn(Window<'_>) -> Block,
    chroma: fn(Window<'_>) -> Block,
    chroma_mb: Option<fn(Window<'_>) -> Chroma8>,
    chroma_levels: ChromaLevels,
    chroma_candidates: ChromaLevels,
    intra16_levels: Intra16Levels,
    predict_mb: fn(Window<'_>, &mut Luma16),
    levels: fn(&Luma16, &Luma16, Quant4, &mut [Block; 16]) -> u16,
    candidates: fn(&Luma16, &Luma16, Quant4, &mut [Block; 16]) -> u16,
    forward8: fn(&Luma16, &Luma16, usize) -> [i32; 64],
    inverse8_add: fn(&mut Luma16, usize, &[i32; 64]),
    cost_mb: fn(&Luma16, &Luma16) -> [u32; 4],
    spatial_cost: Option<fn(&Luma16) -> u32>,
    intra4_sad: Option<Intra4Search>,
    intra4_satd: Option<Intra4Search>,
    intra8_angles: Option<Intra8Angles>,
    sad_mb: fn(&Luma16, &Luma16) -> [u32; 4],
    rms_mb: fn(&Luma16, &Luma16) -> [u32; 4],
    satd8: fn(&Pixels8, &Pixels8) -> u32,
    intra8_satd: Intra8Satd,
    luma_edge: fn(&mut [u8], usize, bool, [u8; 2], [u8; 4]),
    chroma_edge: fn(&mut [u8], usize, bool, [u8; 2], [u8; 4]),
    weak_luma: fn(&mut [u8], usize, bool, u8, u8),
    integer16: fn(Plane8<'_>, Window<'_>, u32) -> u32,
    fractional_sad: fn(Plane8<'_>, Window<'_>, Sampling, u32) -> u32,
}

static PORTABLE: DspFns = DspFns {
    gradient,
    forward_block: transform8::forward_block,
    inverse8: transform8::inverse8,
    quadrants: None,
    cross: None,
    cost_dc: |a, b| add_dc(a, b, cost_mb(a, b)),
    intra_cost,
    weak_edge,
    variance,
    gradients: gradient_products,
    quadrant_variance,
    quadrant_moments,
    luma8_variance,
    luma_cross: None,
    block_error: None,
    diamond_costs: None,
    horizontal_sads: None,
    tile_search: None,
    sparse_search: None,
    axial_costs: None,
    luma: luma_block,
    luma8: None,
    chroma: chroma_block,
    chroma_mb: None,
    chroma_levels: chroma_levels::<false>,
    chroma_candidates: chroma_levels::<true>,
    intra16_levels,
    forward8: transform8::forward8,
    inverse8_add: transform8::inverse8_add,
    predict_mb,
    cost_mb,
    spatial_cost: None,
    intra4_sad: None,
    intra4_satd: None,
    intra8_angles: None,
    sad_mb,
    rms_mb,
    satd8,
    intra8_satd,
    levels,
    candidates,
    luma_edge,
    chroma_edge,
    weak_luma,
    integer16: |src, r, limit| integer_sad(src, r, 16, limit),
    fractional_sad,
};

impl DspFns {
    /// For each luma quadrant, return sums of xx, xy, yy, xt and yt.
    /// x and y are central differences of the mean of the two blocks,
    /// t is source minus prediction. Use the inner 6×6 area, optionally
    /// keeping just the 18 positions of even checkerboard parity.
    pub fn gradient_products(&self, src: &Luma16, pred: &Luma16, sparse: bool) -> [[i32; 5]; 4] {
        (self.gradients)(src, pred, sparse)
    }
}

impl DspFns {
    /// For each 8×8 quadrant in raster order, return the sums of source,
    /// reconstruction, their respective squares and squared differences.
    /// Only visible samples count. Empty quadrants return zeroes.
    pub fn quadrant_moments(&self, src: Plane8<'_>, recon: Plane8<'_>) -> Option<[[u32; 5]; 4]> {
        if src.width > 16
            || src.height > 16
            || src.width != recon.width
            || src.height != recon.height
        {
            return None;
        }
        Some((self.quadrant_moments)(src, recon))
    }

    /// Population variance of one 8×8 quadrant in raster order, times 4096.
    /// Returns `None` for quadrants outside 0..4.
    #[inline]
    pub fn luma8_variance_q12(&self, src: &Luma16, quadrant: usize) -> Option<u32> {
        (quadrant < 4).then(|| (self.luma8_variance)(src, quadrant))
    }

    /// Population variance of visible samples, rounded down.
    /// Returns `None` if either side exceeds 16 pixels.
    #[inline]
    pub fn variance_16x16(&self, plane: Plane8<'_>) -> Option<u32> {
        if plane.width > 16 || plane.height > 16 {
            return None;
        }
        Some((self.variance)(plane))
    }

    /// Population variance in each 8×8 quadrant, in raster order.
    /// Multiply by 4096 before rounding down to preserve low contrast.
    /// Only visible samples participate. An empty quadrant returns zero.
    /// Returns `None` if either side exceeds 16 pixels.
    #[inline]
    pub fn quadrant_variance_q12(&self, plane: Plane8<'_>) -> Option<[u32; 4]> {
        if plane.width > 16 || plane.height > 16 {
            return None;
        }
        Some((self.quadrant_variance)(plane))
    }

    /// Produce a 16x16 luma prediction and the four one-quarter-pixel
    /// neighbours in left, right, up, down order if a shared kernel exists.
    /// Returns false for unsupported positions or CPUs. In that case,
    /// use the ordinary single-block path.
    #[inline]
    pub fn luma_cross(
        &self,
        reference: Plane8<'_>,
        position: [usize; 2],
        dst: &mut [Luma16; 5],
    ) -> bool {
        let Some(kernel) = self.luma_cross else {
            return false;
        };
        let Some(r) = reference.window(position, 2, 16, 16) else {
            return false;
        };
        kernel(r, dst)
    }

    /// Sum squared differences over 8×8 or 16×16 samples. Each plane
    /// starts at the top left of the square. When given a destination and
    /// its stride in bytes, copy the prediction there while measuring.
    ///
    /// A result above `limit` may be partial. Discard the destination in
    /// that case. Return `None` for an unsupported side or invalid extent.
    #[inline]
    pub fn block_error<const N: usize>(
        &self,
        src: Plane<'_>,
        pred: Plane<'_>,
        dst: Option<(&mut [u8], usize)>,
        limit: u32,
    ) -> Option<u32> {
        if N != 8 && N != 16 {
            return None;
        }
        let a = Plane8::new(src, N, N)?;
        let b = Plane8::new(pred, N, N)?;
        if let Some((data, stride)) = &dst
            && (*stride < N || (N - 1).checked_mul(*stride)?.checked_add(N)? > data.len())
        {
            return None;
        }
        if let Some(cost) = self.block_error {
            return Some(cost(a, b, dst, limit));
        }
        Some(block_error::<N>(a, b, dst, limit))
    }

    /// Portable reference implementation for differential testing.
    pub fn portable() -> &'static Self {
        &PORTABLE
    }

    /// Select AVX2 on x86-64 or NEON on little-endian AArch64 when available.
    pub fn detect() -> &'static Self {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") {
            return &avx2::TABLE;
        }
        #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
        if std::arch::is_aarch64_feature_detected!("neon") {
            if std::arch::is_aarch64_feature_detected!("dotprod") {
                return &neon::DOT;
            }
            return &neon::TABLE;
        }
        Self::portable()
    }

    /// Accelerated directional Intra4×4 search when the top, left and
    /// corner samples are available. Extend the top to eight samples by
    /// repeating its last pixel if the upper right block is unavailable.
    /// Inputs and returned prediction are in raster order. Charge the
    /// penalty for a mode other than the predicted one. Search modes 3–8
    /// only if the minimum DC or axial cost exceeds twice that penalty.
    #[inline]
    pub fn intra4_sad(
        &self,
        src: &[u8; 16],
        top: [u8; 8],
        left: [u8; 4],
        corner: u8,
        predicted: u8,
        penalty: u32,
    ) -> Option<(u8, [u8; 16])> {
        let search = self.intra4_sad?;
        Some(search(src, top, left, corner, predicted, penalty))
    }

    /// Same inputs, tie order and directional search threshold as
    /// [`Self::intra4_sad`], with the full 4×4 Hadamard cost.
    #[inline]
    pub fn intra4_satd(
        &self,
        src: &[u8; 16],
        top: [u8; 8],
        left: [u8; 4],
        corner: u8,
        predicted: u8,
        penalty: u32,
    ) -> Option<(u8, [u8; 16])> {
        let search = self.intra4_satd?;
        Some(search(src, top, left, corner, predicted, penalty))
    }

    /// Score modes 3, 7, 8, 4, 5 and 6 on filtered 8×8 edges in that order.
    /// Both edges, the extended top and corner must be available. Return
    /// SATD plus mode penalty, mode and prediction, or None for portable search.
    #[inline]
    pub fn intra8_angles(
        &self,
        src: &Pixels8,
        top: [u8; 16],
        left: [u8; 8],
        corner: u8,
        predicted: u8,
        penalty: u32,
    ) -> Option<(u32, u8, Pixels8)> {
        let search = self.intra8_angles?;
        Some(search(src, top, left, corner, predicted, penalty))
    }

    /// Score 16 successive pairs of positive and negative byte offsets,
    /// starting at `first`, for 256 (reference index, source sample) pairs.
    /// Results are capped at `limit`. The caller keeps offsets within each
    /// visible row. Returns None without a kernel or on a failed read.
    /// A batch may stop before visiting every sample once all costs reach the cap.
    #[inline]
    pub fn horizontal_sads(
        &self,
        samples: &[(usize, u8); 256],
        reference: &[u8],
        first: usize,
        limit: u16,
    ) -> Option<[[u16; 2]; 16]> {
        self.horizontal_sads?(samples, reference, first, limit)
    }

    /// Search whole-pixel displacements within ±16 of a visible 16×16 tile.
    /// Samples are in raster order at coordinates 2, 6, 10 and 14 on each axis.
    /// Keep the first minimum in raster order strictly below `limit`, or zero
    /// displacement if none qualifies. Vertical search stops at visible edges.
    /// Return None without SIMD or without the full horizontal search span.
    #[inline]
    pub fn tile_search(
        &self,
        samples: [u8; 16],
        reference: Plane8<'_>,
        [x, y]: [usize; 2],
        limit: u8,
    ) -> Option<[i32; 2]> {
        let search = self.tile_search?;
        let window = reference.window([x.checked_sub(16)?, y], 0, 48, 16)?;
        Some(search(samples, window, limit))
    }

    /// Search one 8×8 quadrant with a four-, two- and one-pixel diamond.
    /// Samples are the even rows and columns in raster order. Return a
    /// whole-pixel displacement from the quadrant origin, or None without
    /// an accelerated kernel or a seven-pixel margin on every side.
    #[inline]
    pub fn sparse_search(
        &self,
        samples: [[u8; 4]; 4],
        reference: Plane8<'_>,
        [x, y]: [usize; 2],
    ) -> Option<[i32; 2]> {
        let search = self.sparse_search?;
        let origin = [x.checked_sub(7)?, y.checked_sub(7)?];
        Some(search(samples, reference.window(origin, 0, 22, 22)?))
    }

    /// Full 16×16 SADs at left, right, up and down from an integer centre.
    /// Coordinates and step are in whole luma pixels. Returns None for
    /// clipped footprints, partial blocks or targets without a batch kernel.
    #[inline]
    pub fn diamond_costs(
        &self,
        source: Plane8<'_>,
        reference: Plane8<'_>,
        [x, y]: [usize; 2],
        step: usize,
    ) -> Option<[u16; 4]> {
        let batch = self.diamond_costs?;
        if source.width != 16 || source.height != 16 || step == 0 || x < step || y < step {
            return None;
        }
        let window = reference.window([x, y], 0, 16, 16)?;
        if reference.width - x - 16 < step || reference.height - y - 16 < step {
            return None;
        }
        Some(batch(source, window, step))
    }

    /// Optional batch of staggered 16×16 SADs around an integer position
    /// in luma pixels. Index 0 is the centre. Subsequent triples cover
    /// quarter, half and three-quarter steps left, right, up and down.
    /// Returns None for unaccelerated targets, cropped blocks or borders.
    #[inline]
    pub fn axial_costs(
        &self,
        source: Plane8<'_>,
        reference: Plane8<'_>,
        [x, y]: [usize; 2],
    ) -> Option<[u16; 13]> {
        let batch = self.axial_costs?;
        if source.width != 16 || source.height != 16 {
            return None;
        }
        let window = reference.window([x, y], 0, 16, 16)?;
        if x < 3 || y < 3 || reference.width - x < 19 || reference.height - y < 19 {
            return None;
        }
        Some(batch(source, window))
    }

    /// Predict a 4×4 luma block. Coordinates are absolute quarter samples.
    /// Returns None when the integer footprint extends beyond the reference.
    #[inline]
    pub fn luma_4x4(&self, reference: Plane8<'_>, position: [usize; 2]) -> Option<Block> {
        let r = reference.window(position, 2, 4, 4)?;
        // A plain copy is cheaper than an indirect interpolation call.
        Some(if r.integer() {
            r.integer_block()
        } else {
            (self.luma)(r)
        })
    }

    /// Predict one 8×8 luma region as raster-order bytes. The position
    /// uses quarter samples and the same border rules as `luma_4x4`.
    #[inline]
    pub fn luma_8x8(&self, reference: Plane8<'_>, position: [usize; 2]) -> Option<Pixels8> {
        let r = reference.window(position, 2, 8, 8)?;
        if r.integer() {
            return Some(r.integer8());
        }
        if r.interior(8, 8)
            && let Some(predict) = self.luma8
        {
            return Some(predict(r));
        }
        Some(r.tiled8(self.luma))
    }

    /// Predict a 4×4 chroma block. Coordinates are absolute eighth samples.
    /// Returns None when the integer footprint extends beyond the reference.
    #[inline]
    pub fn chroma_4x4(&self, reference: Plane8<'_>, position: [usize; 2]) -> Option<Block> {
        let r = reference.window(position, 3, 4, 4)?;
        // A plain copy is cheaper than an indirect interpolation call.
        Some(if r.integer() {
            r.integer_block()
        } else {
            (self.chroma)(r)
        })
    }

    /// Predict one 8×8 chroma region in raster order.
    pub fn chroma_8x8(&self, reference: Plane8<'_>, position: [usize; 2]) -> Option<Chroma8> {
        self.chroma_pixels(reference, position)
    }

    /// Predict a single-vector 8×8 chroma region in four raster-ordered
    /// 4×4 blocks. Position is in eighth samples. The last tap replicates
    /// the coded edge when only the integer footprint fits.
    #[inline]
    pub fn chroma_blocks(&self, reference: Plane8<'_>, position: [usize; 2]) -> Option<[Block; 4]> {
        let rows = self.chroma_pixels(reference, position)?;
        Some(std::array::from_fn(|i| {
            std::array::from_fn(|j| i32::from(rows[i / 2 * 4 + j / 4][i % 2 * 4 + j % 4]))
        }))
    }

    /// Predict one 8×8 chroma region as raster-order bytes. Position uses
    /// eighth samples and the same border rules as `chroma_blocks`.
    #[inline]
    pub fn chroma_pixels(&self, reference: Plane8<'_>, position: [usize; 2]) -> Option<Chroma8> {
        let r = reference.window(position, 3, 8, 8)?;
        if r.integer() {
            return Some(r.integer8());
        }
        if r.col + 8 < reference.width
            && r.row + 8 < reference.height
            && let Some(predict) = self.chroma_mb
        {
            return Some(predict(r));
        }
        Some(r.tiled8(self.chroma))
    }

    /// Absolute difference against a quarter-sample luma candidate, capped
    /// at `limit`. The source may be a cropped block up to 16×16. An invalid
    /// source size or reference footprint returns None.
    #[inline]
    pub fn luma_sad(
        &self,
        source: Plane8<'_>,
        reference: Plane8<'_>,
        position: [usize; 2],
        sampling: Sampling,
        limit: u32,
    ) -> Option<u32> {
        if source.width > 16 || source.height > 16 {
            return None;
        }
        let window = reference.window(position, 2, source.width, source.height)?;
        // Full integer candidates dominate the default path. Keep the
        // early-out loop inline instead of dispatching a few rows at a time.
        if sampling == Sampling::Full && window.integer() {
            if source.width == 16 {
                return Some((self.integer16)(source, window, limit));
            }
            return Some(integer_sad(source, window, source.width, limit));
        }
        Some((self.fractional_sad)(source, window, sampling, limit))
    }
}

impl DspFns {
    /// Predict a complete macroblock in raster order at an absolute quarter-pixel
    /// position. An invalid integer footprint leaves the destination unchanged.
    #[inline]
    pub fn luma_16x16(
        &self,
        reference: Plane8<'_>,
        position: [usize; 2],
        dst: &mut Luma16,
    ) -> Option<()> {
        let r = reference.window(position, 2, 16, 16)?;
        if r.integer() {
            for (y, line) in dst.iter_mut().enumerate() {
                line.copy_from_slice(&r.plane.data[r.offset(0, y)..][..16]);
            }
        } else {
            (self.predict_mb)(r, dst);
        }
        Some(())
    }

    /// Sum normalized 4×4 SATDs within each 8×8 quadrant in raster order.
    #[inline]
    pub fn satd_16x16(&self, source: &Luma16, prediction: &Luma16) -> [u32; 4] {
        (self.cost_mb)(source, prediction)
    }

    /// Sum 4×4 SATDs around the rounded mean of each 8×8 quadrant.
    /// This measures spatial activity without reading reference samples.
    #[inline]
    pub fn spatial_satd_16x16(&self, source: &Luma16) -> u32 {
        if let Some(cost) = self.spatial_cost {
            return cost(source);
        }
        let flat = quadrant_means(source);
        self.satd_16x16(source, &flat).iter().sum()
    }

    /// Sum absolute differences independently for each 8×8 quadrant in raster order.
    #[inline]
    pub fn sad_16x16(&self, source: &Luma16, prediction: &Luma16) -> [u32; 4] {
        (self.sad_mb)(source, prediction)
    }

    /// Root mean square error times 64, rounded down independently for
    /// each 8×8 quadrant in raster order. The scale matches the sample
    /// count so a constant difference has the same cost as its SAD.
    #[inline]
    pub fn scaled_rms_16x16(&self, source: &Luma16, prediction: &Luma16) -> [u32; 4] {
        (self.rms_mb)(source, prediction)
    }

    /// Full 8×8 Hadamard cost for luma prediction. Sum all magnitudes
    /// before dividing by four, rounding half up.
    #[inline]
    pub fn satd_8x8(&self, source: &Pixels8, prediction: &Pixels8) -> u32 {
        (self.satd8)(source, prediction)
    }

    /// Full 8×8 Hadamard costs for vertical, horizontal and DC prediction.
    /// Supply filtered edges and the DC value for the available neighbours.
    #[inline]
    pub fn intra8_satd(&self, src: &Pixels8, top: [u8; 8], left: [u8; 8], dc: u8) -> [u32; 3] {
        (self.intra8_satd)(src, top, left, dc)
    }
}

impl DspFns {
    /// Transform the 8×8 residual in a raster-order quadrant of the supplied
    /// 16×16 source and prediction. Returns None for quadrants outside 0..4.
    #[inline]
    pub fn forward_quadrant_8x8(
        &self,
        src: &Luma16,
        pred: &Luma16,
        quadrant: usize,
    ) -> Option<[i32; 64]> {
        (quadrant < 4).then(|| (self.forward8)(src, pred, quadrant))
    }

    /// Inverse-transform dequantized 8-bit High profile coefficients and add
    /// the rounded residual to a raster-order prediction quadrant. Returns
    /// None without modifying the prediction for quadrants outside 0..4.
    #[inline]
    pub fn add_inverse_8x8(
        &self,
        pred: &mut Luma16,
        quadrant: usize,
        scaled: &[i32; 64],
    ) -> Option<()> {
        (quadrant < 4).then(|| (self.inverse8_add)(pred, quadrant, scaled))
    }

    /// Transform four raster-ordered 4×4 blocks. Return the unquantized
    /// DC terms and an AC bit mask. Only marked blocks are written, with
    /// their DC positions set to zero for separate Hadamard processing.
    #[inline]
    pub fn chroma_levels(
        &self,
        src: &Chroma8,
        pred: &Chroma8,
        q: Quant4,
        out: &mut [Block; 4],
    ) -> ([i32; 4], u8) {
        (self.chroma_levels)(src, pred, q, out)
    }

    /// Use the same DC terms and AC mask as [`Self::chroma_levels`] but
    /// return the unquantized AC coefficients of marked blocks. This lets a
    /// second quantizer refine the levels without repeating the transform.
    #[inline]
    pub fn chroma_candidates(
        &self,
        src: &Chroma8,
        pred: &Chroma8,
        q: Quant4,
        out: &mut [Block; 4],
    ) -> ([i32; 4], u8) {
        (self.chroma_candidates)(src, pred, q, out)
    }

    /// Transform Intra16×16 luma and separate the sixteen unquantized DC
    /// terms in raster order for the DC Hadamard. The AC mask and output
    /// use H.264 block order. Only marked blocks are written and their
    /// DC positions are zero.
    #[inline]
    pub fn intra16_levels(
        &self,
        src: &Luma16,
        pred: &Luma16,
        q: Quant4,
        out: &mut [Block; 16],
    ) -> (Block, u16) {
        (self.intra16_levels)(src, pred, q, out)
    }

    /// Return the mask from [`Self::inter_levels`] but store unquantized,
    /// raster-order coefficients for those blocks. A second quantizer can
    /// then refine the levels without repeating the forward transform.
    #[inline]
    pub fn inter_candidates(
        &self,
        src: &Luma16,
        pred: &Luma16,
        q: Quant4,
        out: &mut [Block; 16],
    ) -> u16 {
        (self.candidates)(src, pred, q, out)
    }

    /// Subtract, transform and quantize sixteen 4×4 luma blocks in H.264
    /// syntax order. Only blocks marked nonzero in the return mask are written.
    #[inline]
    pub fn inter_levels(
        &self,
        src: &Luma16,
        pred: &Luma16,
        q: Quant4,
        out: &mut [Block; 16],
    ) -> u16 {
        (self.levels)(src, pred, q, out)
    }
}

impl DspFns {
    /// Filter sixteen luma lines starting at p3. A vertical boundary
    /// needs eight columns and sixteen rows, a horizontal one the reverse.
    /// Each strength covers four lines. Strength 4 applies to a complete
    /// intra boundary. Invalid inputs leave the buffer untouched.
    #[inline]
    pub fn luma_edge(
        &self,
        pixels: &mut [u8],
        stride: usize,
        vertical: bool,
        qp: u8,
        bs: [u8; 4],
    ) -> Option<()> {
        self.luma_edge_offset(pixels, stride, vertical, [qp; 2], bs)
    }

    /// [luma_edge](Self::luma_edge) with separate indexA and indexB (clause
    /// 8.7.2.2), as slices with filter offsets need them.
    #[inline]
    pub fn luma_edge_offset(
        &self,
        pixels: &mut [u8],
        stride: usize,
        vertical: bool,
        at: [u8; 2],
        bs: [u8; 4],
    ) -> Option<()> {
        let (width, height) = if vertical { (8, 16) } else { (16, 8) };
        let len = stride.checked_mul(height - 1)?.checked_add(width)?;
        if stride < width || at[0] > 51 || at[1] > 51 || (bs != [4; 4] && bs.iter().any(|&s| s > 3))
        {
            return None;
        }
        let data = pixels.get_mut(..len)?;
        if at[0] >= 16 && at[1] >= 16 && bs != [0; 4] {
            (self.luma_edge)(data, stride, vertical, at, bs);
        }
        Some(())
    }

    /// Filter one eight-sample 4:2:0 chroma edge, starting at p1.
    /// Each strength covers two lines. Intra macroblock boundaries
    /// have strength 4 throughout, other edges use strengths 0..=3.
    /// Reject an invalid edge before modifying any samples.
    #[inline]
    pub fn chroma_edge(
        &self,
        pixels: &mut [u8],
        stride: usize,
        vertical: bool,
        qp: u8,
        bs: [u8; 4],
    ) -> Option<()> {
        self.chroma_edge_offset(pixels, stride, vertical, [qp; 2], bs)
    }

    /// [chroma_edge](Self::chroma_edge) with separate indexA and indexB (clause
    /// 8.7.2.2), as slices with filter offsets need them.
    #[inline]
    pub fn chroma_edge_offset(
        &self,
        pixels: &mut [u8],
        stride: usize,
        vertical: bool,
        at: [u8; 2],
        bs: [u8; 4],
    ) -> Option<()> {
        let (width, height) = if vertical { (4, 8) } else { (8, 4) };
        let len = stride.checked_mul(height - 1)?.checked_add(width)?;
        if stride < width || at[0] > 51 || at[1] > 51 || (bs != [4; 4] && bs.iter().any(|&s| s > 3))
        {
            return None;
        }
        let data = pixels.get_mut(..len)?;
        if at[0] >= 16 && at[1] >= 16 && bs != [0; 4] {
            (self.chroma_edge)(data, stride, vertical, at, bs);
        }
        Some(())
    }

    /// Apply a weak filter to four luma lines. The slice starts at p3 of
    /// the first line. A vertical boundary needs an 8×4 region, horizontal
    /// needs 4×8. Reject an incomplete region without modifying the pixels.
    #[inline]
    pub fn weak_luma(
        &self,
        pixels: &mut [u8],
        stride: usize,
        vertical: bool,
        qp: u8,
        strength: u8,
    ) -> Option<()> {
        let (width, height) = if vertical { (8, 4) } else { (4, 8) };
        let len = stride.checked_mul(height - 1)?.checked_add(width)?;
        if stride < width || !(1..=3).contains(&strength) || qp > 51 {
            return None;
        }
        let data = pixels.get_mut(..len)?;
        if qp >= 16 {
            (self.weak_luma)(data, stride, vertical, qp, strength);
        }
        Some(())
    }
}

impl DspFns {
    /// Estimate a local displacement from a 16×16 luma block and an integer
    /// reference origin. Return signed quarter-pixel offsets in −3..=3.
    /// A cropped source, missing one-pixel halo or singular system gives None.
    /// Verify the proposal with the codec's interpolation before using it.
    pub fn gradient_offset(
        &self,
        source: Plane8<'_>,
        reference: Plane8<'_>,
        [x, y]: [usize; 2],
    ) -> Option<[i32; 2]> {
        if source.width != 16 || source.height != 16 || x == 0 || y == 0 {
            return None;
        }
        let r = reference.window([x, y], 0, 17, 17)?;
        // |dot| <= 256 * 255². Widen before forming determinants.
        let [xx, xy, yy, xd, yd] = (self.gradient)(source, r).map(i64::from);
        let det = xx * yy - xy * xy;
        if det == 0 {
            return None;
        }
        // Gradients span two pixels and vectors use quarter pixels.
        // Round ties away from zero, then constrain the search to one cell.
        Some([xd * yy - yd * xy, yd * xx - xd * xy].map(|v| {
            let q = (8 * v.abs() + det / 2) / det;
            (q.min(3) * v.signum()) as i32
        }))
    }

    /// Population variance rounded down over the visible luma samples.
    /// Accept a full or cropped macroblock, at most 16×16 pixels.
    #[inline]
    pub fn luma_variance(&self, src: Plane8<'_>) -> Option<u32> {
        self.variance_16x16(src)
    }
    /// H.264 High 8×8 forward integer transform of raster-order
    /// pixel differences in -255..=255.
    #[inline]
    pub fn forward_8x8(&self, block: [i32; 64]) -> [i32; 64] {
        (self.forward_block)(block)
    }

    /// Inverse 8×8 transform of valid dequantized 8-bit coefficients.
    /// The caller rounds and shifts by six before adding to the predictor.
    #[inline]
    pub fn inverse_8x8(&self, block: [i32; 64]) -> [i32; 64] {
        (self.inverse8)(block)
    }

    /// Like [Self::axial_costs], with replicated samples at frame borders.
    /// Only the integer centre must fit. Callers still have to reject
    /// offsets outside the permitted motion range.
    #[inline]
    pub fn padded_axial_costs(
        &self,
        source: Plane8<'_>,
        reference: Plane8<'_>,
        pos: [usize; 2],
    ) -> Option<[u16; 13]> {
        let batch = self.axial_costs?;
        if source.width != 16 || source.height != 16 {
            return None;
        }
        let window = reference.window(pos, 0, 16, 16)?;
        let [x, y] = pos;
        Some(
            if x >= 3 && y >= 3 && reference.width - x >= 19 && reference.height - y >= 19 {
                batch(source, window)
            } else {
                extended_axial(batch, source, window)
            },
        )
    }
    /// Optional batch of four full-resolution 16×16 SADs at the given
    /// distance in pixels, ordered left, right, up and down from the centre.
    #[inline]
    pub fn integer_diamond(
        &self,
        src: Plane8<'_>,
        reference: Plane8<'_>,
        [x, y]: [usize; 2],
        step: usize,
    ) -> Option<[u32; 4]> {
        if !matches!(step, 1 | 2 | 4) {
            return None;
        }
        self.diamond_costs(src, reference, [x, y], step)
            .map(|s| s.map(u32::from))
    }

    /// Optional sparse integer search for the four 8×8 quadrants.
    /// The seed is an absolute pixel position. Return offsets from that
    /// seed in pixels, in raster order. Each pass probes left, right, up
    /// and down with step 4, 2, then 1. Ties keep the earlier candidate.
    /// The caller must allow all displacements within seven pixels.
    #[inline]
    pub fn quadrant_search(
        &self,
        source: &Luma16,
        reference: Plane8<'_>,
        [x, y]: [usize; 2],
    ) -> Option<[[i32; 2]; 4]> {
        let search = self.quadrants?;
        // The worst-case displacement is 4 + 2 + 1 in either direction.
        let area = reference.window([x.checked_sub(7)?, y.checked_sub(7)?], 0, 30, 30)?;
        Some(search(source, area))
    }

    /// Optional batch of staggered SADs around an integer position in pixels.
    /// Order is centre, then left/right/up/down at half and quarter distance.
    /// Returns None without a batch kernel or a full 16×16 block and halo.
    #[inline]
    pub fn staggered_cross(
        &self,
        source: Plane8<'_>,
        reference: Plane8<'_>,
        position: [usize; 2],
    ) -> Option<[u32; 9]> {
        let cross = self.cross?;
        let r = reference.window(position, 0, 16, 16)?;
        if source.width != 16
            || source.height != 16
            || r.col < 3
            || r.row < 3
            || reference.width - r.col < 19
            || reference.height - r.row < 19
        {
            return None;
        }
        Some(cross(source, r))
    }
}
fn extended_axial(batch: AxialCosts, src: Plane8<'_>, r: Window<'_>) -> [u16; 13] {
    let mut pixels = [[0u8; 22]; 22];
    let left = 3usize.saturating_sub(r.col);
    let start = r.col.saturating_sub(3);
    let end = r.col.saturating_add(19).min(r.plane.width);
    for (i, dst) in pixels.iter_mut().enumerate() {
        let y = (r.row + i).saturating_sub(3).min(r.plane.height - 1);
        let row = &r.plane.data[y * r.plane.stride + start..y * r.plane.stride + end];
        dst[..left].fill(row[0]);
        dst[left..left + row.len()].copy_from_slice(row);
        dst[left + row.len()..].fill(row[row.len() - 1]);
    }
    let plane = Plane8 {
        data: pixels.as_flattened(),
        stride: 22,
        width: 22,
        height: 22,
    };
    batch(src, plane.window([3, 3], 0, 16, 16).unwrap())
}
impl DspFns {
    /// Per 8×8 quadrant, add a quarter of the absolute residual sum
    /// to the normalized SATD. Opposite 4×4 DC terms cancel in the extra cost.
    #[inline]
    pub fn satd_dc_16x16(&self, source: &Luma16, prediction: &Luma16) -> [u32; 4] {
        (self.cost_dc)(source, prediction)
    }

    /// Sum minimum DC, horizontal and vertical SATD per 4×4 block, capped at limit.
    /// For mode screening only. Both outer edges must be available and
    /// the inner edges come from the source, before reconstruction.
    #[inline]
    pub fn intra_satd_16x16(
        &self,
        src: &Luma16,
        left: &[u8; 16],
        top: &[u8; 16],
        limit: u32,
    ) -> u32 {
        (self.intra_cost)(src, left, top, limit)
    }
}

impl DspFns {
    /// Filter an entire weak macroblock boundary. The slice starts at p3.
    /// Each strength (0..=3) covers four luma lines or two 4:2:0 chroma
    /// lines. Zero leaves the corresponding lines untouched.
    #[inline]
    pub fn weak_edge(
        &self,
        pixels: &mut [u8],
        stride: usize,
        vertical: bool,
        qp: u8,
        strengths: [u8; 4],
        chroma: bool,
    ) -> Option<()> {
        let lines = if chroma { 8 } else { 16 };
        let (width, height) = if vertical { (8, lines) } else { (lines, 8) };
        let len = stride.checked_mul(height - 1)?.checked_add(width)?;
        if stride < width || qp > 51 || strengths.iter().any(|&s| s > 3) {
            return None;
        }
        let data = pixels.get_mut(..len)?;
        if qp >= 16 {
            (self.weak_edge)(data, stride, vertical, qp, strengths, chroma);
        }
        Some(())
    }
}

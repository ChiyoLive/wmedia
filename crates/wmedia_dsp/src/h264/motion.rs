//! Block-level dispatch for single-reference, progressive 8-bit motion.
use super::{Block, chroma_eighth, luma_qpel};
use wmedia_core::Plane;

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(super) mod avx2;

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[allow(unsafe_code)]
pub(super) mod neon;

/// Read-only sample extent. Stride padding is never part of the picture.
/// Supply coded dimensions for a reconstructed reference and the visible
/// dimensions of the current macroblock for a search source.
#[derive(Clone, Copy)]
pub struct Plane8<'a> {
    data: &'a [u8],
    stride: usize,
    width: usize,
    height: usize,
}

impl<'a> Plane8<'a> {
    /// Validate even a short final row without requiring an external border.
    #[inline]
    pub fn new(plane: Plane<'a>, width: usize, height: usize) -> Option<Self> {
        let used = height
            .checked_sub(1)?
            .checked_mul(plane.stride)?
            .checked_add(width)?;
        if width == 0 || width > plane.stride || used > plane.data.len() {
            return None;
        }
        Some(Self {
            data: &plane.data[..used],
            stride: plane.stride,
            width,
            height,
        })
    }

    // The integer footprint must fit. Taps outside the extent replicate edges.
    #[inline]
    fn window(self, [x, y]: [usize; 2], shift: usize, w: usize, h: usize) -> Option<Window<'a>> {
        let (col, row) = (x >> shift, y >> shift);
        if col > self.width.checked_sub(w)? || row > self.height.checked_sub(h)? {
            return None;
        }
        let mask = (1 << shift) - 1;
        Some(Window {
            plane: self,
            col,
            row,
            dx: (x & mask) as u8,
            dy: (y & mask) as u8,
        })
    }
}

/// Which luma samples contribute to a candidate's absolute difference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sampling {
    /// Every visible pixel.
    Full,
    /// Even rows, every other column, alternating the first column between rows.
    Staggered,
}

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

// Intra4x4 in scalar tie order. Axes index the extended edge. Angles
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
type Pixels8 = [[u8; 8]; 8];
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

static SCALAR: DspFns = DspFns {
    gradient,
    forward_block: super::transform8::forward_block,
    inverse8: super::transform8::inverse8,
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
    forward8: super::transform8::forward8,
    inverse8_add: super::transform8::inverse8_add,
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

// Central differences on the average of the current and predicted
// patches. Each quadrant uses only its own interior samples.
fn gradient_products(src: &Luma16, pred: &Luma16, sparse: bool) -> [[i32; 5]; 4] {
    std::array::from_fn(|q| {
        let mut s = [0; 5];
        for y in 1 + q / 2 * 8..7 + q / 2 * 8 {
            for x in 1 + q % 2 * 8..7 + q % 2 * 8 {
                if sparse && (x ^ y) & 1 != 0 {
                    continue;
                }
                let sum = |x: usize, y: usize| i32::from(src[y][x]) + i32::from(pred[y][x]);
                let a = (sum(x + 1, y) - sum(x - 1, y)) / 2;
                let b = (sum(x, y + 1) - sum(x, y - 1)) / 2;
                let d = i32::from(src[y][x]) - i32::from(pred[y][x]);
                for (v, add) in s.iter_mut().zip([a * a, a * b, b * b, a * d, b * d]) {
                    *v += add;
                }
            }
        }
        s
    })
}

impl DspFns {
    /// For each luma quadrant, return sums of xx, xy, yy, xt and yt.
    /// x and y are central differences of the mean of the two blocks,
    /// t is source minus prediction. Use the inner 6×6 area, optionally
    /// keeping just the 18 positions of even checkerboard parity.
    pub fn gradient_products(&self, src: &Luma16, pred: &Luma16, sparse: bool) -> [[i32; 5]; 4] {
        (self.gradients)(src, pred, sparse)
    }
}

#[test]
fn gradient_products_match_the_scalar_interior() {
    let dsp = DspFns::detect();
    let mut seed = 3u32;
    let mut sample = || {
        std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
        })
    };
    let a = std::array::from_fn(|_| std::array::from_fn(|x| x as u8));
    let b = a.map(|row| row.map(|x| x + 5));
    for sparse in [false, true] {
        let n = if sparse { 18 } else { 36 };
        assert_eq!(
            dsp.gradient_products(&a, &b, sparse),
            [[4 * n, 0, 0, -10 * n, 0]; 4]
        );
        for _ in 0..256 {
            let (a, b) = (sample(), sample());
            assert_eq!(
                dsp.gradient_products(&a, &b, sparse),
                gradient_products(&a, &b, sparse)
            );
        }
    }
}

// Each factor is bounded by a 16x16 block. Even 256^2 * 255^2
// fits in u32. Keep the products exact until the final division.
fn variance(plane: Plane8<'_>) -> u32 {
    let (mut sum, mut squares) = (0u32, 0u32);
    for row in plane.data.chunks(plane.stride) {
        for &pixel in &row[..plane.width] {
            let v = u32::from(pixel);
            sum += v;
            squares += v * v;
        }
    }
    let n = (plane.width * plane.height) as u32;
    (squares * n - sum * sum) / (n * n)
}

fn quadrant_variance(p: Plane8<'_>) -> [u32; 4] {
    std::array::from_fn(|i| {
        let (x, y) = (i % 2 * 8, i / 2 * 8);
        let w = p.width.saturating_sub(x).min(8);
        let h = p.height.saturating_sub(y).min(8);
        let n = (w * h) as u32;
        if n == 0 {
            return 0;
        }
        let (mut sum, mut squares) = (0, 0);
        for j in y..y + h {
            for &sample in &p.data[j * p.stride + x..][..w] {
                let v = u32::from(sample);
                sum += v;
                squares += v * v;
            }
        }
        // The full 8×8 footprint has exactly 2^12 sample pairs.
        let numerator = n * squares - sum * sum;
        if n == 64 {
            numerator
        } else {
            ((u64::from(numerator) << 12) / u64::from(n * n)) as u32
        }
    })
}

fn quadrant_moments(a: Plane8<'_>, b: Plane8<'_>) -> [[u32; 5]; 4] {
    std::array::from_fn(|q| {
        let (x, y) = (q % 2 * 8, q / 2 * 8);
        let mut sums = [0; 5];
        for j in y..(y + 8).min(a.height) {
            for i in x..(x + 8).min(a.width) {
                let s = u32::from(a.data[j * a.stride + i]);
                let r = u32::from(b.data[j * b.stride + i]);
                sums[0] += s;
                sums[1] += r;
                sums[2] += s * s;
                sums[3] += r * r;
                sums[4] += s.abs_diff(r).pow(2);
            }
        }
        sums
    })
}

fn luma8_variance(src: &Luma16, q: usize) -> u32 {
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    let (mut sum, mut squared) = (0u32, 0u32);
    for row in &src[y..y + 8] {
        for &sample in &row[x..x + 8] {
            let value = u32::from(sample);
            sum += value;
            squared += value * value;
        }
    }
    64 * squared - sum * sum
}

#[test]
fn paired_moments_match_unpadded_quadrants() {
    let a: [u8; 19 * 16] = std::array::from_fn(|i| (i * 137 + i / 5) as u8);
    let b: [u8; 23 * 16] = std::array::from_fn(|i| (i * 43 + i / 11) as u8);
    let dsp = DspFns::detect();
    for w in 1..=16 {
        for h in 1..=16 {
            let view = |data, stride| Plane8::new(Plane { data, stride }, w, h).unwrap();
            let (x, y) = (view(&a[1..], 19), view(&b[3..], 23));
            assert_eq!(dsp.quadrant_moments(x, y), Some(quadrant_moments(x, y)));
        }
    }
    let full = |data| Plane8::new(Plane { data, stride: 16 }, 16, 16).unwrap();
    let black = full(&[0; 256]);
    let white = full(&[255; 256]);
    assert_eq!(
        dsp.quadrant_moments(white, black),
        Some([[16320, 0, 4161600, 0, 4161600]; 4])
    );
    let short = Plane8::new(
        Plane {
            data: &a,
            stride: 16,
        },
        15,
        16,
    )
    .unwrap();
    assert_eq!(dsp.quadrant_moments(black, short), None);
}

#[test]
fn luma8_variance_matches_the_quadrant_batch() {
    let mut seed = 23u32;
    for mask in [0, 1, 15, 255] {
        for _ in 0..256 {
            let block: Luma16 = std::array::from_fn(|_| {
                std::array::from_fn(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    !((seed >> 24) as u8 & mask)
                })
            });
            let plane = Plane8 {
                data: block.as_flattened(),
                stride: 16,
                width: 16,
                height: 16,
            };
            let expected = quadrant_variance(plane).map(Some);
            for dsp in [DspFns::scalar(), DspFns::detect()] {
                let actual: [_; 4] = std::array::from_fn(|q| dsp.luma8_variance_q12(&block, q));
                assert_eq!(actual, expected);
                assert_eq!(dsp.luma8_variance_q12(&block, 4), None);
            }
        }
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
        let mut dst = dst;
        let mut sum = [0u32; N];
        for j in 0..N {
            let x = &a.data[j * a.stride..][..N];
            let y = &b.data[j * b.stride..][..N];
            for i in 0..N {
                sum[i] += u32::from(x[i].abs_diff(y[i])).pow(2);
            }
            if j == 1 {
                let partial = sum.iter().sum();
                if partial > limit {
                    return Some(partial);
                }
            }
            if let Some((data, stride)) = &mut dst {
                data[j * *stride..][..N].copy_from_slice(y);
            }
        }
        Some(sum.iter().sum())
    }

    /// Portable reference implementation for differential testing.
    pub fn scalar() -> &'static Self {
        &SCALAR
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
        Self::scalar()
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
    /// SATD plus mode penalty, mode and prediction, or None for scalar search.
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

#[derive(Clone, Copy)]
struct Window<'a> {
    plane: Plane8<'a>,
    col: usize,
    row: usize,
    dx: u8,
    dy: u8,
}

impl Window<'_> {
    #[inline]
    fn integer(&self) -> bool {
        self.dx | self.dy == 0
    }

    #[inline]
    fn offset(&self, x: usize, y: usize) -> usize {
        (self.row + y) * self.plane.stride + self.col + x
    }

    #[inline]
    fn integer_block(&self) -> Block {
        std::array::from_fn(|i| i32::from(self.plane.data[self.offset(i % 4, i / 4)]))
    }

    #[inline]
    fn integer8(&self) -> Pixels8 {
        std::array::from_fn(|j| *self.plane.data[self.offset(0, j)..].first_chunk().unwrap())
    }

    #[inline]
    fn tiled8(self, predict: fn(Window<'_>) -> Block) -> Pixels8 {
        let mut rows = [[0; 8]; 8];
        for i in 0..4 {
            let (x, y) = (i % 2 * 4, i / 2 * 4);
            let tile = Window {
                col: self.col + x,
                row: self.row + y,
                ..self
            };
            let block = predict(tile);
            for (j, row) in block.as_chunks::<4>().0.iter().enumerate() {
                rows[y + j][x..x + 4].copy_from_slice(&row.map(|v| v as u8));
            }
        }
        rows
    }

    // Select the edge path once for the entire candidate, never per tap.
    #[inline]
    fn interior(&self, w: usize, h: usize) -> bool {
        self.col >= 2
            && self.row >= 2
            && self.plane.width - self.col >= w + 3
            && self.plane.height - self.row >= h + 3
    }

    #[inline]
    fn luma<const EDGE: bool>(&self, x: usize, y: usize) -> i32 {
        let (col, row) = (self.col + x, self.row + y);
        let p = self.plane;
        luma_qpel(self.dx, self.dy, |i, j| {
            let (a, b) = if EDGE {
                (
                    col.saturating_add_signed(i as isize).min(p.width - 1),
                    row.saturating_add_signed(j as isize).min(p.height - 1),
                )
            } else {
                (
                    col.wrapping_add_signed(i as isize),
                    row.wrapping_add_signed(j as isize),
                )
            };
            p.data[b * p.stride + a]
        })
    }
}

fn luma_block(r: Window<'_>) -> Block {
    if r.interior(4, 4) {
        std::array::from_fn(|i| r.luma::<false>(i % 4, i / 4))
    } else {
        std::array::from_fn(|i| r.luma::<true>(i % 4, i / 4))
    }
}

fn chroma_block(r: Window<'_>) -> Block {
    let p = r.plane;
    std::array::from_fn(|i| {
        let (x, y) = (r.col + i % 4, r.row + i / 4);
        let right = (x + 1).min(p.width - 1);
        let bottom = (y + 1).min(p.height - 1);
        let row = |j: usize| &p.data[j * p.stride..][..p.width];
        chroma_eighth(
            [row(y)[x], row(y)[right], row(bottom)[x], row(bottom)[right]],
            r.dx,
            r.dy,
        )
    })
}

fn fractional_sad(src: Plane8<'_>, r: Window<'_>, sampling: Sampling, limit: u32) -> u32 {
    if r.interior(src.width, src.height) {
        score::<false>(src, r, sampling, limit)
    } else {
        score::<true>(src, r, sampling, limit)
    }
}

#[inline]
fn integer_sad(src: Plane8<'_>, r: Window<'_>, width: usize, limit: u32) -> u32 {
    let mut sad = 0;
    for y in 0..src.height {
        let a = &src.data[y * src.stride..][..width];
        let b = &r.plane.data[r.offset(0, y)..][..width];
        sad += a
            .iter()
            .zip(b)
            .map(|(&a, &b)| u32::from(a.abs_diff(b)))
            .sum::<u32>();
        if sad >= limit {
            return limit;
        }
    }
    sad
}

fn score<const EDGE: bool>(src: Plane8<'_>, r: Window<'_>, sampling: Sampling, limit: u32) -> u32 {
    let step = if sampling == Sampling::Staggered {
        2
    } else {
        1
    };
    let mut sad = 0;
    for y in (0..src.height).step_by(step) {
        let start = y * src.stride;
        for x in ((y / 2) % step..src.width).step_by(step) {
            sad += i32::from(src.data[start + x]).abs_diff(r.luma::<EDGE>(x, y));
        }
        if sad >= limit {
            return limit;
        }
    }
    sad
}

/// One raster-order macroblock of 8-bit luma.
pub type Luma16 = [[u8; 16]; 16];

/// One 4:2:0 chroma macroblock in raster order.
pub type Chroma8 = [[u8; 8]; 8];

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
        let mut flat = [[0; 16]; 16];
        for (rows, prediction) in source
            .as_chunks::<8>()
            .0
            .iter()
            .zip(flat.as_chunks_mut::<8>().0)
        {
            for x in [0, 8] {
                let sum = rows
                    .iter()
                    .map(|row| row[x..x + 8].iter().map(|&v| u32::from(v)).sum::<u32>())
                    .sum::<u32>();
                for row in prediction.iter_mut() {
                    row[x..x + 8].fill(((sum + 32) / 64) as u8);
                }
            }
        }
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

fn intra8_satd(src: &Pixels8, top: [u8; 8], left: [u8; 8], dc: u8) -> [u32; 3] {
    [
        satd8(src, &[top; 8]),
        satd8(src, &left.map(|p| [p; 8])),
        satd8(src, &[[dc; 8]; 8]),
    ]
}

fn satd8(a: &Pixels8, b: &Pixels8) -> u32 {
    // Each coefficient is a signed sum of at most 64 pixel differences.
    fn pass(mut v: [i16; 8]) -> [i16; 8] {
        for step in [1, 2, 4] {
            for pair in v.chunks_exact_mut(2 * step) {
                let (lo, hi) = pair.split_at_mut(step);
                for (x, y) in lo.iter_mut().zip(hi) {
                    (*x, *y) = (*x + *y, *x - *y);
                }
            }
        }
        v
    }
    let rows: [[i16; 8]; 8] = std::array::from_fn(|y| {
        pass(std::array::from_fn(|x| {
            i16::from(a[y][x]) - i16::from(b[y][x])
        }))
    });
    let mut total = 0;
    for x in 0..8 {
        let column = pass(rows.map(|row| row[x]));
        total += column
            .iter()
            .map(|c| u32::from(c.unsigned_abs()))
            .sum::<u32>();
    }
    (total + 2) / 4
}

#[test]
fn full_hadamard_cost() {
    let zero = [[0; 8]; 8];
    let white = [[255; 8]; 8];
    let mut impulse = zero;
    impulse[1][7] = 255;
    for dsp in [DspFns::scalar(), DspFns::detect()] {
        assert_eq!(dsp.satd_8x8(&white, &white), 0);
        assert_eq!(dsp.satd_8x8(&zero, &white), 4080);
        assert_eq!(dsp.satd_8x8(&impulse, &zero), 4080);
        // A 4×4 quadrant alone would have a tiled SATD of 2040.
        let quarter =
            std::array::from_fn(|y| std::array::from_fn(|x| if x < 4 && y < 4 { 255 } else { 0 }));
        assert_eq!(dsp.satd_8x8(&quarter, &zero), 4080);
    }
    let mut state = 2026_u32;
    let mut block = || {
        std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
        })
    };
    for _ in 0..256 {
        let (a, b) = (block(), block());
        assert_eq!(DspFns::detect().satd_8x8(&b, &a), satd8(&a, &b));
    }
}

#[test]
fn intra8_costs_match_independent_predictions() {
    let compare = |src: &Pixels8, top: [u8; 8], left: [u8; 8], dc| {
        let expected = intra8_satd(src, top, left, dc);
        assert_eq!(DspFns::detect().intra8_satd(src, top, left, dc), expected);
    };
    for fill in [0, 255] {
        for dc in [0, 1, 127, 128, 254, 255] {
            compare(&[[fill; 8]; 8], [255 - fill; 8], [fill; 8], dc);
        }
    }
    for i in 0..64 {
        let mut src = [[0; 8]; 8];
        src[i / 8][i % 8] = 255;
        compare(&src, src[i / 8], src.map(|row| row[i % 8]), 128);
    }
    let mut state = 314159u32;
    let mut byte = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state >> 24) as u8
    };
    for _ in 0..1024 {
        let src = std::array::from_fn(|_| std::array::from_fn(|_| byte()));
        let top = std::array::from_fn(|_| byte());
        let left = std::array::from_fn(|_| byte());
        compare(&src, top, left, byte());
    }
}

fn predict_mb(r: Window<'_>, dst: &mut Luma16) {
    for (y, line) in dst.iter_mut().enumerate() {
        for (x, pixel) in line.iter_mut().enumerate() {
            *pixel = r.luma::<true>(x, y) as u8;
        }
    }
}

fn sad_mb(a: &Luma16, b: &Luma16) -> [u32; 4] {
    std::array::from_fn(|q| {
        let x = q % 2 * 8;
        let y = q / 2 * 8;
        let mut lanes = [0u32; 8];
        for row in y..y + 8 {
            for (i, v) in lanes.iter_mut().enumerate() {
                *v += u32::from(a[row][x + i].abs_diff(b[row][x + i]));
            }
        }
        lanes.iter().sum()
    })
}

#[test]
fn quadrant_errors_match_integer_reference() {
    let dsp = DspFns::detect();
    let check = |a: &Luma16, b: &Luma16| {
        assert_eq!(dsp.sad_16x16(a, b), sad_mb(a, b));
        assert_eq!(dsp.scaled_rms_16x16(a, b), rms_mb(a, b));
        assert_eq!(dsp.satd_16x16(a, b), cost_mb(a, b));
    };
    for v in 0..=255u8 {
        let mut src = [[v; 16]; 16];
        check(&src, &[[0; 16]; 16]);
        src[0][8] = v.saturating_sub(1);
        src[8][0] = v.saturating_add(1);
        src[15][15] = 255 - v;
        check(&src, &[[0; 16]; 16]);
    }
    let mut state = 317u32;
    let mut block = || {
        std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
        })
    };
    for _ in 0..1024 {
        check(&block(), &block());
    }
}

#[test]
fn satd_preserves_row_and_quadrant_boundaries() {
    let dsp = DspFns::detect();
    let black = [[0; 16]; 16];
    for y in 0..16 {
        for x in 0..16 {
            let mut impulse = black;
            impulse[y][x] = 255;
            let mut expected = [0; 4];
            expected[y / 8 * 2 + x / 8] = 8 * 255;
            assert_eq!(dsp.satd_16x16(&black, &impulse), expected);
            assert_eq!(dsp.satd_16x16(&impulse, &black), expected);
        }
    }
    for mask in 0..16usize {
        let a: Luma16 = std::array::from_fn(|y| {
            std::array::from_fn(|x| {
                if ((4 * (y % 4) + x % 4) & mask).count_ones() % 2 == 0 {
                    255
                } else {
                    0
                }
            })
        });
        let b = a.map(|row| row.map(|v| 255 - v));
        assert_eq!(dsp.satd_16x16(&a, &b), cost_mb(&a, &b));
    }
}

fn rms_mb(a: &Luma16, b: &Luma16) -> [u32; 4] {
    std::array::from_fn(|q| {
        let mut sum = 0;
        let x = q % 2 * 8;
        for y in q / 2 * 8..q / 2 * 8 + 8 {
            for i in x..x + 8 {
                sum += u32::from(a[y][i].abs_diff(b[y][i])).pow(2);
            }
        }
        (sum * 64).isqrt()
    })
}

#[test]
fn scaled_rms_has_independent_quadrants_and_floors_the_root() {
    let mut p = [[0; 16]; 16];
    p[0][8] = 255;
    p[8][0] = 1;
    p[8][1] = 1;
    for row in &mut p[8..] {
        row[8..].fill(255);
    }
    for dsp in [DspFns::scalar(), DspFns::detect()] {
        assert_eq!(
            dsp.scaled_rms_16x16(&p, &[[0; 16]; 16]),
            [0, 2040, 11, 16320]
        );
    }
}

fn cost_mb(a: &Luma16, b: &Luma16) -> [u32; 4] {
    let mut costs = [0; 4];
    for y in (0..16).step_by(4) {
        for x in (0..16).step_by(4) {
            costs[y / 8 * 2 + x / 8] += super::satd(std::array::from_fn(|k| {
                let (i, j) = (y + k / 4, x + k % 4);
                i32::from(a[i][j]) - i32::from(b[i][j])
            }));
        }
    }
    costs
}

#[test]
fn spatial_satd_matches_independent_rounded_means() {
    let mut random = 13u32;
    for n in 0..513 {
        let mut src = [[0; 16]; 16];
        let mut sums = [0; 4];
        for (y, row) in src.iter_mut().enumerate() {
            for (x, v) in row.iter_mut().enumerate() {
                random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                *v = match n {
                    0 => 255,
                    1 => [0, 255, 31, 180][y / 8 * 2 + x / 8],
                    2..=65 => u8::from((y % 8 * 8 + x % 8) < n - 2),
                    _ => (random >> 24) as u8,
                };
                sums[y / 8 * 2 + x / 8] += u32::from(*v);
            }
        }
        let means = sums.map(|v| ((v + 32) / 64) as u8);
        let pred = std::array::from_fn(|y| std::array::from_fn(|x| means[y / 8 * 2 + x / 8]));
        let expected = cost_mb(&src, &pred).iter().sum::<u32>();
        for dsp in [DspFns::scalar(), DspFns::detect()] {
            assert_eq!(dsp.spatial_satd_16x16(&src), expected);
        }
    }
}

#[test]
fn macroblocks_match_individual_predictions_and_costs() {
    let stride = 37;
    let mut seed = 7u32;
    let bytes: Vec<_> = (0..stride * 31 + 32)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as u8
        })
        .collect();
    let view = Plane8::new(
        Plane {
            data: &bytes,
            stride,
        },
        32,
        32,
    )
    .unwrap();
    let src = std::array::from_fn(|y| std::array::from_fn(|x| bytes[16 * y + x]));
    for dsp in [DspFns::scalar(), DspFns::detect()] {
        let mut dst = [[77; 16]; 16];
        assert_eq!(dsp.luma_8x8(view, [100, 0]), None);
        assert_eq!(dsp.luma_8x8(view, [0, 100]), None);
        assert_eq!(dsp.luma_16x16(view, [68, 0], &mut dst), None);
        assert_eq!(dst, [[77; 16]; 16]);
        for (x, y) in [(0, 0), (1, 8), (2, 2), (13, 13), (14, 2), (16, 16), (7, 9)] {
            for phase in 0..16 {
                let (a, b) = (4 * x + phase % 4, 4 * y + phase / 4);
                dsp.luma_16x16(view, [a, b], &mut dst).unwrap();
                for q in 0..4 {
                    let (col, row) = (q % 2 * 8, q / 2 * 8);
                    let pixels = dsp.luma_8x8(view, [a + 4 * col, b + 4 * row]).unwrap();
                    for (j, line) in pixels.iter().enumerate() {
                        assert_eq!(*line, dst[row + j][col..col + 8]);
                    }
                }
                for i in 0..16 {
                    let (col, row) = (i % 4 * 4, i / 4 * 4);
                    let block = DspFns::scalar()
                        .luma_4x4(view, [a + 4 * col, b + 4 * row])
                        .unwrap();
                    for k in 0..16 {
                        assert_eq!(i32::from(dst[row + k / 4][col + k % 4]), block[k]);
                    }
                }
                assert_eq!(dsp.satd_16x16(&src, &dst), cost_mb(&src, &dst));
            }
        }
        assert_eq!(dsp.satd_16x16(&[[0; 16]; 16], &[[255; 16]; 16]), [8160; 4]);
    }
}

/// Quantizer for 4×4 coefficients. The three multipliers select even/even,
/// mixed parity and odd/odd frequencies. Rounding uses a one-third bias.
#[derive(Clone, Copy)]
pub struct Quant4 {
    mul: [i16; 3],
    shift: u32,
}

impl Quant4 {
    /// Accept nonnegative factors and the range of shifts for 8-bit QP 0..51.
    pub fn new(mul: [i16; 3], shift: u32) -> Option<Self> {
        (mul.iter().all(|&v| v >= 0) && (15..=23).contains(&shift)).then_some(Self { mul, shift })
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

impl Quant4 {
    #[inline]
    fn apply(self, coeff: Block) -> Block {
        std::array::from_fn(|j| {
            let m = i32::from(self.mul[j % 2 + j / 4 % 2]);
            let c = coeff[j];
            c.signum() * ((c.abs() * m + (1 << self.shift) / 3) >> self.shift)
        })
    }
}

fn chroma_levels<const RAW: bool>(
    src: &Chroma8,
    pred: &Chroma8,
    q: Quant4,
    out: &mut [Block; 4],
) -> ([i32; 4], u8) {
    let mut dc = [0; 4];
    let mut mask = 0;
    for (i, dst) in out.iter_mut().enumerate() {
        let (x, y) = (i % 2 * 4, i / 2 * 4);
        let mut coeff = super::forward(std::array::from_fn(|j| {
            let (a, b) = (y + j / 4, x + j % 4);
            i32::from(src[a][b]) - i32::from(pred[a][b])
        }));
        dc[i] = std::mem::take(&mut coeff[0]);
        let values = q.apply(coeff);
        if values != [0; 16] {
            *dst = if RAW { coeff } else { values };
            mask |= 1 << i;
        }
    }
    (dc, mask)
}

fn levels(src: &Luma16, pred: &Luma16, q: Quant4, out: &mut [Block; 16]) -> u16 {
    luma_levels::<false>(src, pred, q, out, None)
}

fn candidates(src: &Luma16, pred: &Luma16, q: Quant4, out: &mut [Block; 16]) -> u16 {
    luma_levels::<true>(src, pred, q, out, None)
}

fn intra16_levels(src: &Luma16, pred: &Luma16, q: Quant4, out: &mut [Block; 16]) -> (Block, u16) {
    let mut dc = [0; 16];
    let mask = luma_levels::<false>(src, pred, q, out, Some(&mut dc));
    (dc, mask)
}

#[inline]
fn luma_levels<const RAW: bool>(
    src: &Luma16,
    pred: &Luma16,
    q: Quant4,
    out: &mut [Block; 16],
    mut dc: Option<&mut Block>,
) -> u16 {
    let mut mask = 0;
    for (i, dst) in out.iter_mut().enumerate() {
        let x = i / 4 % 2 * 8 + i % 2 * 4;
        let y = i / 8 * 8 + i / 2 % 2 * 4;
        let mut coeff = super::forward(std::array::from_fn(|j| {
            let (a, b) = (y + j / 4, x + j % 4);
            i32::from(src[a][b]) - i32::from(pred[a][b])
        }));
        if let Some(dc) = dc.as_deref_mut() {
            dc[y + x / 4] = std::mem::take(&mut coeff[0]);
        }
        let values = q.apply(coeff);
        if values != [0; 16] {
            *dst = if RAW { coeff } else { values };
            mask |= 1 << i;
        }
    }
    mask
}

#[test]
fn isolated_residual_preserves_block_and_frequency_order() {
    let pred = [[128; 16]; 16];
    let q = Quant4::new([13107, 8066, 5243], 15).unwrap();
    for i in 0..16 {
        let mut src = pred;
        // An asymmetric impulse distinguishes horizontal and vertical AC.
        let x = i / 4 % 2 * 8 + i % 2 * 4;
        let y = i / 8 * 8 + i / 2 % 2 * 4;
        src[y][x + 1] = 255;
        let mut expected = [[-1; 16]; 16];
        let mut actual = expected;
        assert_eq!(levels(&src, &pred, q, &mut expected), 1 << i);
        let dsp = DspFns::detect();
        assert_eq!(dsp.inter_levels(&src, &pred, q, &mut actual), 1 << i);
        assert_eq!(actual, expected);
        assert_eq!(dsp.satd_16x16(&src, &pred), cost_mb(&src, &pred));
    }
}

#[test]
fn fused_levels_match_separate_operations() {
    let mut seed = 11u32;
    let mut tile = || {
        std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
        })
    };
    let a = tile();
    let b = tile();
    let mut one = a;
    one[15][7] ^= 255;
    assert!(Quant4::new([-1, 0, 1], 15).is_none());
    assert!(Quant4::new([1; 3], 24).is_none());
    for shift in 15..=23 {
        for factors in [[13107, 8066, 5243], [i16::MAX; 3], [0, 1, 8]] {
            let q = Quant4::new(factors, shift).unwrap();
            for (a, b) in [
                (&a, &b),
                (&a, &a),
                (&one, &a),
                (&[[0; 16]; 16], &[[255; 16]; 16]),
            ] {
                let mut x = [[9; 16]; 16];
                let mut y = x;
                let mask = levels(a, b, q, &mut x);
                assert_eq!(mask, DspFns::detect().inter_levels(a, b, q, &mut y));
                assert_eq!(x, y);
                // A second quantizer needs the original transform only where
                // the ordinary scalar pass would have written a block.
                let mut raw = [[9; 16]; 16];
                let mut actual = raw;
                assert_eq!(mask, DspFns::scalar().inter_candidates(a, b, q, &mut raw));
                assert_eq!(
                    mask,
                    DspFns::detect().inter_candidates(a, b, q, &mut actual)
                );
                assert_eq!(raw, actual);
                for (i, coeff) in raw.into_iter().enumerate() {
                    if mask & (1 << i) == 0 {
                        assert_eq!(coeff, [9; 16]);
                    } else {
                        assert_eq!(q.apply(coeff), x[i]);
                    }
                }
                let mut x = [[9; 16]; 16];
                let mut y = x;
                assert_eq!(
                    intra16_levels(a, b, q, &mut x),
                    DspFns::detect().intra16_levels(a, b, q, &mut y)
                );
                assert_eq!(x, y);
            }
        }
    }
}

#[test]
fn intra16_raster_dc_and_coded_ac_are_separate() {
    let q = Quant4::new([13107, 8066, 5243], 15).unwrap();
    let pred = [[128; 16]; 16];
    let flat = std::array::from_fn(|y| std::array::from_fn(|x| 120 + (y / 4 * 4 + x / 4) as u8));
    let dc: Block = std::array::from_fn(|i| (i as i32 - 8) * 16);
    for dsp in [DspFns::scalar(), DspFns::detect()] {
        let mut out = [[9; 16]; 16];
        assert_eq!(dsp.intra16_levels(&flat, &pred, q, &mut out), (dc, 0));
        assert_eq!(out, [[9; 16]; 16]);
        for i in 0..16 {
            let (x, y) = (i % 4 * 4, i / 4 * 4);
            let mut src = flat;
            src[y][x] += 64;
            src[y][x + 1] -= 64;
            let index = i / 8 * 8 + i % 4 / 2 * 4 + i / 4 % 2 * 2 + i % 2;
            let mut levels = [[0; 16]; 16];
            let (means, mask) = dsp.intra16_levels(&src, &pred, q, &mut levels);
            assert_eq!(means, dc);
            assert_eq!(mask, 1 << index);
            assert_eq!(levels[index][0], 0);
            assert_ne!(levels[index], [0; 16]);
        }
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

fn luma_edge(pixels: &mut [u8], stride: usize, vertical: bool, at: [u8; 2], bs: [u8; 4]) {
    let (along, step) = if vertical { (stride, 1) } else { (1, stride) };
    for (segment, strength) in bs.into_iter().enumerate() {
        if strength == 0 {
            continue;
        }
        for j in 0..4 {
            let start = (4 * segment + j) * along;
            let mut line = std::array::from_fn(|i| pixels[start + i * step]);
            super::filter_line(&mut line, at, strength, false);
            for i in 1..7 {
                pixels[start + i * step] = line[i];
            }
        }
    }
}

fn chroma_edge(pixels: &mut [u8], stride: usize, vertical: bool, at: [u8; 2], bs: [u8; 4]) {
    let (along, step) = if vertical { (stride, 1) } else { (1, stride) };
    for (pair, strength) in bs.into_iter().enumerate() {
        if strength == 0 {
            continue;
        }
        for j in [2 * pair, 2 * pair + 1] {
            let start = j * along;
            let mut line = [0; 8];
            for (i, tap) in line[2..6].iter_mut().enumerate() {
                *tap = pixels[start + i * step];
            }
            super::filter_line(&mut line, at, strength, true);
            pixels[start + step] = line[3];
            pixels[start + 2 * step] = line[4];
        }
    }
}

fn weak_luma(pixels: &mut [u8], stride: usize, vertical: bool, qp: u8, strength: u8) {
    let (along, step) = if vertical { (stride, 1) } else { (1, stride) };
    for j in 0..4 {
        let mut line = std::array::from_fn(|i| pixels[j * along + i * step]);
        super::deblock(&mut line, qp, strength, false);
        for i in 2..6 {
            pixels[j * along + i * step] = line[i];
        }
    }
}

#[test]
fn weak_filter_matches_individual_lines() {
    let mut seed = 93u32;
    for vertical in [false, true] {
        let len = if vertical { 3 * 11 + 8 } else { 7 * 11 + 4 };
        let dsp = DspFns::detect();
        let mut pixels = [0; 81];
        assert_eq!(
            dsp.weak_luma(&mut pixels[..len - 1], 11, vertical, 24, 2),
            None
        );
        assert_eq!(
            dsp.weak_luma(&mut pixels, usize::MAX, vertical, 24, 2),
            None
        );
        for qp in 0..=51 {
            for strength in 1..=3 {
                for base in [0, 32, 128, 255] {
                    for v in &mut pixels {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        *v = (base + (seed >> 27) as i32 - 16).clamp(0, 255) as u8;
                    }
                    let mut reference = pixels;
                    weak_luma(&mut reference, 11, vertical, qp, strength);
                    dsp.weak_luma(&mut pixels[..len], 11, vertical, qp, strength)
                        .unwrap();
                    assert_eq!(pixels, reference);
                }
            }
        }
    }
}

#[test]
fn sparse_search_validates_the_full_diamond_and_preserves_ties() {
    let data = [17; 21 * 27 + 22];
    let r = Plane8::new(
        Plane {
            data: &data,
            stride: 27,
        },
        22,
        22,
    )
    .unwrap();
    let samples = [[255; 4]; 4];
    let dsp = DspFns::detect();
    for pos in [[6, 7], [7, 6], [8, 7], [7, 8], [usize::MAX, 7]] {
        assert_eq!(dsp.sparse_search(samples, r, pos), None);
    }
    if dsp.sparse_search.is_some() {
        assert_eq!(dsp.sparse_search(samples, r, [7, 7]), Some([0, 0]));
        for (axis, expected) in [(0, [7, 0]), (1, [0, 7])] {
            let gradient: [u8; 21 * 27 + 22] =
                std::array::from_fn(|i| [i % 27, i / 27][axis] as u8);
            let r = Plane8::new(
                Plane {
                    data: &gradient,
                    stride: 27,
                },
                22,
                22,
            )
            .unwrap();
            assert_eq!(dsp.sparse_search(samples, r, [7, 7]), Some(expected));
            assert_eq!(
                dsp.sparse_search([[0; 4]; 4], r, [7, 7]),
                Some(expected.map(|x| -x))
            );
        }
    }
}

#[test]
fn integer_diamond_matches_full_sad_at_both_margins() {
    let bytes: Vec<_> = (0..29 * 23 + 24)
        .map(|i| ((i * i + i * 23) >> 3) as u8)
        .collect();
    let plane = Plane {
        data: &bytes,
        stride: 29,
    };
    let r = Plane8::new(plane, 24, 24).unwrap();
    let src = Plane8::new(plane, 16, 16).unwrap();
    let dsp = DspFns::detect();
    for pos in [[3, 4], [4, 3], [5, 4], [4, 5], [4, usize::MAX]] {
        assert!(dsp.diamond_costs(src, r, pos, 4).is_none());
    }
    for step in [0, 5, usize::MAX] {
        assert!(dsp.diamond_costs(src, r, [4, 4], step).is_none());
    }
    assert!(
        dsp.diamond_costs(Plane8::new(plane, 16, 15).unwrap(), r, [4, 4], 1)
            .is_none()
    );
    if dsp.diamond_costs.is_none() {
        return;
    }
    for d in [1, 2, 4] {
        for x in d..=8 - d {
            for y in d..=8 - d {
                let scores = dsp.diamond_costs(src, r, [x, y], d).unwrap();
                let points = [[x - d, y], [x + d, y], [x, y - d], [x, y + d]];
                let expected = points.map(|[a, b]| {
                    DspFns::scalar()
                        .luma_sad(src, r, [a * 4, b * 4], Sampling::Full, u32::MAX)
                        .unwrap()
                });
                assert_eq!(scores.map(u32::from), expected);
            }
        }
    }
    let white = Plane8::new(
        Plane {
            data: &[255; 256],
            stride: 16,
        },
        16,
        16,
    )
    .unwrap();
    let black = Plane8::new(
        Plane {
            data: &[0; 576],
            stride: 24,
        },
        24,
        24,
    )
    .unwrap();
    assert_eq!(dsp.diamond_costs(white, black, [4, 4], 4), Some([65280; 4]));
}

#[test]
fn axial_batch_matches_staggered_search_at_both_margins() {
    let mut state = 1u32;
    let bytes: Vec<_> = (0..29 * 23 + 24)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        })
        .collect();
    let plane = Plane {
        data: &bytes,
        stride: 29,
    };
    let r = Plane8::new(plane, 24, 24).unwrap();
    let src = Plane8::new(plane, 16, 16).unwrap();
    let dsp = DspFns::detect();
    for pos in [[2, 3], [3, 2], [6, 5], [5, 6], [usize::MAX, 4]] {
        assert!(dsp.axial_costs(src, r, pos).is_none());
    }
    assert!(
        dsp.axial_costs(Plane8::new(plane, 15, 16).unwrap(), r, [3, 3])
            .is_none()
    );
    if dsp.axial_costs.is_none() {
        return;
    }
    for x in 3..=5 {
        for y in 3..=5 {
            let scores = dsp.axial_costs(src, r, [x, y]).unwrap();
            let scalar = |dx: isize, dy: isize| {
                DspFns::scalar()
                    .luma_sad(
                        src,
                        r,
                        [
                            (4 * x).wrapping_add_signed(dx),
                            (4 * y).wrapping_add_signed(dy),
                        ],
                        Sampling::Staggered,
                        u32::MAX,
                    )
                    .unwrap()
            };
            assert_eq!(u32::from(scores[0]), scalar(0, 0));
            for (i, (dx, dy)) in [(-1, 0), (1, 0), (0, -1), (0, 1)].into_iter().enumerate() {
                for step in 1..=3 {
                    assert_eq!(
                        u32::from(scores[3 * i + step]),
                        scalar(dx * step as isize, dy * step as isize)
                    );
                }
            }
        }
    }
}

#[test]
fn chroma_edge_matches_scalar_for_every_strength_pattern() {
    let mut seed = 71u32;
    let dsp = DspFns::detect();
    for vertical in [false, true] {
        let len = if vertical { 7 * 11 + 4 } else { 3 * 11 + 8 };
        for qp in 0..=51 {
            for pattern in 0..=256u16 {
                let bs = if pattern == 256 {
                    [4; 4]
                } else {
                    std::array::from_fn(|i| ((pattern >> (2 * i)) & 3) as u8)
                };
                // Half of the patterns use slice offsets.
                let at = [qp, (qp + (pattern % 2 * pattern % 52) as u8) % 52];
                let base = [0, 128, 255][usize::from(pattern) % 3];
                let mut pixels = [0; 81];
                for v in &mut pixels {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *v = (base + (seed >> 28) as i32 - 8).clamp(0, 255) as u8;
                }
                let mut expected = pixels;
                chroma_edge(&mut expected, 11, vertical, at, bs);
                dsp.chroma_edge_offset(&mut pixels[..len], 11, vertical, at, bs)
                    .unwrap();
                assert_eq!(
                    pixels, expected,
                    "vertical={vertical}, at={at:?}, bs={bs:?}"
                );
            }
        }
    }
}

#[test]
fn chroma_edge_rejects_invalid_inputs_without_writes() {
    let dsp = DspFns::detect();
    for vertical in [false, true] {
        let len = if vertical { 7 * 11 + 4 } else { 3 * 11 + 8 };
        let original = std::array::from_fn::<_, 81, _>(|i| i as u8);
        let mut data = original;
        for (n, stride, qp, bs) in [
            (len - 1, 11, 51, [3; 4]),
            (len, 3, 51, [3; 4]),
            (len, usize::MAX, 51, [3; 4]),
            (len, 11, 52, [3; 4]),
            (len, 11, 51, [4, 3, 4, 4]),
            (len, 11, 51, [5; 4]),
        ] {
            assert_eq!(
                dsp.chroma_edge(&mut data[..n], stride, vertical, qp, bs),
                None
            );
            assert_eq!(data, original);
        }
    }
}

#[test]
fn luma_edge_matches_individual_lines() {
    let mut seed = 31u32;
    let dsp = DspFns::detect();
    for vertical in [false, true] {
        let len = if vertical { 15 * 19 + 8 } else { 7 * 19 + 16 };
        for qp in 0..=51 {
            for pattern in 0..=256u16 {
                let bs = if pattern == 256 {
                    [4; 4]
                } else {
                    std::array::from_fn(|i| ((pattern >> (2 * i)) & 3) as u8)
                };
                // Half of the patterns use slice offsets.
                let at = [qp, (qp + (pattern % 2 * pattern % 52) as u8) % 52];
                // Exercise asymmetric strong filtering, clipping near both
                // limits and mixed weak strengths including disabled segments.
                for base in [0, 128, 255] {
                    let mut pixels = [0; 293];
                    for v in &mut pixels {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        *v = (base + (seed >> 27) as i32 - 16).clamp(0, 255) as u8;
                    }
                    let mut expected = pixels;
                    luma_edge(&mut expected, 19, vertical, at, bs);
                    dsp.luma_edge_offset(&mut pixels[..len], 19, vertical, at, bs)
                        .unwrap();
                    assert_eq!(
                        pixels, expected,
                        "vertical={vertical}, at={at:?}, bs={bs:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn strong_edge_uses_independent_sides_and_strict_thresholds() {
    // At QP 32, alpha = 32, beta = 9 and the wide filter needs a
    // boundary difference below 10. Mix all paths in the same vector.
    let lines = [
        [92, 92, 99, 100, 109, 110, 117, 117],
        [92, 91, 99, 100, 109, 110, 117, 117],
        [92, 92, 99, 100, 109, 110, 118, 117],
        [92, 92, 99, 100, 110, 111, 117, 117],
        [92, 92, 99, 100, 132, 133, 138, 138],
        [92, 92, 91, 100, 109, 110, 117, 117],
        [92, 92, 99, 100, 109, 118, 117, 117],
        [255, 250, 247, 247, 248, 255, 255, 255],
    ];
    for vertical in [true, false] {
        let stride = if vertical { 8 } else { 16 };
        let mut input = [0; 128];
        let mut expected = input;
        for j in 0..16 {
            let mut line = lines[j % 8];
            if j >= 8 {
                line.reverse();
            }
            let index = |i| {
                if vertical {
                    j * stride + i
                } else {
                    i * stride + j
                }
            };
            for i in 0..8 {
                input[index(i)] = line[i];
            }
            super::deblock(&mut line, 32, 4, false);
            for i in 0..8 {
                expected[index(i)] = line[i];
            }
        }
        DspFns::detect()
            .luma_edge(&mut input, stride, vertical, 32, [4; 4])
            .unwrap();
        assert_eq!(input, expected);
    }
}

#[test]
fn luma_edge_rejects_invalid_inputs_without_writes() {
    let dsp = DspFns::detect();
    for vertical in [false, true] {
        let len = if vertical { 15 * 19 + 8 } else { 7 * 19 + 16 };
        let original = std::array::from_fn::<_, 293, _>(|i| i as u8);
        let mut data = original;
        for (n, stride, qp, bs) in [
            (len - 1, 19, 51, [3; 4]),
            (len, if vertical { 7 } else { 15 }, 51, [3; 4]),
            (len, usize::MAX, 51, [3; 4]),
            (len, 19, 52, [3; 4]),
            (len, 19, 51, [4, 3, 4, 4]),
            (len, 19, 51, [5; 4]),
        ] {
            assert_eq!(
                dsp.luma_edge(&mut data[..n], stride, vertical, qp, bs),
                None
            );
            assert_eq!(data, original);
        }
    }
}

// Normal equations for the local linear model. Keep the unscaled central
// differences so the dot products are exact even on a one-level edge.
fn gradient(src: Plane8<'_>, r: Window<'_>) -> [i32; 5] {
    let mut sums = [0; 5];
    let stride = r.plane.stride;
    let data = r.plane.data;
    for j in 0..16 {
        let row = r.offset(0, j);
        for i in 0..16 {
            let k = row + i;
            let x = i32::from(data[k + 1]) - i32::from(data[k - 1]);
            let y = i32::from(data[k + stride]) - i32::from(data[k - stride]);
            let d = i32::from(src.data[j * src.stride + i]) - i32::from(data[k]);
            for (s, v) in sums.iter_mut().zip([x * x, x * y, y * y, x * d, y * d]) {
                *s += v;
            }
        }
    }
    sums
}

// The two products are bounded by (256 * 255)^2 < 2^32.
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

fn intra_cost(src: &Luma16, left: &[u8; 16], top: &[u8; 16], limit: u32) -> u32 {
    let mut sum = 0;
    for y in (0..16).step_by(4) {
        let above = if y == 0 { top } else { &src[y - 1] };
        for x in (0..16).step_by(4) {
            let l = |j: usize| {
                i32::from(if x == 0 {
                    left[y + j]
                } else {
                    src[y + j][x - 1]
                })
            };
            let t = |i: usize| i32::from(above[x + i]);
            let dc = ((0..4).map(|k| l(k) + t(k)).sum::<i32>() + 4) >> 3;
            let block: Block = std::array::from_fn(|k| src[y + k / 4][x + k % 4].into());
            sum += super::satd(block.map(|v| v - dc))
                .min(super::satd(std::array::from_fn(|k| block[k] - l(k / 4))))
                .min(super::satd(std::array::from_fn(|k| block[k] - t(k % 4))));
            if sum >= limit {
                return limit;
            }
        }
    }
    sum
}

fn add_dc(a: &Luma16, b: &Luma16, mut cost: [u32; 4]) -> [u32; 4] {
    for (i, value) in cost.iter_mut().enumerate() {
        let (x, y) = (i % 2 * 8, i / 2 * 8);
        let mut dc = 0;
        for j in y..y + 8 {
            for k in x..x + 8 {
                dc += i32::from(a[j][k]) - i32::from(b[j][k]);
            }
        }
        *value += dc.unsigned_abs() / 4;
    }
    cost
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

fn weak_edge(
    pixels: &mut [u8],
    stride: usize,
    vertical: bool,
    qp: u8,
    strengths: [u8; 4],
    chroma: bool,
) {
    let (along, step) = if vertical { (stride, 1) } else { (1, stride) };
    let n = if chroma { 2 } else { 4 };
    for (k, bs) in strengths.into_iter().enumerate() {
        if bs == 0 {
            continue;
        }
        for j in k * n..k * n + n {
            let mut line = std::array::from_fn(|i| pixels[j * along + i * step]);
            super::deblock(&mut line, qp, bs, chroma);
            for i in 2..6 {
                pixels[j * along + i * step] = line[i];
            }
        }
    }
}

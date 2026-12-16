//! Block-level dispatch for single-reference, progressive 8-bit motion.
use super::{Block, chroma_eighth, luma_qpel};
use wmedia_core::Plane;

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
mod avx2;

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[allow(unsafe_code)]
mod neon;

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
type ChromaLevels = fn(&Chroma8, &Chroma8, Quant4, &mut [Block; 4]) -> ([i32; 4], u8);
type DiamondCosts = fn(Plane8<'_>, Window<'_>, usize) -> [u16; 4];
type AxialCosts = fn(Plane8<'_>, Window<'_>) -> [u16; 13];

/// Function table selected once when opening an encoder. Kernels operate on
/// validated blocks, without indirect calls inside the pixel loop.
pub struct DspFns {
    gradient: fn(Plane8<'_>, Window<'_>) -> [i32; 5],
    variance16: fn(Plane8<'_>) -> u32,
    forward8: fn([i32; 64]) -> [i32; 64],
    inverse8: fn([i32; 64]) -> [i32; 64],
    diamond_costs: Option<DiamondCosts>,
    axial_costs: Option<AxialCosts>,
    luma: fn(Window<'_>) -> Block,
    chroma_mb: fn(Window<'_>) -> Chroma8,
    chroma: fn(Window<'_>) -> Block,
    predict_mb: fn(Window<'_>, &mut Luma16),
    chroma_levels: ChromaLevels,
    levels: fn(&Luma16, &Luma16, Quant4, &mut [Block; 16]) -> u16,
    cost_mb: fn(&Luma16, &Luma16) -> [u32; 4],
    cost_dc: fn(&Luma16, &Luma16) -> [u32; 4],
    intra_cost: fn(&Luma16, &[u8; 16], &[u8; 16], u32) -> u32,
    weak_edge: fn(&mut [u8], usize, bool, u8, [u8; 4], bool),
    weak_luma: fn(&mut [u8], usize, bool, u8, u8),
    quadrants: Option<Quadrants>,
    cross: Option<fn(Plane8<'_>, Window<'_>) -> [u32; 9]>,
    integer16: fn(Plane8<'_>, Window<'_>, u32) -> u32,
    fractional_sad: fn(Plane8<'_>, Window<'_>, Sampling, u32) -> u32,
}

static SCALAR: DspFns = DspFns {
    gradient,
    variance16: variance,
    forward8: |b| transform8(b, forward8),
    inverse8: |b| transform8(b, inverse8),
    diamond_costs: None,
    axial_costs: None,
    luma: luma_block,
    chroma_mb,
    chroma: chroma_block,
    predict_mb,
    cost_mb,
    cost_dc: |a, b| add_dc(a, b, cost_mb(a, b)),
    intra_cost,
    chroma_levels,
    levels,
    weak_luma,
    weak_edge,
    quadrants: None,
    cross: None,
    integer16: |src, r, limit| integer_sad(src, r, 16, limit),
    fractional_sad,
};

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
fn variance(src: Plane8<'_>) -> u32 {
    let (mut sum, mut squares) = (0u32, 0u32);
    for j in 0..src.height {
        for &sample in &src.data[j * src.stride..][..src.width] {
            let v = u32::from(sample);
            sum += v;
            squares += v * v;
        }
    }
    let n = (src.width * src.height) as u32;
    (squares * n - sum * sum) / (n * n)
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
        match (src.width, src.height) {
            (16, 16) => Some((self.variance16)(src)),
            (1..=16, 1..=16) => Some(variance(src)),
            _ => None,
        }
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
            return &neon::TABLE;
        }
        Self::scalar()
    }

    /// H.264 High 8×8 forward integer transform of raster-order
    /// pixel differences in -255..=255.
    #[inline]
    pub fn forward_8x8(&self, block: [i32; 64]) -> [i32; 64] {
        (self.forward8)(block)
    }

    /// Inverse 8×8 transform of valid dequantized 8-bit coefficients.
    /// The caller rounds and shifts by six before adding to the predictor.
    #[inline]
    pub fn inverse_8x8(&self, block: [i32; 64]) -> [i32; 64] {
        (self.inverse8)(block)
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

    /// Predict one 4:2:0 chroma plane at an absolute eighth-sample position.
    #[inline]
    pub fn chroma_8x8(&self, reference: Plane8<'_>, position: [usize; 2]) -> Option<Chroma8> {
        let r = reference.window(position, 3, 8, 8)?;
        Some(if r.integer() {
            std::array::from_fn(|j| *r.plane.data[r.offset(0, j)..].first_chunk::<8>().unwrap())
        } else {
            (self.chroma_mb)(r)
        })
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

// Extend the six-tap footprint once for all twelve fractional probes.
#[inline(never)]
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

#[inline]
fn forward8([a, b, c, d, e, f, g, h]: [i32; 8]) -> [i32; 8] {
    let (s, t, u, v) = (a + h, b + g, c + f, d + e);
    let (p, q, r, l) = (s + v, t + u, s - v, t - u);
    let (a, b, c, d) = (a - h, b - g, c - f, d - e);
    let m = b + c + a + (a >> 1);
    let n = a - d - c - (c >> 1);
    let o = a + d - b - (b >> 1);
    let k = b - c + d + (d >> 1);
    [
        p + q,
        m + (k >> 2),
        r + (l >> 1),
        n + (o >> 2),
        p - q,
        o - (n >> 2),
        (r >> 1) - l,
        (m >> 2) - k,
    ]
}

#[inline]
fn inverse8([a, b, c, d, e, f, g, h]: [i32; 8]) -> [i32; 8] {
    let (s, t, u, v) = (a + e, a - e, (c >> 1) - g, c + (g >> 1));
    let (p, q, r, l) = (s + v, t + u, t - u, s - v);
    let m = -d + f - h - (h >> 1);
    let n = b + h - d - (d >> 1);
    let o = -b + h + f + (f >> 1);
    let k = d + f + b + (b >> 1);
    let (i, j, x, y) = (m + (k >> 2), n + (o >> 2), (n >> 2) - o, k - (m >> 2));
    [p + y, q + x, r + j, l + i, l - i, r - j, q - x, p - y]
}

#[inline]
fn transform8(mut block: [i32; 64], pass: fn([i32; 8]) -> [i32; 8]) -> [i32; 64] {
    for row in block.as_chunks_mut::<8>().0 {
        *row = pass(*row);
    }
    for x in 0..8 {
        let col = pass(std::array::from_fn(|i| block[i * 8 + x]));
        for i in 0..8 {
            block[i * 8 + x] = col[i];
        }
    }
    block
}

fn luma_block(r: Window<'_>) -> Block {
    if r.interior(4, 4) {
        std::array::from_fn(|i| r.luma::<false>(i % 4, i / 4))
    } else {
        std::array::from_fn(|i| r.luma::<true>(i % 4, i / 4))
    }
}

fn chroma_mb(r: Window<'_>) -> Chroma8 {
    let mut dst = [[0; 8]; 8];
    for i in 0..4 {
        let (x, y) = (i % 2 * 4, i / 2 * 4);
        let block = chroma_block(Window {
            col: r.col + x,
            row: r.row + y,
            ..r
        });
        for j in 0..16 {
            dst[y + j / 4][x + j % 4] = block[j] as u8;
        }
    }
    dst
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

/// One 8×8 plane of a 4:2:0 macroblock in raster order.
pub type Chroma8 = [[u8; 8]; 8];

/// One raster-order macroblock of 8-bit luma.
pub type Luma16 = [[u8; 16]; 16];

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

fn predict_mb(r: Window<'_>, dst: &mut Luma16) {
    for (y, line) in dst.iter_mut().enumerate() {
        for (x, pixel) in line.iter_mut().enumerate() {
            *pixel = r.luma::<true>(x, y) as u8;
        }
    }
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
        assert_eq!(dsp.luma_16x16(view, [68, 0], &mut dst), None);
        assert_eq!(dst, [[77; 16]; 16]);
        for (x, y) in [(0, 0), (1, 8), (2, 2), (13, 13), (14, 2), (16, 16), (7, 9)] {
            for phase in 0..16 {
                let (a, b) = (4 * x + phase % 4, 4 * y + phase / 4);
                dsp.luma_16x16(view, [a, b], &mut dst).unwrap();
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
    /// Transform four 4×4 blocks in raster order. Return raw DC values for
    /// the separate 2×2 transform and a mask of blocks with quantized AC.
    /// Only marked blocks are written, with their DC slot set to zero.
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
    fn quantize(self, coeff: Block) -> Block {
        std::array::from_fn(|j| {
            let m = i32::from(self.mul[j % 2 + j / 4 % 2]);
            let c = coeff[j];
            c.signum() * ((c.abs() * m + (1 << self.shift) / 3) >> self.shift)
        })
    }
}

fn chroma_levels(src: &Chroma8, pred: &Chroma8, q: Quant4, out: &mut [Block; 4]) -> ([i32; 4], u8) {
    let mut mask = 0;
    let dc = std::array::from_fn(|i| {
        let mut coeff = super::forward(std::array::from_fn(|j| {
            let (x, y) = (i % 2 * 4 + j % 4, i / 2 * 4 + j / 4);
            i32::from(src[y][x]) - i32::from(pred[y][x])
        }));
        let dc = std::mem::take(&mut coeff[0]);
        let values = q.quantize(coeff);
        if values != [0; 16] {
            out[i] = values;
            mask |= 1 << i;
        }
        dc
    });
    (dc, mask)
}

fn levels(src: &Luma16, pred: &Luma16, q: Quant4, out: &mut [Block; 16]) -> u16 {
    let mut mask = 0;
    for (i, dst) in out.iter_mut().enumerate() {
        let x = i / 4 % 2 * 8 + i % 2 * 4;
        let y = i / 8 * 8 + i / 2 % 2 * 4;
        let coeff = super::forward(std::array::from_fn(|j| {
            let (a, b) = (y + j / 4, x + j % 4);
            i32::from(src[a][b]) - i32::from(pred[a][b])
        }));
        let values = q.quantize(coeff);
        if values != [0; 16] {
            *dst = values;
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
                assert_eq!(
                    levels(a, b, q, &mut x),
                    DspFns::detect().inter_levels(a, b, q, &mut y)
                );
                assert_eq!(x, y);
            }
        }
    }
}

impl DspFns {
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

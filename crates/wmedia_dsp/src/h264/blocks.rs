//! Prediction and residual kernels that write to a picture, as decoders need
//! them. AVX2 and NEON share the motion filters with the encoder.
use super::inverse8;

// Destination and source with their strides, the size and the phase.
type Predict = fn(&mut [u8], usize, &[u8], usize, [usize; 2], [u8; 2]);
// Then the weights, the offset and the shift.
type Combine = fn(&mut [u8], usize, &[u8], usize, [usize; 2], [i32; 2], i32, u32);

/// Block kernels for one instruction set.
///
/// Sizes and strides are checked by slicing. A slice that is too short for a
/// block panics, so callers have to provide complete windows.
pub struct BlockFns {
    luma: Predict,
    chroma: Predict,
    average: fn(&mut [u8], usize, &[u8], usize, [usize; 2]),
    scale: fn(&mut [u8], usize, [usize; 2], i32, i32, u32),
    combine: Combine,
    add_4x4: fn(&mut [u8], usize, &[i16; 16]),
    add_8x8: fn(&mut [u8], usize, &[i16; 64]),
    add_flat: fn(&mut [u8], usize, usize, i16),
}

// Rows and columns that the six-tap filter needs before and after a block.
const BEFORE: usize = 2;
const TAPS: usize = 5;

#[inline(always)]
fn six(v: [i32; 6]) -> i32 {
    v[0] + v[5] - 5 * (v[1] + v[4]) + 20 * (v[2] + v[3])
}

#[inline(always)]
fn clip(v: i16) -> u8 {
    v.clamp(0, 255) as u8
}

// Unrounded horizontal filter of one row that starts two samples early.
#[inline(always)]
fn row_filter<const W: usize>(row: &[u8]) -> [i16; W] {
    let row = &row[..W + TAPS];
    let mut out = [0; W];
    for i in 0..W {
        let s = |k: usize| i16::from(row[i + k]);
        out[i] = s(0) + s(5) - 5 * (s(1) + s(4)) + 20 * (s(2) + s(3));
    }
    out
}

#[inline(always)]
fn horizontal<const W: usize>(out: &mut [[u8; W]; 16], src: &[u8], stride: usize, h: usize) {
    for (y, out) in out.iter_mut().enumerate().take(h) {
        let row = row_filter::<W>(&src[y * stride..]);
        for i in 0..W {
            out[i] = clip((row[i] + 16) >> 5);
        }
    }
}

// `src` starts two rows above the block.
#[inline(always)]
fn vertical<const W: usize>(out: &mut [[u8; W]; 16], src: &[u8], stride: usize, h: usize) {
    for (y, out) in out.iter_mut().enumerate().take(h) {
        let rows: [&[u8]; 6] = std::array::from_fn(|k| &src[(y + k) * stride..][..W]);
        for i in 0..W {
            let s = |k: usize| i16::from(rows[k][i]);
            let v = s(0) + s(5) - 5 * (s(1) + s(4)) + 20 * (s(2) + s(3));
            out[i] = clip((v + 16) >> 5);
        }
    }
}

#[inline(always)]
fn centre<const W: usize>(out: &mut [[u8; W]; 16], src: &[u8], stride: usize, h: usize) {
    let mut rows = [[0i16; W]; 16 + TAPS];
    for (y, row) in rows.iter_mut().enumerate().take(h + TAPS) {
        *row = row_filter::<W>(&src[y * stride..]);
    }
    for (y, out) in out.iter_mut().enumerate().take(h) {
        let rows: &[[i16; W]; 6] = rows[y..].first_chunk().unwrap();
        for i in 0..W {
            let v = six([0, 1, 2, 3, 4, 5].map(|k| i32::from(rows[k][i])));
            out[i] = ((v + 512) >> 10).clamp(0, 255) as u8;
        }
    }
}

#[inline(always)]
fn whole<const W: usize>(out: &mut [[u8; W]; 16], src: &[u8], stride: usize, h: usize) {
    for (y, out) in out.iter_mut().enumerate().take(h) {
        out.copy_from_slice(&src[y * stride..][..W]);
    }
}

#[inline(always)]
fn luma_width<const W: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    h: usize,
    [dx, dy]: [u8; 2],
) {
    let h = h.min(16);
    let origin = BEFORE * stride + BEFORE;
    let mut a = [[0; W]; 16];
    // Samples to average with, for the quarter positions.
    let mut b = [[0; W]; 16];
    let (right, below) = (usize::from(dx == 3), usize::from(dy == 3));
    match (dx, dy) {
        (0, 0) => whole(&mut a, &src[origin..], stride, h),
        (_, 0) => horizontal(&mut a, &src[BEFORE * stride..], stride, h),
        (0, _) => vertical(&mut a, &src[BEFORE..], stride, h),
        (2, _) | (_, 2) => centre(&mut a, src, stride, h),
        _ => horizontal(&mut a, &src[(BEFORE + below) * stride..], stride, h),
    }
    let mixed = match (dx, dy) {
        (0 | 2, 0 | 2) => false,
        (_, 0) => {
            whole(&mut b, &src[origin + right..], stride, h);
            true
        }
        (0, _) => {
            whole(&mut b, &src[origin + below * stride..], stride, h);
            true
        }
        (2, _) => {
            horizontal(&mut b, &src[(BEFORE + below) * stride..], stride, h);
            true
        }
        _ => {
            vertical(&mut b, &src[BEFORE + right..], stride, h);
            true
        }
    };
    for (y, (a, b)) in a.iter_mut().zip(&b).enumerate().take(h) {
        if mixed {
            for i in 0..W {
                a[i] = ((u16::from(a[i]) + u16::from(b[i]) + 1) >> 1) as u8;
            }
        }
        dst[y * dst_stride..][..W].copy_from_slice(a);
    }
}

#[inline(always)]
fn luma(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    phase: [u8; 2],
) {
    match w {
        16 => luma_width::<16>(dst, dst_stride, src, stride, h, phase),
        8 => luma_width::<8>(dst, dst_stride, src, stride, h, phase),
        _ => luma_width::<4>(dst, dst_stride, src, stride, h, phase),
    }
}

#[inline(always)]
fn chroma_width<const W: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    h: usize,
    [dx, dy]: [u8; 2],
) {
    let (x, y) = (u16::from(dx & 7), u16::from(dy & 7));
    let [a, b, c, d] = [(8 - x) * (8 - y), x * (8 - y), (8 - x) * y, x * y];
    for row in 0..h {
        let top = &src[row * stride..][..W + 1];
        let bottom = &src[(row + 1) * stride..][..W + 1];
        let out = &mut dst[row * dst_stride..][..W];
        for i in 0..W {
            let v = a * u16::from(top[i])
                + b * u16::from(top[i + 1])
                + c * u16::from(bottom[i])
                + d * u16::from(bottom[i + 1]);
            out[i] = ((v + 32) >> 6) as u8;
        }
    }
}

#[inline(always)]
fn chroma(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    phase: [u8; 2],
) {
    match w {
        8 => chroma_width::<8>(dst, dst_stride, src, stride, h, phase),
        4 => chroma_width::<4>(dst, dst_stride, src, stride, h, phase),
        _ => chroma_width::<2>(dst, dst_stride, src, stride, h, phase),
    }
}

// Apply `f` to all rows of a block with its width known to the compiler.
macro_rules! by_width {
    ($w:expr, $f:ident($($arg:expr),*)) => {
        match $w {
            16 => $f::<16>($($arg),*),
            8 => $f::<8>($($arg),*),
            4 => $f::<4>($($arg),*),
            _ => $f::<2>($($arg),*),
        }
    };
}

#[inline(always)]
fn average_width<const W: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    h: usize,
) {
    for y in 0..h {
        let src = &src[y * stride..][..W];
        let dst = &mut dst[y * dst_stride..][..W];
        for i in 0..W {
            dst[i] = ((u16::from(dst[i]) + u16::from(src[i]) + 1) >> 1) as u8;
        }
    }
}

#[inline(always)]
fn average(dst: &mut [u8], dst_stride: usize, src: &[u8], stride: usize, [w, h]: [usize; 2]) {
    by_width!(w, average_width(dst, dst_stride, src, stride, h));
}

#[inline(always)]
fn scale_width<const W: usize>(
    dst: &mut [u8],
    stride: usize,
    h: usize,
    weight: i32,
    offset: i32,
    shift: u32,
) {
    let round = (1 << shift) >> 1;
    for y in 0..h {
        for v in &mut dst[y * stride..][..W] {
            let scaled = (i32::from(*v) * weight + round) >> shift;
            *v = (scaled + offset).clamp(0, 255) as u8;
        }
    }
}

#[inline(always)]
fn scale(dst: &mut [u8], stride: usize, [w, h]: [usize; 2], weight: i32, offset: i32, shift: u32) {
    let shift = shift & 15;
    by_width!(w, scale_width(dst, stride, h, weight, offset, shift));
}

// Implicit weights add to 64. Interpolate the difference in signed
// 16-bit lanes: even 255 * 128 + 32 fits. Round only after multiplying.
#[inline(always)]
fn implicit_width<const W: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    h: usize,
    weight: i16,
) {
    for y in 0..h {
        let src = &src[y * stride..][..W];
        let dst = &mut dst[y * dst_stride..][..W];
        for i in 0..W {
            let a = i16::from(dst[i]);
            let diff = i16::from(src[i]) - a;
            dst[i] = clip(a + ((diff * weight + 32) >> 6));
        }
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn combine_width<const W: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    h: usize,
    weights: [i32; 2],
    offset: i32,
    shift: u32,
) {
    let round = (1 << shift) >> 1;
    for y in 0..h {
        let src = &src[y * stride..][..W];
        let dst = &mut dst[y * dst_stride..][..W];
        for i in 0..W {
            let sum = i32::from(dst[i]) * weights[0] + i32::from(src[i]) * weights[1];
            dst[i] = (((sum + round) >> shift) + offset).clamp(0, 255) as u8;
        }
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn combine(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    weights: [i32; 2],
    offset: i32,
    shift: u32,
) {
    let shift = shift & 15;
    let [a, b] = weights;
    if shift == 6 && offset == 0 && (-64..=128).contains(&b) && a == 64 - b {
        by_width!(w, implicit_width(dst, dst_stride, src, stride, h, b as i16));
        return;
    }
    by_width!(
        w,
        combine_width(dst, dst_stride, src, stride, h, weights, offset, shift)
    );
}

// Columns of `v` hold independent transforms. Damaged streams can overflow,
// valid ones cannot.
#[inline(always)]
fn butterfly_4(v: [[i16; 4]; 4]) -> [[i16; 4]; 4] {
    let mut out = [[0; 4]; 4];
    for i in 0..4 {
        let [a, b, c, d] = [v[0][i], v[1][i], v[2][i], v[3][i]];
        let (s, t) = (a.wrapping_add(c), a.wrapping_sub(c));
        let (u, w) = ((b >> 1).wrapping_sub(d), b.wrapping_add(d >> 1));
        out[0][i] = s.wrapping_add(w);
        out[1][i] = t.wrapping_add(u);
        out[2][i] = t.wrapping_sub(u);
        out[3][i] = s.wrapping_sub(w);
    }
    out
}

#[inline(always)]
fn transposed<const N: usize>(v: [[i16; N]; N]) -> [[i16; N]; N] {
    let mut out = [[0; N]; N];
    for y in 0..N {
        for x in 0..N {
            out[x][y] = v[y][x];
        }
    }
    out
}

#[inline(always)]
fn add<const N: usize>(dst: &mut [u8], stride: usize, residual: &[[i16; N]; N]) {
    for (y, residual) in residual.iter().enumerate() {
        let row = &mut dst[y * stride..][..N];
        for i in 0..N {
            let r = residual[i].wrapping_add(32) >> 6;
            row[i] = clip(i16::from(row[i]).wrapping_add(r));
        }
    }
}

#[inline(always)]
fn add_4x4(dst: &mut [u8], stride: usize, block: &[i16; 16]) {
    let rows = std::array::from_fn(|y| std::array::from_fn(|x| block[4 * y + x]));
    // The standard starts with the rows.
    let rows = transposed(butterfly_4(transposed(rows)));
    add(dst, stride, &butterfly_4(rows));
}

#[inline(always)]
fn add_8x8(dst: &mut [u8], stride: usize, block: &[i16; 64]) {
    let out = inverse8(block.map(i32::from));
    let rows: [[i16; 8]; 8] =
        std::array::from_fn(|y| std::array::from_fn(|x| out[8 * y + x] as i16));
    add(dst, stride, &rows);
}

#[inline(always)]
fn flat_width<const W: usize>(dst: &mut [u8], stride: usize, dc: i16) {
    let r = dc.wrapping_add(32) >> 6;
    for y in 0..W {
        for v in &mut dst[y * stride..][..W] {
            *v = clip(i16::from(*v).wrapping_add(r));
        }
    }
}

#[inline(always)]
fn add_flat(dst: &mut [u8], stride: usize, size: usize, dc: i16) {
    if size == 8 {
        flat_width::<8>(dst, stride, dc);
    } else {
        flat_width::<4>(dst, stride, dc);
    }
}

static SCALAR: BlockFns = BlockFns {
    luma,
    chroma,
    average,
    scale,
    combine,
    add_4x4,
    add_8x8,
    add_flat,
};

#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
))]
#[allow(unsafe_code)]
mod simd {
    #[cfg(target_arch = "x86_64")]
    use super::super::motion::avx2::{predict_chroma, predict_luma};
    #[cfg(target_arch = "aarch64")]
    use super::super::motion::neon::{predict_chroma, predict_luma};
    use super::BlockFns;

    fn luma(
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        [w, h]: [usize; 2],
        phase: [u8; 2],
    ) {
        // SAFETY: detect checks the instruction set before returning this table.
        unsafe {
            match w {
                16 => predict_luma::<16>(dst, dst_stride, src, stride, h, phase),
                8 => predict_luma::<8>(dst, dst_stride, src, stride, h, phase),
                _ => predict_luma::<4>(dst, dst_stride, src, stride, h, phase),
            }
        }
    }

    fn chroma(
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        [w, h]: [usize; 2],
        phase: [u8; 2],
    ) {
        let phase = phase.map(|v| v & 7);
        // SAFETY: as for luma.
        unsafe {
            match w {
                8 => predict_chroma::<8>(dst, dst_stride, src, stride, h, phase),
                4 => predict_chroma::<4>(dst, dst_stride, src, stride, h, phase),
                _ => predict_chroma::<2>(dst, dst_stride, src, stride, h, phase),
            }
        }
    }

    // The same functions, compiled with the detected instruction set.
    macro_rules! compile {
        ($($name:ident($($arg:ident: $kind:ty),*);)*) => {
            mod kernels {
                $(
                    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2"))]
                    #[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
                    #[allow(clippy::too_many_arguments)]
                    pub fn $name($($arg: $kind),*) {
                        super::super::$name($($arg),*);
                    }
                )*
            }
            pub(super) static TABLE: BlockFns = BlockFns {
                luma,
                chroma,
                $(
                    // SAFETY: detect checks the instruction set before returning this table.
                    $name: |$($arg),*| unsafe { kernels::$name($($arg),*) },
                )*
            };
        };
    }

    compile! {
        average(dst: &mut [u8], a: usize, src: &[u8], b: usize, size: [usize; 2]);
        scale(dst: &mut [u8], a: usize, size: [usize; 2], w: i32, offset: i32, shift: u32);
        combine(
            dst: &mut [u8], a: usize, src: &[u8], b: usize,
            size: [usize; 2], w: [i32; 2], offset: i32, shift: u32
        );
        add_4x4(dst: &mut [u8], stride: usize, block: &[i16; 16]);
        add_8x8(dst: &mut [u8], stride: usize, block: &[i16; 64]);
        add_flat(dst: &mut [u8], stride: usize, size: usize, dc: i16);
    }
}

impl BlockFns {
    /// The portable build, for tests.
    pub fn scalar() -> &'static Self {
        &SCALAR
    }

    /// The fastest build that this CPU can run.
    pub fn detect() -> &'static Self {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") {
            return &simd::TABLE;
        }
        #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
        if std::arch::is_aarch64_feature_detected!("neon") {
            return &simd::TABLE;
        }
        &SCALAR
    }

    /// Predict a luma block 16, 8 or 4 samples wide and at most 16 high.
    /// `src` starts two rows above and two columns to the left of the block.
    /// It has three more rows below and always 21 columns. `phase` is in
    /// quarter samples.
    #[inline]
    pub fn luma(
        &self,
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
        phase: [u8; 2],
    ) {
        if size[1] != 0 {
            (self.luma)(dst, dst_stride, src, stride, size, phase);
        }
    }

    /// Predict a chroma block 8, 4 or 2 samples wide. `src` starts at the
    /// block and has one more row and column. `phase` is in eighth samples.
    #[inline]
    pub fn chroma(
        &self,
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
        phase: [u8; 2],
    ) {
        if size[1] != 0 {
            (self.chroma)(dst, dst_stride, src, stride, size, phase);
        }
    }

    /// Replace a block by its rounded average with `src`.
    #[inline]
    pub fn average(
        &self,
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
    ) {
        (self.average)(dst, dst_stride, src, stride, size);
    }

    /// Weighted prediction from one picture. `shift` is at most 15.
    #[inline]
    pub fn scale(
        &self,
        dst: &mut [u8],
        stride: usize,
        size: [usize; 2],
        weight: i32,
        offset: i32,
        shift: u32,
    ) {
        (self.scale)(dst, stride, size, weight, offset, shift);
    }

    /// Weighted sum of a block and `src`. `shift` is at most 15.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub fn combine(
        &self,
        dst: &mut [u8],
        dst_stride: usize,
        src: &[u8],
        stride: usize,
        size: [usize; 2],
        weights: [i32; 2],
        offset: i32,
        shift: u32,
    ) {
        (self.combine)(dst, dst_stride, src, stride, size, weights, offset, shift);
    }

    /// Add the inverse 4×4 transform of scaled coefficients in raster order.
    #[inline]
    pub fn add_4x4(&self, dst: &mut [u8], stride: usize, block: &[i16; 16]) {
        (self.add_4x4)(dst, stride, block);
    }

    /// Add the inverse 8×8 transform of scaled coefficients in raster order.
    #[inline]
    pub fn add_8x8(&self, dst: &mut [u8], stride: usize, block: &[i16; 64]) {
        (self.add_8x8)(dst, stride, block);
    }

    /// Add a transform with only its first coefficient. `size` is 4 or 8.
    #[inline]
    pub fn add_flat(&self, dst: &mut [u8], stride: usize, size: usize, dc: i16) {
        (self.add_flat)(dst, stride, size, dc);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{chroma_eighth, inverse, luma_qpel};
    use super::*;

    struct Random(u32);
    impl Random {
        fn byte(&mut self) -> u8 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 24) as u8
        }
        // Mostly extreme samples reach all clipping limits.
        fn samples(&mut self, n: usize) -> Vec<u8> {
            let mut sample = || match self.byte() {
                v @ 0..=99 => v,
                v => 255 * (v & 1),
            };
            (0..n).map(|_| sample()).collect()
        }
    }

    fn both() -> [&'static BlockFns; 2] {
        [BlockFns::scalar(), BlockFns::detect()]
    }

    #[test]
    fn luma_matches_the_definition_for_all_sizes_and_phases() {
        let mut random = Random(5);
        for size in [[16, 16], [16, 8], [8, 16], [8, 8], [8, 4], [4, 8], [4, 4]] {
            for phase in 0..16 {
                let (dx, dy) = (phase % 4, phase / 4);
                let src = random.samples(23 * 21);
                for fns in both() {
                    let mut dst = vec![7; 19 * 16];
                    fns.luma(&mut dst, 19, &src, 23, size, [dx, dy]);
                    for (i, &v) in dst.iter().enumerate() {
                        let (x, y) = (i % 19, i / 19);
                        let expected = if x < size[0] && y < size[1] {
                            luma_qpel(dx, dy, |a, b| {
                                src[(y as i32 + 2 + b) as usize * 23 + (x as i32 + 2 + a) as usize]
                            })
                        } else {
                            7
                        };
                        assert_eq!(i32::from(v), expected, "{size:?} {dx} {dy} {x} {y}");
                    }
                }
            }
        }
    }

    #[test]
    fn empty_prediction_does_not_read_any_taps() {
        for table in both() {
            table.luma(&mut [], 16, &[], 21, [16, 0], [0, 2]);
            table.chroma(&mut [], 8, &[], 9, [8, 0], [1, 1]);
        }
    }

    #[test]
    fn chroma_matches_the_definition() {
        let mut random = Random(6);
        for size in [[8, 8], [8, 4], [4, 8], [4, 4], [4, 2], [2, 4], [2, 2]] {
            for phase in 0..64 {
                let (dx, dy) = (phase % 8, phase / 8);
                let src = random.samples(11 * 9);
                for fns in both() {
                    let mut dst = vec![7; 9 * 8];
                    fns.chroma(&mut dst, 9, &src, 11, size, [dx, dy]);
                    for y in 0..size[1] {
                        for x in 0..size[0] {
                            let s = [0, 1, 11, 12].map(|i| src[11 * y + x + i]);
                            let expected = chroma_eighth(s, dx, dy);
                            assert_eq!(i32::from(dst[9 * y + x]), expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn implicit_weights_cover_the_signed_range() {
        let mut random = Random(170);
        for w in [2, 4, 8, 16] {
            for weight in -64..=128 {
                let mut first = random.samples(17 * 8);
                let mut second = random.samples(19 * 8);
                first[..2].copy_from_slice(&[0, 255]);
                second[..2].copy_from_slice(&[255, 0]);
                let mut expected = first.clone();
                for y in 0..8 {
                    for x in 0..w {
                        let a = i32::from(first[y * 17 + x]);
                        let b = i32::from(second[y * 19 + x]);
                        let v = ((64 - weight) * a + weight * b + 32) >> 6;
                        expected[y * 17 + x] = v.clamp(0, 255) as u8;
                    }
                }
                for table in both() {
                    let mut dst = first.clone();
                    table.combine(
                        &mut dst,
                        17,
                        &second,
                        19,
                        [w, 8],
                        [64 - weight, weight],
                        0,
                        6,
                    );
                    assert_eq!(dst, expected);
                }
            }
        }
    }

    #[test]
    fn weights_match_the_definition() {
        let mut random = Random(7);
        for round in 0..2000 {
            let size = [[16, 16], [8, 4], [4, 8], [2, 2]][round % 4];
            let (a, b) = (random.samples(256), random.samples(256));
            let mut weight = || i32::from(random.byte() as i8);
            let (weights, offset) = ([weight(), weight()], weight());
            let shift = round as u32 / 4 % 9;
            let round = (1 << shift) >> 1;
            for fns in both() {
                let [mut one, mut two, mut mean] = [a.clone(), a.clone(), a.clone()];
                fns.scale(&mut one, 16, size, weights[0], offset, shift);
                fns.combine(&mut two, 16, &b, 16, size, weights, offset, shift);
                fns.average(&mut mean, 16, &b, 16, size);
                for i in 0..256 {
                    if i % 16 >= size[0] || i / 16 >= size[1] {
                        assert_eq!([one[i], two[i], mean[i]], [a[i]; 3]);
                        continue;
                    }
                    let (p, q) = (i32::from(a[i]), i32::from(b[i]));
                    let weigh = |v: i32| (((v + round) >> shift) + offset).clamp(0, 255);
                    assert_eq!(i32::from(one[i]), weigh(p * weights[0]));
                    assert_eq!(i32::from(two[i]), weigh(p * weights[0] + q * weights[1]));
                    assert_eq!(i32::from(mean[i]), (p + q + 1) >> 1);
                }
            }
        }
    }

    #[test]
    fn residuals_match_the_transforms() {
        let mut random = Random(8);
        for round in 0..4000 {
            let range = [16, 200, 2000][round % 3];
            let mut value = || {
                let v = i32::from(random.byte() as i8) * range / 128;
                if v % 3 == 0 { v as i16 } else { 0 }
            };
            let four: [i16; 16] = std::array::from_fn(|_| value());
            let eight: [i16; 64] = std::array::from_fn(|_| value());
            let base = random.samples(100);
            let add = |residual: &[i32], n: usize| {
                let mut out = base.clone();
                for (i, r) in residual.iter().enumerate() {
                    let v = &mut out[i / n * 10 + i % n];
                    *v = (i32::from(*v) + r).clamp(0, 255) as u8;
                }
                out
            };
            for fns in both() {
                let [mut a, mut b, mut c] = [base.clone(), base.clone(), base.clone()];
                fns.add_4x4(&mut a, 10, &four);
                assert_eq!(a, add(&inverse(four.map(i32::from)), 4));
                fns.add_8x8(&mut b, 10, &eight);
                let expected = inverse8(eight.map(i32::from)).map(|v| (v + 32) >> 6);
                assert_eq!(b, add(&expected, 8));
                fns.add_flat(&mut c, 10, 4, four[0]);
                let r = (i32::from(four[0]) + 32) >> 6;
                assert_eq!(c, add(&[r; 16], 4));
            }
        }
    }
}

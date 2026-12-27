//! VP8 kernels that work directly on a picture. The results are those of
//! RFC 6386.
//!
//! Ported in part from libvpx 1.17.0: `vp8/common/filter.c`, `idctllm.c` and
//! `loopfilter_filters.c`. See `LICENSE-libvpx`.

// Destination and source with their strides, the size and the phase.
pub(crate) type Predict = fn(&mut [u8], usize, &[u8], usize, [usize; 2], [u8; 2]);

/// Rows and columns that a source window has before the block.
pub const BEFORE: usize = 2;
/// Rows and columns that a source window has more than the block.
pub const AROUND: usize = 5;

pub(crate) const SIX_TAP: [[i32; 6]; 8] = [
    [0, 0, 128, 0, 0, 0],
    [0, -6, 123, 12, -1, 0],
    [2, -11, 108, 36, -8, 1],
    [0, -9, 93, 50, -6, 0],
    [3, -16, 77, 77, -16, 3],
    [0, -6, 50, 93, -9, 0],
    [1, -8, 36, 108, -11, 2],
    [0, -1, 12, 123, -6, 0],
];

/// Thresholds of the loop filter.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Limits {
    /// For the step at the edge.
    pub edge: u8,
    /// For the steps between other neighbors.
    pub interior: u8,
    /// Larger steps next to the edge count as detail.
    pub variance: u8,
}

/// The direction of an edge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Edge {
    /// Between two columns.
    Vertical,
    /// Between two rows.
    Horizontal,
}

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

fn clip(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn six_tap(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    [x, y]: [u8; 2],
) {
    let filter = |phase: u8, sample: &dyn Fn(usize) -> i32| {
        let taps = SIX_TAP[usize::from(phase & 7)];
        let sum: i32 = (0..6).map(|k| taps[k] * sample(k)).sum();
        clip((sum + 64) >> 7)
    };
    let mut rows = [[0u8; 16]; 16 + AROUND];
    for (row, line) in rows.iter_mut().zip(src.chunks(stride)).take(h + AROUND) {
        for (i, v) in row[..w].iter_mut().enumerate() {
            *v = filter(x, &|k| line[i + k].into());
        }
    }
    for (j, line) in dst.chunks_mut(dst_stride).take(h).enumerate() {
        for (i, v) in line[..w].iter_mut().enumerate() {
            *v = filter(y, &|k| rows[j + k][i].into());
        }
    }
}

fn bilinear(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    [x, y]: [u8; 2],
) {
    let mix = |phase: u8, a: u8, b: u8| {
        let phase = u32::from(phase & 7) * 16;
        ((u32::from(a) * (128 - phase) + u32::from(b) * phase + 64) >> 7) as u8
    };
    let mut rows = [[0u8; 16]; 17];
    let lines = src.chunks(stride).skip(BEFORE);
    for (row, line) in rows.iter_mut().zip(lines).take(h + 1) {
        for (i, v) in row[..w].iter_mut().enumerate() {
            *v = mix(x, line[BEFORE + i], line[BEFORE + i + 1]);
        }
    }
    for (j, line) in dst.chunks_mut(dst_stride).take(h).enumerate() {
        for (i, v) in line[..w].iter_mut().enumerate() {
            *v = mix(y, rows[j][i], rows[j + 1][i]);
        }
    }
}

// Valid streams stay within 16 bits.
fn butterfly([a, b, c, d]: [i16; 4]) -> [i16; 4] {
    let sin = |v: i16| ((i32::from(v) * 35468) >> 16) as i16;
    let cos = |v: i16| v.wrapping_add(((i32::from(v) * 20091) >> 16) as i16);
    let (s, t) = (a.wrapping_add(c), a.wrapping_sub(c));
    let u = sin(b).wrapping_sub(cos(d));
    let v = cos(b).wrapping_add(sin(d));
    [
        s.wrapping_add(v),
        t.wrapping_add(u),
        t.wrapping_sub(u),
        s.wrapping_sub(v),
    ]
}

fn add(dst: &mut [u8], stride: usize, block: &[i16; 16]) {
    let columns = [0, 1, 2, 3].map(|x| butterfly([0, 4, 8, 12].map(|y| block[y + x])));
    for (y, line) in dst.chunks_mut(stride).take(4).enumerate() {
        let residual = butterfly([0, 1, 2, 3].map(|x| columns[x][y]));
        for (v, r) in line[..4].iter_mut().zip(residual) {
            *v = clip(i32::from(*v) + i32::from(r.wrapping_add(4) >> 3));
        }
    }
}

fn add_pair(dst: &mut [u8], stride: usize, blocks: &[i16; 32]) {
    let (blocks, _) = blocks.as_chunks();
    add(dst, stride, &blocks[0]);
    add(&mut dst[4..], stride, &blocks[1]);
}

pub(crate) fn walsh(block: &[i16; 16]) -> [i16; 16] {
    let pass = |[a, b, c, d]: [i16; 4]| {
        let (s, t) = (a.wrapping_add(d), b.wrapping_add(c));
        let (u, v) = (b.wrapping_sub(c), a.wrapping_sub(d));
        [
            s.wrapping_add(t),
            u.wrapping_add(v),
            s.wrapping_sub(t),
            v.wrapping_sub(u),
        ]
    };
    let columns = [0, 1, 2, 3].map(|x| pass([0, 4, 8, 12].map(|y| block[y + x])));
    let rows = [0, 1, 2, 3].map(|y| pass([0, 1, 2, 3].map(|x| columns[x][y])));
    std::array::from_fn(|i| rows[i / 4][i % 4].wrapping_add(3) >> 3)
}

// Signed samples around an edge.
fn signed(v: u8) -> i32 {
    i32::from(v) - 128
}

fn unsigned(v: i32) -> u8 {
    (v.clamp(-128, 127) + 128) as u8
}

fn small(v: i32) -> i32 {
    v.clamp(-128, 127)
}

fn step(limits: Limits, p1: u8, p0: u8, q0: u8, q1: u8) -> bool {
    let step = u32::from(p0.abs_diff(q0)) * 2 + u32::from(p1.abs_diff(q1)) / 2;
    step <= limits.edge.into()
}

// Change the samples across an edge at `at`, with `d` from one to the next.
fn edge_line<const WIDE: bool>(s: &mut [u8], at: usize, d: usize, limits: Limits) {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = std::array::from_fn(|i| s[at + i * d - 4 * d]);
    let flat = |a: u8, b: u8| a.abs_diff(b) <= limits.interior;
    if !(step(limits, p1, p0, q0, q1)
        && flat(p3, p2)
        && flat(p2, p1)
        && flat(p1, p0)
        && flat(q1, q0)
        && flat(q2, q1)
        && flat(q3, q2))
    {
        return;
    }
    let detail = p1.abs_diff(p0) > limits.variance || q1.abs_diff(q0) > limits.variance;
    let [p2, p1, p0, q0, q1, q2] = [p2, p1, p0, q0, q1, q2].map(signed);
    let outer = if detail || WIDE { small(p1 - q1) } else { 0 };
    let filter = small(outer + 3 * (q0 - p0));
    let (a, b) = (small(filter + 4) >> 3, small(filter + 3) >> 3);
    if detail || !WIDE {
        s[at] = unsigned(q0 - a);
        s[at - d] = unsigned(p0 + b);
        if !detail {
            let outer = (a + 1) >> 1;
            s[at + d] = unsigned(q1 - outer);
            s[at - 2 * d] = unsigned(p1 + outer);
        }
        return;
    }
    for (i, (p, q)) in [(p0, q0), (p1, q1), (p2, q2)].into_iter().enumerate() {
        let v = small((filter * [27, 18, 9][i] + 63) >> 7);
        s[at + i * d] = unsigned(q - v);
        s[at - (i + 1) * d] = unsigned(p + v);
    }
}

// The slice begins four samples before the edge.
fn edge<const COLUMNS: bool, const WIDE: bool, const N: usize>(
    s: &mut [u8],
    stride: usize,
    limits: Limits,
) {
    for i in 0..N {
        match COLUMNS {
            true => edge_line::<WIDE>(s, i * stride + 4, 1, limits),
            false => edge_line::<WIDE>(s, 4 * stride + i, stride, limits),
        }
    }
}

fn edge_pair<const COLUMNS: bool, const WIDE: bool>(
    cb: &mut [u8],
    cr: &mut [u8],
    stride: usize,
    limits: Limits,
) {
    edge::<COLUMNS, WIDE, 8>(cb, stride, limits);
    edge::<COLUMNS, WIDE, 8>(cr, stride, limits);
}

// The slice begins two samples before the edge.
fn simple<const COLUMNS: bool>(s: &mut [u8], stride: usize, limits: Limits) {
    for i in 0..16 {
        let (at, d) = match COLUMNS {
            true => (i * stride + 2, 1),
            false => (2 * stride + i, stride),
        };
        let [p1, p0, q0, q1] = std::array::from_fn(|i| s[at + i * d - 2 * d]);
        if !step(limits, p1, p0, q0, q1) {
            continue;
        }
        let [p1, p0, q0, q1] = [p1, p0, q0, q1].map(signed);
        let filter = small(small(p1 - q1) + 3 * (q0 - p0));
        s[at] = unsigned(q0 - (small(filter + 4) >> 3));
        s[at - d] = unsigned(p0 + (small(filter + 3) >> 3));
    }
}

static SCALAR: Vp8Fns = Vp8Fns {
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
    pub fn scalar() -> &'static Self {
        &SCALAR
    }

    /// The fastest kernels for this processor.
    pub fn detect() -> &'static Self {
        crate::simd::vp8().unwrap_or(&SCALAR)
    }

    /// Predict a block up to 16×16 with the six-tap filter, or copy it. The
    /// phase is in eighths. The source is larger than the block by [AROUND]
    /// and begins [BEFORE] rows above it and columns to the left.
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

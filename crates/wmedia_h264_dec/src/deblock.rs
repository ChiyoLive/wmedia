//! Deblocking filter (clause 8.7) for whole rows of macroblocks.
use crate::{
    macroblock::{Kind, Mb, Split, Vector},
    picture::MotionRows,
    reconstruct::Target,
    slice::{NO_SLOT, Slice},
};
use wmedia_dsp::h264::DspFns;
use wmedia_h264::FilteredEdges;

struct Side<'a> {
    mb: &'a Mb,
    slots: &'a [[u8; 4]; 2],
    vectors: [&'a [Vector; 16]; 2],
}

impl<'a> Side<'a> {
    fn new(mbs: &'a [Mb], motion: &'a MotionRows<'_>, at: usize) -> Self {
        let mb = at;
        let at = at - motion.first;
        Self {
            mb: &mbs[mb],
            slots: &motion.slots[at],
            vectors: [&motion.vectors[0][at], &motion.vectors[1][at]],
        }
    }
}

fn far(a: Vector, b: Vector) -> bool {
    (0..2).any(|i| a[i].abs_diff(b[i]) >= 4)
}

// Whether two inter blocks are predicted differently.
#[inline]
fn differs(p: &Side<'_>, i: usize, q: &Side<'_>, j: usize) -> bool {
    let quarter = |at: usize| at % 4 / 2 + at / 8 * 2;
    let [a, b] = [0, 1].map(|list| p.slots[list][quarter(i)]);
    let [c, d] = [0, 1].map(|list| q.slots[list][quarter(j)]);
    // Vectors without a reference hold no value.
    let moved =
        |slot: u8, l: usize, k: usize| slot != NO_SLOT && far(p.vectors[l][i], q.vectors[k][j]);
    let straight = || moved(a, 0, 0) || moved(b, 1, 1);
    let crossed = || moved(a, 0, 1) || moved(b, 1, 0);
    match ((a, b) == (c, d), (a, b) == (d, c)) {
        (false, false) => true,
        (true, false) => straight(),
        (false, true) => crossed(),
        (true, true) => straight() && crossed(),
    }
}

// Whether all blocks of an inter macroblock move together.
fn uniform(side: &Side<'_>) -> bool {
    side.mb.split == Split::Whole
}

// Strengths at the border between two inter macroblocks.
#[inline]
fn border(p: &Side<'_>, q: &Side<'_>, vertical: bool) -> [u8; 4] {
    let blocks = |i: usize| {
        if vertical {
            (4 * i + 3, 4 * i)
        } else {
            (12 + i, i)
        }
    };
    let coded = |(i, j): (usize, usize)| (p.mb.coded >> i | q.mb.coded >> j) & 1 != 0;
    if uniform(p) && uniform(q) {
        let moved = u8::from(differs(p, 0, q, 0));
        return [0, 1, 2, 3].map(|i| if coded(blocks(i)) { 2 } else { moved });
    }
    [0, 1, 2, 3].map(|i| {
        let (i, j) = blocks(i);
        if coded((i, j)) {
            2
        } else {
            u8::from(differs(p, i, q, j))
        }
    })
}

// Strengths of the inner edges of an inter macroblock, by edge.
#[inline]
fn inner(mb: &Side<'_>, vertical: bool) -> [[u8; 4]; 4] {
    // A bit for each block that has an edge before it: whether one side has
    // coefficients, and whether both sides move differently.
    let coded = mb.mb.coded & 0xffff;
    let step = if vertical { 1 } else { 4 };
    let mut mask = if vertical { 0xeeee } else { 0xfff0 };
    if mb.mb.transform_8x8 {
        mask &= if vertical { 0x4444 } else { 0x0f00 };
    }
    let coded = (coded | coded << step) & mask;
    let mut moved = 0u32;
    let mut compare = |block: usize| {
        moved |= u32::from(differs(mb, block - step, mb, block)) << block;
    };
    match (mb.mb.split, vertical) {
        (Split::Whole, _) | (Split::Rows, true) | (Split::Columns, false) => {}
        (Split::Columns, true) => {
            compare(2);
            moved |= moved << 4 | moved << 8 | moved << 12;
        }
        (Split::Rows, false) => {
            compare(8);
            moved |= moved << 1 | moved << 2 | moved << 3;
        }
        (Split::Quarters, _) => {
            let mut middle = if vertical { 0x4444 } else { 0x0f00 };
            for (i, split) in mb.mb.quarters.iter().enumerate() {
                if *split != Split::Whole {
                    let inside = if vertical { 0x22 } else { 0x30 };
                    middle |= inside << (i % 2 * 2 + i / 2 * 8);
                }
            }
            let mut left = middle & mask & !coded;
            while left != 0 {
                compare(left.trailing_zeros() as usize);
                left &= left - 1;
            }
        }
    }
    let mut strengths = [[0; 4]; 4];
    let moved = moved & mask;
    if (coded | moved) == 0 {
        return strengths;
    }
    for (edge, strengths) in strengths.iter_mut().enumerate().skip(1) {
        for (i, strength) in strengths.iter_mut().enumerate() {
            let block = if vertical { 4 * i + edge } else { 4 * edge + i };
            *strength = match (coded >> block & 1, moved >> block & 1) {
                (1, _) => 2,
                (_, moved) => moved as u8,
            };
        }
    }
    strengths
}

/// Filter one row. The row above must be filtered and the one below
/// reconstructed, because its intra prediction needs the original samples.
pub(crate) fn deblock_row(
    kernels: &DspFns,
    target: &mut Target<'_>,
    motion: &MotionRows<'_>,
    mbs: &[Mb],
    slices: &[Slice],
    row: usize,
) {
    let layout = target.layout;
    for x in 0..layout.width {
        let at = row * layout.width + x;
        let q = Side::new(mbs, motion, at);
        let Some(slice) = usize::from(q.mb.slice)
            .checked_sub(1)
            .and_then(|i| slices.get(i))
        else {
            continue;
        };
        if q.mb.kind == Kind::Lost || slice.edges == FilteredEdges::None {
            continue;
        }
        let intra = q.mb.kind.intra();
        for vertical in [true, false] {
            let (inside, back) = if vertical {
                (x > 0, 1)
            } else {
                (row > 0, layout.width)
            };
            let mut strengths = match (intra, q.mb.transform_8x8) {
                (false, _) => inner(&q, vertical),
                (true, false) => [[3; 4]; 4],
                (true, true) => [[0; 4], [0; 4], [3; 4], [0; 4]],
            };
            strengths[0] = [0; 4];
            let mut outer = q.mb.qp;
            if inside {
                let p = Side::new(mbs, motion, at - back);
                let skipped = p.mb.kind == Kind::Lost
                    || (slice.edges == FilteredEdges::WithinSlice && p.mb.slice != q.mb.slice);
                if !skipped {
                    strengths[0] = if intra || p.mb.kind.intra() {
                        [4; 4]
                    } else {
                        border(&p, &q, vertical)
                    };
                    outer = std::array::from_fn(|i| (p.mb.qp[i] + q.mb.qp[i] + 1) >> 1);
                }
            }
            for (edge, bs) in strengths.into_iter().enumerate() {
                let qps = if edge == 0 { outer } else { q.mb.qp };
                if bs == [0; 4] {
                    continue;
                }
                let indices = |qp: u8| {
                    slice
                        .filter_offsets
                        .map(|o| (qp as i8 + o).clamp(0, 51) as u8)
                };
                for (i, plane) in target.planes.iter_mut().enumerate() {
                    if i > 0 && edge % 2 == 1 {
                        continue;
                    }
                    let stride = layout.stride(i);
                    let across = if vertical { 1 } else { stride };
                    let indices = indices(qps[i]);
                    // Both kernels start before the edge, by the samples
                    // that they read. The slices end with the picture, so
                    // that the calls cannot fail.
                    if i == 0 {
                        let start = 16 * (row * stride + x) + 4 * edge * across - 4 * across;
                        let _ = kernels.luma_edge_offset(
                            &mut plane[start - target.first[i]..],
                            stride,
                            vertical,
                            indices,
                            bs,
                        );
                    } else {
                        let start = 8 * (row * stride + x) + 2 * edge * across - 2 * across;
                        let _ = kernels.chroma_edge_offset(
                            &mut plane[start - target.first[i]..],
                            stride,
                            vertical,
                            indices,
                            bs,
                        );
                    }
                }
            }
        }
    }
}

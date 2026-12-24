//! Deblocking filter (clause 8.7) for whole rows of macroblocks.
use crate::{
    macroblock::{Kind, Mb, Vector},
    picture::{Buffers, Layout, Motion},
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
    fn new(mbs: &'a [Mb], motion: &'a Motion, at: usize) -> Self {
        Self {
            mb: &mbs[at],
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

// Strengths of the four segments of one edge without intra macroblocks. `q`
// is the block behind the edge and `p` the one before it.
#[inline]
fn strengths(p: &Side<'_>, q: &Side<'_>, blocks: [(usize, usize); 4]) -> [u8; 4] {
    blocks.map(|(i, j)| {
        if (p.mb.coded >> i | q.mb.coded >> j) & 1 != 0 {
            2
        } else {
            u8::from(differs(p, i, q, j))
        }
    })
}

/// Filter one row. The row above must be filtered and the one below
/// reconstructed, because its intra prediction needs the original samples.
pub(crate) fn deblock_row(
    kernels: &DspFns,
    buffers: &mut Buffers,
    layout: Layout,
    mbs: &[Mb],
    slices: &[Slice],
    row: usize,
) {
    let Buffers { planes, motion } = buffers;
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
            for edge in 0..4 {
                // The place of block i along this edge, and the one before.
                let block = |i: usize| if vertical { 4 * i + edge } else { 4 * edge + i };
                let step = if vertical { 1 } else { 4 };
                let (bs, qps);
                if edge == 0 {
                    if !inside {
                        continue;
                    }
                    let p = Side::new(mbs, motion, at - back);
                    if p.mb.kind == Kind::Lost
                        || (slice.edges == FilteredEdges::WithinSlice && p.mb.slice != q.mb.slice)
                    {
                        continue;
                    }
                    bs = if intra || p.mb.kind.intra() {
                        [4; 4]
                    } else {
                        let pairs = [0, 1, 2, 3].map(|i| (block(i) + 3 * step, block(i)));
                        strengths(&p, &q, pairs)
                    };
                    qps = std::array::from_fn(|i| (p.mb.qp[i] + q.mb.qp[i] + 1) >> 1);
                } else {
                    if edge % 2 == 1 && q.mb.transform_8x8 {
                        continue;
                    }
                    bs = if intra {
                        [3; 4]
                    } else {
                        strengths(&q, &q, [0, 1, 2, 3].map(|i| (block(i) - step, block(i))))
                    };
                    qps = q.mb.qp;
                }
                if bs == [0; 4] {
                    continue;
                }
                let indices = |qp: u8| {
                    slice
                        .filter_offsets
                        .map(|o| (qp as i8 + o).clamp(0, 51) as u8)
                };
                for (i, plane) in planes.iter_mut().enumerate() {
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
                            &mut plane[start..],
                            stride,
                            vertical,
                            indices,
                            bs,
                        );
                    } else {
                        let start = 8 * (row * stride + x) + 2 * edge * across - 2 * across;
                        let _ = kernels.chroma_edge_offset(
                            &mut plane[start..],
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

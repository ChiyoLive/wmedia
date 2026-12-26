//! Deblocking filter (clause 8.7) for whole rows of macroblocks.
use crate::{
    macroblock::{Kind, Mb, Split, Syntax, Vector},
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
    fn new(mb: &'a Mb, motion: &'a MotionRows<'_>, at: usize) -> Self {
        let at = at - motion.first;
        Self {
            mb,
            slots: &motion.slots[at],
            vectors: [&motion.vectors[0][at], &motion.vectors[1][at]],
        }
    }
}

fn far(a: Vector, b: Vector) -> bool {
    // A difference of four quarter samples along either axis is enough.
    (a[0].abs_diff(b[0]) | a[1].abs_diff(b[1])) >= 4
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
    if (a, b) == (c, d) {
        straight() && (a != b || crossed())
    } else {
        (a, b) != (d, c) || crossed()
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
    // Align the last block column or row of p with the first of q.
    let (shift, mask) = if vertical { (3, 0x1111) } else { (12, 0x000f) };
    let residual = (p.mb.coded >> shift | q.mb.coded) & mask;
    if residual == mask {
        return [2; 4];
    }
    let coded = |i: usize| (residual >> i) & 1 != 0;
    if uniform(p) && uniform(q) {
        let moved = u8::from(differs(p, 0, q, 0));
        if residual == 0 {
            return [moved; 4];
        }
        return [0, 1, 2, 3].map(|i| if coded(blocks(i).1) { 2 } else { moved });
    }
    [0, 1, 2, 3].map(|i| {
        let (i, j) = blocks(i);
        if coded(j) {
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

/// Filter one reconstructed row after saving its last unfiltered
/// scanline for the next row's intra predictions.
pub(crate) fn deblock_row(
    kernels: &DspFns,
    target: &mut Target<'_>,
    motion: &MotionRows<'_>,
    syntax: &Syntax,
    slices: &[Slice],
    row: usize,
) {
    let layout = target.layout;
    let stride = layout.stride(0);
    let chroma = layout.stride(1);
    let [luma, cb, cr] = &mut target.planes;
    for x in 0..layout.width {
        let at = row * layout.width + x;
        let q = Side::new(&syntax.mbs[x], motion, at);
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
        // Whole inter blocks with no luma coefficients have no internal
        // boundaries to filter. Only the top and left borders remain.
        let only_border = !intra && uniform(&q) && q.mb.coded & 0xffff == 0;
        let y = 16 * (row * stride + x) - target.first[0];
        let uv = 8 * (row * chroma + x);
        let indices = |qp: u8| {
            slice
                .filter_offsets
                .map(|o| (qp as i8 + o).clamp(0, 51) as u8)
        };
        let inside_indices = q.mb.qp.map(indices);
        for vertical in [true, false] {
            let (inside, back) = if vertical {
                (x > 0, 1)
            } else {
                (row > 0, layout.width)
            };
            let mut strengths = match (intra, q.mb.transform_8x8) {
                _ if only_border => [[0; 4]; 4],
                (false, _) => inner(&q, vertical),
                (true, false) => [[3; 4]; 4],
                (true, true) => [[0; 4], [0; 4], [3; 4], [0; 4]],
            };
            strengths[0] = [0; 4];
            let mut outer = q.mb.qp;
            if inside {
                let other = if vertical {
                    &syntax.mbs[x - 1]
                } else {
                    &syntax.previous[x]
                };
                let p = Side::new(other, motion, at - back);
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
            let across = if vertical { 1 } else { stride };
            let chroma_across = if vertical { 1 } else { chroma };
            let count = if only_border { 1 } else { 4 };
            for (edge, bs) in strengths.into_iter().take(count).enumerate() {
                if bs == [0; 4] {
                    continue;
                }
                let [y_at, cb_at, cr_at] = if edge == 0 {
                    outer.map(indices)
                } else {
                    inside_indices
                };
                // Both kernels start at the first sample they read.
                let start = y + 4 * edge * across - 4 * across;
                let _ = kernels.luma_edge_offset(&mut luma[start..], stride, vertical, y_at, bs);
                if edge % 2 == 0 {
                    let start = uv + 2 * edge * chroma_across - 2 * chroma_across;
                    let _ = kernels.chroma_edge_offset(
                        &mut cb[start - target.first[1]..],
                        chroma,
                        vertical,
                        cb_at,
                        bs,
                    );
                    let _ = kernels.chroma_edge_offset(
                        &mut cr[start - target.first[2]..],
                        chroma,
                        vertical,
                        cr_at,
                        bs,
                    );
                }
            }
        }
    }
}

#[test]
fn border_strengths_follow_each_pair_of_luma_blocks() {
    let still = [[0, 0]; 16];
    let moving = [[3, -4]; 16];
    let close = [[-3, 3]; 16];
    let slots = [[0; 4], [NO_SLOT; 4]];
    for vertical in [false, true] {
        let pair = |i: usize| {
            if vertical {
                (4 * i + 3, 4 * i)
            } else {
                (12 + i, i)
            }
        };
        for bits in 0u32..256 {
            // Set all the chroma flags. They never affect luma strength.
            let mut a = Mb {
                kind: Kind::Inter,
                coded: 0xff0000,
                ..Mb::default()
            };
            let mut b = a;
            for i in 0..4 {
                let (left, right) = pair(i);
                a.coded |= ((bits >> i) & 1) << left;
                b.coded |= ((bits >> (i + 4)) & 1) << right;
            }
            for (v, base) in [(&still, 0), (&moving, 1), (&close, 0)] {
                let p = Side {
                    mb: &a,
                    slots: &slots,
                    vectors: [&still, &moving],
                };
                for split in [Split::Whole, Split::Quarters] {
                    b.split = split;
                    let q = Side {
                        mb: &b,
                        slots: &slots,
                        vectors: [v, &still],
                    };
                    let expected =
                        std::array::from_fn(|i| if bits & (0x11 << i) != 0 { 2 } else { base });
                    assert_eq!(border(&p, &q, vertical), expected);
                }
            }
        }
    }
    assert!(far([i16::MIN, 0], [i16::MAX, 0]));
}

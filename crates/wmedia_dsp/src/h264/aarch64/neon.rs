//! AArch64 motion kernels. Validate each load or the complete footprint,
//! including the last row without stride padding.
use super::{Block, Chroma8, DspFns, Plane8, Sampling, Window};
use std::arch::aarch64::*;

pub(super) static TABLE: DspFns = DspFns {
    gradient,
    quadrant_moments: super::quadrant_moments,
    forward_block: super::PORTABLE.forward_block,
    inverse8: super::PORTABLE.inverse8,
    cost_dc,
    intra_cost,
    weak_edge,
    quadrants: Some(quadrants),
    cross: Some(cross),
    luma: predict,
    luma8: Some(predict8),
    chroma,
    chroma_mb: Some(chroma_mb),
    chroma_levels: chroma_levels::<false>,
    chroma_candidates: chroma_levels::<true>,
    intra16_levels,
    predict_mb,
    cost_mb,
    spatial_cost: Some(spatial_cost),
    intra4_sad: Some(intra4::<false>),
    intra4_satd: Some(intra4::<true>),
    intra8_angles: Some(intra8_angles),
    sad_mb,
    rms_mb,
    satd8,
    intra8_satd,
    levels,
    candidates,
    forward8,
    inverse8_add,
    luma_edge,
    chroma_edge,
    weak_luma,
    integer16,
    fractional_sad: sad,
    variance: super::variance,
    gradients: gradient_products,
    quadrant_variance: super::quadrant_variance,
    luma8_variance: super::luma8_variance,
    block_error: None,
    luma_cross: Some(luma_cross),
    diamond_costs: Some(diamond_costs),
    horizontal_sads: Some(horizontal_sads),
    tile_search: Some(tile_search),
    sparse_search: Some(sparse_search),
    axial_costs: Some(axial_costs),
};

pub(super) static DOT: DspFns = DspFns {
    variance: dot_variance,
    quadrant_variance: dot_quadrant_variance,
    luma8_variance: dot_luma8_variance,
    block_error: Some(block_error),
    rms_mb: dot_rms,
    ..TABLE
};

fn gradient_products(src: &super::Luma16, pred: &super::Luma16, sparse: bool) -> [[i32; 5]; 4] {
    // SAFETY: TABLE requires NEON. Both inputs are complete 16×16 blocks.
    unsafe { gradient_rows(src, pred, sparse) }
}

#[target_feature(enable = "neon")]
unsafe fn gradient_rows(src: &super::Luma16, pred: &super::Luma16, sparse: bool) -> [[i32; 5]; 4] {
    let masks = if sparse {
        [[-1i16, 0, -1, 0, -1, 0, 0, 0], [0, -1, 0, -1, 0, -1, 0, 0]]
    } else {
        [[-1i16, -1, -1, -1, -1, -1, 0, 0]; 2]
    };
    // SAFETY: each mask holds eight signed lanes.
    let masks = masks.map(|p| unsafe { vld1q_s16(p.as_ptr()) });
    let zero = vdupq_n_s16(0);
    std::array::from_fn(|q| {
        let x = q % 2 * 8;
        let y = q / 2 * 8;
        let row = |j: usize| {
            // SAFETY: each 8×8 tile is entirely within the input
            // blocks. j ranges from 0 to 7 and x is either 0 or 8.
            let a = unsafe { vld1_u8(src[y + j][x..].as_ptr()) };
            let b = unsafe { vld1_u8(pred[y + j][x..].as_ptr()) };
            (
                vreinterpretq_s16_u16(vaddl_u8(a, b)),
                vreinterpretq_s16_u16(vsubl_u8(a, b)),
            )
        };
        let mut top = row(0).0;
        let mut mid = row(1);
        let mut sums = [vdupq_n_s32(0); 5];
        for j in 0..6 {
            let bot = row(j + 2);
            let half = |v| {
                // Truncate signed halves toward zero, as in the scalar path.
                let value = vshrq_n_s16::<1>(vsubq_s16(v, vshrq_n_s16::<15>(v)));
                vandq_s16(value, masks[j & 1])
            };
            let dx = half(vsubq_s16(vextq_s16::<2>(mid.0, zero), mid.0));
            let dy = half(vextq_s16::<1>(vsubq_s16(bot.0, top), zero));
            let dt = vextq_s16::<1>(mid.1, zero);
            for (sum, (a, b)) in
                sums.iter_mut()
                    .zip([(dx, dx), (dx, dy), (dy, dy), (dx, dt), (dy, dt)])
            {
                let low = vmlal_s16(*sum, vget_low_s16(a), vget_low_s16(b));
                *sum = vmlal_high_s16(low, a, b);
            }
            top = mid.0;
            mid = bot;
        }
        sums.map(|s| vaddvq_s32(s))
    })
}

fn dot_quadrant_variance(p: Plane8<'_>) -> [u32; 4] {
    if p.width != 16 || p.height != 16 {
        return super::quadrant_variance(p);
    }
    // SAFETY: DOT requires dot product support. Plane8 validates all
    // 16 bytes of each row, including the final unpadded row.
    unsafe { quadrant_variance_rows(p) }
}

#[target_feature(enable = "dotprod")]
unsafe fn quadrant_variance_rows(p: Plane8<'_>) -> [u32; 4] {
    let half = |start| {
        let mut sums = vdupq_n_u16(0);
        let mut squares = vdupq_n_u32(0);
        for y in start..start + 8 {
            // SAFETY: start is 0 or 8 and each row contains 16 bytes.
            let row = unsafe { vld1q_u8(p.data.as_ptr().add(y * p.stride)) };
            sums = vpadalq_u8(sums, row);
            squares = vdotq_u32(squares, row, row);
        }
        (vpaddlq_u16(sums), squares)
    };
    let (top, a) = half(0);
    let (bottom, b) = half(8);
    let sums = vpaddq_u32(top, bottom);
    let squares = vpaddq_u32(a, b);
    // Each lane is a complete quadrant. Both products fit in 28 bits.
    let result = vmlsq_u32(vshlq_n_u32::<6>(squares), sums, sums);
    let mut out = [0; 4];
    // SAFETY: a single vector exactly fills this array.
    unsafe { vst1q_u32(out.as_mut_ptr(), result) };
    out
}

fn dot_luma8_variance(src: &super::Luma16, q: usize) -> u32 {
    // SAFETY: DOT requires dot product support. The caller checks q.
    unsafe { luma8_rows(src, q) }
}

#[target_feature(enable = "dotprod")]
fn luma8_rows(src: &super::Luma16, q: usize) -> u32 {
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    let mut sums = vdupq_n_u16(0);
    let mut squares = vdupq_n_u32(0);
    for rows in src[y..y + 8].as_chunks::<2>().0 {
        let pair = vcombine_u8(load::<8>(&rows[0][x..]), load::<8>(&rows[1][x..]));
        sums = vpadalq_u8(sums, pair);
        squares = vdotq_u32(squares, pair, pair);
    }
    let sum = vaddlvq_u16(sums);
    64 * vaddvq_u32(squares) - sum * sum
}

fn dot_variance(p: Plane8<'_>) -> u32 {
    if p.width != 16 || p.height != 16 {
        return super::variance(p);
    }
    // SAFETY: the dot-product table is selected after feature detection,
    // and Plane8 covers all 16 rows including a possibly unpadded last row.
    unsafe { variance_rows(p) }
}

#[target_feature(enable = "dotprod")]
unsafe fn variance_rows(p: Plane8<'_>) -> u32 {
    let mut sums = vdupq_n_u16(0);
    let mut squares = vdupq_n_u32(0);
    let mut other = squares;
    // SAFETY: each row from 0 to 15 has 16 bytes. Each pairwise
    // sum lane accumulates at most 32 * 255.
    let read = |y: usize| unsafe { vld1q_u8(p.data.as_ptr().add(y * p.stride)) };
    for y in (0..16).step_by(2) {
        let a = read(y);
        let b = read(y + 1);
        sums = vpadalq_u8(vpadalq_u8(sums, a), b);
        squares = vdotq_u32(squares, a, a);
        other = vdotq_u32(other, b, b);
    }
    let sum = vaddlvq_u16(sums);
    let sq = vaddvq_u32(vaddq_u32(squares, other));
    (sq * 256 - sum * sum) >> 16
}

fn dot_rms(a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
    // SAFETY: selected only for a CPU with NEON and dot product support.
    unsafe { quadrant_dot(a, b) }
}

#[target_feature(enable = "dotprod")]
fn quadrant_dot(a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
    // Two lanes per 8x8 quadrant. Alternate accumulators to avoid a
    // dependency between consecutive rows.
    let half = |start: usize| {
        let mut even = vdupq_n_u32(0);
        let mut odd = even;
        let error = |y: usize| {
            // SAFETY: each row contains 16 bytes.
            unsafe { vabdq_u8(vld1q_u8(a[y].as_ptr()), vld1q_u8(b[y].as_ptr())) }
        };
        for j in (start..start + 8).step_by(2) {
            let p = error(j);
            let q = error(j + 1);
            even = vdotq_u32(even, p, p);
            odd = vdotq_u32(odd, q, q);
        }
        vaddq_u32(even, odd)
    };
    scaled_roots(vpaddq_u32(half(0), half(8)))
}

fn block_error(a: Plane8<'_>, b: Plane8<'_>, dst: Option<(&mut [u8], usize)>, limit: u32) -> u32 {
    let n = a.width;
    debug_assert_eq!([a.height, b.width, b.height], [n; 3]);
    debug_assert!(
        dst.as_ref()
            .is_none_or(|(data, pitch)| { *pitch >= n && data.len() >= (n - 1) * pitch + n })
    );
    // SAFETY: Only the dot-product dispatch table uses this kernel.
    // Both inputs and the optional output cover the same checked square.
    unsafe {
        match (a.width, dst) {
            (16, Some((pixels, stride))) => dot_rows::<16, true>(a, b, pixels, stride, limit),
            (8, Some((pixels, stride))) => dot_rows::<8, true>(a, b, pixels, stride, limit),
            (16, None) => dot_rows::<16, false>(a, b, &mut [], 0, limit),
            (8, None) => dot_rows::<8, false>(a, b, &mut [], 0, limit),
            _ => unreachable!(),
        }
    }
}

#[target_feature(enable = "dotprod")]
unsafe fn dot_rows<const N: usize, const COPY: bool>(
    a: Plane8<'_>,
    b: Plane8<'_>,
    dst: &mut [u8],
    stride: usize,
    limit: u32,
) -> u32 {
    // Even a full 16×16 block contributes at most 256 × 255².
    let mut acc = vdupq_n_u32(0);
    let mut other = acc;
    for y in (0..N).step_by(2) {
        // SAFETY: every access is one complete row of the verified square.
        // Chroma packs two independent rows without reading any padding.
        unsafe {
            if N == 16 {
                for j in y..y + 2 {
                    let src = vld1q_u8(a.data.as_ptr().add(j * a.stride));
                    let pred = vld1q_u8(b.data.as_ptr().add(j * b.stride));
                    let d = vabdq_u8(src, pred);
                    if j == y {
                        acc = vdotq_u32(acc, d, d);
                    } else {
                        other = vdotq_u32(other, d, d);
                    }
                    if COPY {
                        vst1q_u8(dst.as_mut_ptr().add(j * stride), pred);
                    }
                }
            } else {
                let load = |p: Plane8<'_>| {
                    vcombine_u8(
                        vld1_u8(p.data.as_ptr().add(y * p.stride)),
                        vld1_u8(p.data.as_ptr().add((y + 1) * p.stride)),
                    )
                };
                let pred = load(b);
                let d = vabdq_u8(load(a), pred);
                acc = vdotq_u32(acc, d, d);
                if COPY {
                    vst1_u8(dst.as_mut_ptr().add(y * stride), vget_low_u8(pred));
                    vst1_u8(dst.as_mut_ptr().add((y + 1) * stride), vget_high_u8(pred));
                }
            }
        }
        if COPY && y == 0 && vaddvq_u32(vaddq_u32(acc, other)) > limit {
            break;
        }
    }
    vaddvq_u32(vaddq_u32(acc, other))
}

fn luma_cross(r: Window<'_>, dst: &mut [super::Luma16; 5]) -> bool {
    // Axial half-pixels straddle a different set of six-tap windows.
    if matches!((r.dx, r.dy), (2, 0) | (0, 2)) || r.col < 3 || r.row < 3 || !r.interior(16, 16) {
        return false;
    }
    // SAFETY: selected for NEON and source includes taps from -3 to +18.
    unsafe {
        cross_rows(r, dst);
    }
    true
}

// SAFETY: r must allow a 22x22 read starting three pixels above and
// to the left of the integer location. The CPU must support NEON.
#[target_feature(enable = "neon")]
unsafe fn cross_rows(r: Window<'_>, dst: &mut [super::Luma16; 5]) {
    let stride = r.plane.stride;
    let ptr = r.plane.data.as_ptr();
    let load = |start: usize| {
        // SAFETY: all calls stay on the checked 22x22 footprint.
        unsafe { vld1q_u8(ptr.add(start)) }
    };
    let half = |start: usize, step: usize| half16(std::array::from_fn(|i| load(start + i * step)));
    let mut put = |y: usize, blocks: [uint8x16_t; 5]| {
        for (out, pred) in dst.iter_mut().zip(blocks) {
            // SAFETY: each output row has 16 bytes.
            unsafe {
                vst1q_u8(out[y].as_mut_ptr(), pred);
            }
        }
    };
    let sx = usize::from(r.dx == 3);
    let sy = usize::from(r.dy == 3);
    let avg = |a, b| vrhaddq_u8(a, b);
    if r.dy == 0 {
        let mut prev = half(r.offset(sx, 0) - 3 * stride, stride);
        for y in 0..16 {
            let p = r.offset(0, y);
            let h = half(p - 2, 1);
            let v = half(p + sx - 2 * stride, stride);
            let f = load(p + sx);
            let blocks = if r.dx == 0 {
                [
                    f,
                    avg(f, half(p - 3, 1)),
                    avg(f, h),
                    avg(f, prev),
                    avg(f, v),
                ]
            } else {
                let mut out = [avg(f, h), f, h, avg(prev, h), avg(v, h)];
                if sx != 0 {
                    out.swap(1, 2);
                }
                out
            };
            put(y, blocks);
            prev = v;
        }
    } else if r.dx == 0 {
        for y in 0..16 {
            let p = r.offset(0, y + sy);
            let v = half(r.offset(0, y) - 2 * stride, stride);
            let f = load(p);
            let mut out = [
                avg(f, v),
                avg(half(p - 3, 1), v),
                avg(half(p - 2, 1), v),
                f,
                v,
            ];
            if sy != 0 {
                out.swap(3, 4);
            }
            put(y, out);
        }
    } else {
        // A single horizontal pass supplies the unrounded taps for
        // the diagonal as well as either adjacent horizontal half.
        let mut lo = [vdupq_n_s16(0); 6];
        let mut hi = lo;
        for k in 0..21 {
            let start = (r.row + k - 2) * stride + r.col - 2;
            let taps: [uint8x16_t; 6] = std::array::from_fn(|i| load(start + i));
            lo[5] = six(taps.map(|x| vget_low_u8(x)));
            hi[5] = six(taps.map(|x| vget_high_u8(x)));
            if k >= 5 {
                let y = k - 5;
                let p = r.offset(0, y);
                let d = vcombine_u8(diagonal(lo), diagonal(hi));
                let horiz = |j: usize| {
                    vcombine_u8(
                        vqrshrun_n_s16::<5>(lo[j + 2]),
                        vqrshrun_n_s16::<5>(hi[j + 2]),
                    )
                };
                let vert = |i| half(p + i - 2 * stride, stride);
                let h = horiz(sy);
                let v = vert(sx);
                let mut out = match (r.dx == 2, r.dy == 2) {
                    (true, true) => [d, avg(v, d), avg(vert(1), d), avg(h, d), avg(horiz(1), d)],
                    (true, false) => [avg(h, d), avg(h, v), avg(h, vert(1)), h, d],
                    (false, true) => [avg(v, d), v, d, avg(v, h), avg(v, horiz(1))],
                    (false, false) => {
                        let f = load(p + sx + sy * stride);
                        [avg(h, v), avg(f, v), avg(h, d), avg(f, h), avg(v, d)]
                    }
                };
                if sx != 0 {
                    out.swap(1, 2);
                }
                if sy != 0 {
                    out.swap(3, 4);
                }
                put(y, out);
            }
            lo.copy_within(1.., 0);
            hi.copy_within(1.., 0);
        }
    }
}

fn sparse_search(samples: [[u8; 4]; 4], r: Window<'_>) -> [i32; 2] {
    assert!(r.plane.width - r.col >= 22 && r.plane.height - r.row >= 22);
    // SAFETY: NEON detected by dispatch and the full search fits.
    unsafe { sparse_rows(samples, r) }
}

#[target_feature(enable = "neon")]
unsafe fn sparse_rows(samples: [[u8; 4]; 4], r: Window<'_>) -> [i32; 2] {
    // SAFETY: the array contains 16 bytes.
    let target = unsafe { vld1q_u8(samples.as_flattened().as_ptr()) };
    let score = |x: usize, y: usize| {
        // SAFETY: x and y stay in 0..=14. The last load starts at
        // column 14 and row 20 of the verified 22×22 window.
        let row = |j| unsafe { vld1_u8(r.plane.data.as_ptr().add(r.offset(x, y + j))) };
        let pixels = vuzp1q_u8(vcombine_u8(row(0), row(2)), vcombine_u8(row(4), row(6)));
        vaddlvq_u8(vabdq_u8(target, pixels))
    };
    // The centre moves at most 4 + 2 + 1 pixels in either direction.
    let mut best = [7, 7];
    let mut cost = score(7, 7);
    for step in [4, 2, 1] {
        if cost == 0 {
            break;
        }
        let [x, y] = best;
        for [a, b] in [[x - step, y], [x + step, y], [x, y - step], [x, y + step]] {
            let candidate = score(a, b);
            if candidate < cost {
                cost = candidate;
                best = [a, b];
            }
        }
    }
    best.map(|v| v as i32 - 7)
}

fn diamond_costs(src: Plane8<'_>, r: Window<'_>, step: usize) -> [u16; 4] {
    assert!(src.width == 16 && src.height == 16);
    assert!(step <= r.col && step <= r.row);
    assert!(r.plane.width - r.col >= 16 + step && r.plane.height - r.row >= 16 + step);
    // SAFETY: NEON was checked during dispatch. Every 16×16 window
    // fits, including the bottom and right steps on an unpadded plane.
    unsafe { diamond_rows(src, r, step) }
}

#[target_feature(enable = "neon")]
unsafe fn diamond_rows(src: Plane8<'_>, r: Window<'_>, step: usize) -> [u16; 4] {
    let mut sums = [vdupq_n_u16(0); 4];
    let vertical = step * r.plane.stride;
    for y in 0..16 {
        let at = r.offset(0, y);
        let offsets = [at - step, at + step, at - vertical, at + vertical];
        // SAFETY: diamond_costs checked the source and four reference
        // footprints. y stays in 0..16 and vld1q_u8 accepts unaligned data.
        let row = unsafe { vld1q_u8(src.data.as_ptr().add(y * src.stride)) };
        for (sum, pos) in sums.iter_mut().zip(offsets) {
            // SAFETY: pos is the first byte of a validated 16-byte row.
            let other = unsafe { vld1q_u8(r.plane.data.as_ptr().add(pos)) };
            *sum = vpadalq_u8(*sum, vabdq_u8(row, other));
        }
    }
    // Even 256 maximal differences sum to only 65280.
    sums.map(|sum| vaddvq_u16(sum))
}

fn axial_costs(src: Plane8<'_>, r: Window<'_>) -> [u16; 13] {
    assert!(src.width == 16 && src.height == 16);
    assert!(r.col >= 3 && r.row >= 3);
    assert!(r.plane.width - r.col >= 19 && r.plane.height - r.row >= 19);
    // SAFETY: dispatch requires NEON and the checks above cover the
    // entire source and the reference with its three-pixel halo.
    unsafe { axial_rows(src, r) }
}

#[target_feature(enable = "neon")]
unsafe fn axial_rows(src: Plane8<'_>, r: Window<'_>) -> [u16; 13] {
    // Every second row contributes eight staggered samples. Each lane
    // accumulates at most 8*255, each final sum at most 64*255.
    let mut sums = [vdupq_n_u16(0); 13];
    for y in (0..16).step_by(2) {
        let pick = |v| {
            let (lo, hi) = (vget_low_u8(v), vget_high_u8(v));
            if y & 2 == 0 {
                vuzp1_u8(lo, hi)
            } else {
                vuzp2_u8(lo, hi)
            }
        };
        // SAFETY: the axial batch requires a 16×16 source and a three
        // pixel halo on every side of the reference. The sampled rows
        // are 0..=14 and every shifted 16-byte load stays in the halo.
        let target = pick(unsafe { vld1q_u8(src.data.as_ptr().add(y * src.stride)) });
        let pos = r.offset(0, y);
        let load = |offset| pick(unsafe { vld1q_u8(r.plane.data.as_ptr().add(offset)) });
        let centre = load(pos);
        sums[0] = vabal_u8(sums[0], target, centre);
        for (axis, step) in [1, r.plane.stride].into_iter().enumerate() {
            let a = load(pos - 3 * step);
            let b = load(pos - 2 * step);
            let c = load(pos - step);
            let d = load(pos + step);
            let e = load(pos + 2 * step);
            let f = load(pos + 3 * step);
            let before = vqrshrun_n_s16::<5>(six([a, b, c, centre, d, e]));
            let after = vqrshrun_n_s16::<5>(six([b, c, centre, d, e, f]));
            for (j, (half, side)) in [(before, c), (after, d)].into_iter().enumerate() {
                let i = 1 + axis * 6 + j * 3;
                sums[i] = vabal_u8(sums[i], target, vrhadd_u8(half, centre));
                sums[i + 1] = vabal_u8(sums[i + 1], target, half);
                sums[i + 2] = vabal_u8(sums[i + 2], target, vrhadd_u8(half, side));
            }
        }
    }
    sums.map(|v| vaddvq_u16(v))
}

fn chroma_mb(r: Window<'_>) -> Chroma8 {
    // SAFETY: only selected after NEON detection. The caller validated
    // the complete 9×9 footprint, including the last interpolation tap.
    unsafe { bilinear_mb(r) }
}

#[target_feature(enable = "neon")]
fn bilinear_mb(r: Window<'_>) -> Chroma8 {
    let mut result = [[0; 8]; 8];
    bilinear_rows::<8>(
        &r.plane.data[r.offset(0, 0)..],
        r.plane.stride,
        8,
        [r.dx, r.dy],
        |y, row| {
            result[y] = row;
        },
    );
    result
}

#[inline]
#[target_feature(enable = "neon")]
fn bilinear_rows<const W: usize>(
    src: &[u8],
    stride: usize,
    height: usize,
    [x, y]: [u8; 2],
    mut store: impl FnMut(usize, [u8; 8]),
) {
    let left = vdup_n_u8(8 - x);
    let right = vdup_n_u8(x);
    let horizontal = |j| {
        let line = &src[j * stride..][..W + 1];
        vmlal_u8(
            vmull_u8(load::<W>(line), left),
            load::<W>(&line[1..]),
            right,
        )
    };
    // Keep the unrounded horizontal result for the following row.
    // The largest vertical sum is 64 * 255, which fits in u16.
    let mut top = horizontal(0);
    for j in 0..height {
        let bottom = horizontal(j + 1);
        let sum = vmlaq_n_u16(vmulq_n_u16(top, u16::from(8 - y)), bottom, u16::from(y));
        top = bottom;
        let pixels = vrshrn_n_u16::<6>(sum);
        store(
            j,
            vget_lane_u64::<0>(vreinterpret_u64_u8(pixels)).to_le_bytes(),
        );
    }
}

#[target_feature(enable = "neon")]
pub(in crate::h264) fn predict_chroma<const W: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    height: usize,
    phase: [u8; 2],
) {
    if phase == [0, 0] {
        for y in 0..height {
            dst[y * dst_stride..][..W].copy_from_slice(&src[y * stride..][..W]);
        }
        return;
    }
    bilinear_rows::<W>(src, stride, height, phase, |y, row| {
        dst[y * dst_stride..][..W].copy_from_slice(&row[..W]);
    });
}

fn chroma(r: Window<'_>) -> Block {
    // A complete bilinear footprint is five by five. The last byte of the
    // last plane row can be the bottom-right tap.
    if r.col + 4 == r.plane.width
        || r.row + 4 == r.plane.height
        || !std::arch::is_aarch64_feature_detected!("neon")
    {
        return super::chroma_block(r);
    }
    // SAFETY: the feature check above permits NEON. All input loads use
    // checked slices and the integer footprint was validated by the caller.
    unsafe { bilinear(r) }
}

#[target_feature(enable = "neon")]
fn bilinear(r: Window<'_>) -> Block {
    let (x, y) = (r.dx, r.dy);
    // The four weights add to 64. Unrounded sums fit in unsigned 16 bits.
    let weights = [(8 - x) * (8 - y), x * (8 - y), (8 - x) * y, x * y].map(|w| vdup_n_u8(w));
    let line = |j| &r.plane.data[r.offset(0, j)..][..5];
    let pair = |a: &[u8], b: &[u8], i: usize| {
        let top = u32::from_le_bytes(*a[i..].first_chunk().unwrap());
        let bottom = u32::from_le_bytes(*b[i..].first_chunk().unwrap());
        vcreate_u8(u64::from(top) | (u64::from(bottom) << 32))
    };
    let rows = |a, b, c| {
        let s = vmull_u8(pair(a, b, 0), weights[0]);
        let s = vmlal_u8(s, pair(a, b, 1), weights[1]);
        let s = vmlal_u8(s, pair(b, c, 0), weights[2]);
        let s = vmlal_u8(s, pair(b, c, 1), weights[3]);
        let pixels = vrshrn_n_u16::<6>(s);
        vget_lane_u64::<0>(vreinterpret_u64_u8(pixels))
            .to_le_bytes()
            .map(i32::from)
    };
    let middle = line(2);
    let mut block = [0; 16];
    block[..8].copy_from_slice(&rows(line(0), line(1), middle));
    block[8..].copy_from_slice(&rows(middle, line(3), line(4)));
    block
}

fn predict(r: Window<'_>) -> Block {
    if !r.interior(4, 4) || !std::arch::is_aarch64_feature_detected!("neon") {
        return super::luma_block(r);
    }
    // SAFETY: the feature check above permits NEON even for builds without
    // baseline NEON. It folds to a constant on Apple Silicon.
    unsafe { block(r) }
}

// Replicate only on the slow path. A 16-wide candidate needs at most
// 21 samples per row. Fetch from the active row, never stride padding.
#[inline(never)]
fn with_border<T>(r: Window<'_>, height: usize, f: impl FnOnce(Window<'_>) -> T) -> T {
    let mut patch = [0; 21 * 21];
    let p = r.plane;
    let x = r.col.saturating_sub(2);
    let left = 2usize.saturating_sub(r.col);
    let end = left + (p.width - x).min(21 - left);
    for (i, row) in patch
        .as_chunks_mut::<21>()
        .0
        .iter_mut()
        .take(height + 5)
        .enumerate()
    {
        let y = (r.row + i).saturating_sub(2).min(p.height - 1);
        let start = y * p.stride + x;
        let data = &p.data[start..][..end - left];
        row[..left].fill(data[0]);
        row[left..end].copy_from_slice(data);
        row[end..].fill(data[data.len() - 1]);
    }
    f(Window {
        plane: Plane8 {
            data: &patch,
            stride: 21,
            width: 21,
            height: height + 5,
        },
        col: 2,
        row: 2,
        dx: r.dx,
        dy: r.dy,
    })
}

fn sad(src: Plane8<'_>, r: Window<'_>, sampling: Sampling, limit: u32) -> u32 {
    if src.width != 16 || !std::arch::is_aarch64_feature_detected!("neon") {
        return super::fractional_sad(src, r, sampling, limit);
    }
    // SAFETY: NEON is available. Axial filters need padding only along
    // their filter direction. Mixed phases use the complete footprint.
    let run = |w: Window<'_>| unsafe {
        match (w.dx, w.dy) {
            (0, 0) => axial::<false, false>(src, w, sampling, limit),
            (_, 0) => axial::<true, false>(src, w, sampling, limit),
            (0, _) => axial::<false, true>(src, w, sampling, limit),
            _ => score(src, w, sampling, limit),
        }
    };
    if (r.dx == 0 || (r.col >= 2 && r.plane.width - r.col >= 19))
        && (r.dy == 0 || (r.row >= 2 && r.plane.height - r.row >= src.height + 3))
    {
        run(r)
    } else {
        with_border(r, src.height, run)
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn load<const N: usize>(data: &[u8]) -> uint8x8_t {
    let bits = if N == 2 {
        u64::from(u16::from_le_bytes(*data.first_chunk().unwrap()))
    } else if N == 4 {
        u64::from(u32::from_le_bytes(*data.first_chunk().unwrap()))
    } else {
        u64::from_le_bytes(*data.first_chunk().unwrap())
    };
    vcreate_u8(bits)
}

// The unrounded first pass ranges from -2550 to 10710. Keep the signed
// values for the diagonal filter and only saturate the finished samples.
#[inline]
#[target_feature(enable = "neon")]
fn six(p: [uint8x8_t; 6]) -> int16x8_t {
    let pair = |a, b| vreinterpretq_s16_u16(vaddl_u8(a, b));
    let outer = pair(p[0], p[5]);
    let inner = vmlsq_n_s16(outer, pair(p[1], p[4]), 5);
    vmlaq_n_s16(inner, pair(p[2], p[3]), 20)
}

#[inline]
#[target_feature(enable = "neon")]
fn diagonal(p: [int16x8_t; 6]) -> uint8x8_t {
    // Each pair is in -5100..=21420.
    let a = vaddq_s16(p[0], p[5]);
    let b = vaddq_s16(p[1], p[4]);
    let c = vaddq_s16(p[2], p[3]);
    // Widen the weighted sum, so only the final shift rounds.
    let filter = |a, b, c| {
        let sum = vmlal_n_s16(vmlsl_n_s16(vmovl_s16(a), b, 5), c, 20);
        vqrshrun_n_s32::<10>(sum)
    };
    let lo = filter(vget_low_s16(a), vget_low_s16(b), vget_low_s16(c));
    let hi = filter(vget_high_s16(a), vget_high_s16(b), vget_high_s16(c));
    vqmovn_u16(vcombine_u16(lo, hi))
}

#[inline]
#[target_feature(enable = "neon")]
fn row<const N: usize>(r: Window<'_>, x: usize, y: usize) -> uint8x8_t {
    // Origin is the upper-left tap. The interior check reserves two pixels
    // before and three after each output span in both dimensions.
    let stride = r.plane.stride;
    let start = (r.row + y - 2) * stride + (r.col + x - 2);
    let line = |j: usize| &r.plane.data[start + j * stride..][..N + 5];
    let read = |i: usize, j| load::<N>(&line(j)[i..]);
    let horizontal = |j| {
        let data = line(j);
        six(std::array::from_fn(|i| load::<N>(&data[i..])))
    };
    let h = |j| vqrshrun_n_s16::<5>(horizontal(j));
    let v = |i| vqrshrun_n_s16::<5>(six(std::array::from_fn(|j| read(i, j))));
    let mid = || {
        diagonal([
            horizontal(0),
            horizontal(1),
            horizontal(2),
            horizontal(3),
            horizontal(4),
            horizontal(5),
        ])
    };
    let i = 2 + usize::from(r.dx == 3);
    let j = 2 + usize::from(r.dy == 3);
    match (r.dx, r.dy) {
        (0, 0) => read(2, 2),
        (2, 0) => h(2),
        (0, 2) => v(2),
        (2, 2) => mid(),
        (_, 0) => vrhadd_u8(h(2), read(i, 2)),
        (0, _) => vrhadd_u8(v(2), read(2, j)),
        (2, _) => vrhadd_u8(mid(), h(j)),
        (_, 2) => vrhadd_u8(mid(), v(i)),
        _ => vrhadd_u8(h(j), v(i)),
    }
}

#[target_feature(enable = "neon")]
fn block(r: Window<'_>) -> Block {
    let mut out = [0; 16];
    for (y, dst) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let pixels = row::<4>(r, 0, y);
        let bytes = vget_lane_u32::<0>(vreinterpret_u32_u8(pixels)).to_le_bytes();
        *dst = bytes.map(i32::from);
    }
    out
}

#[target_feature(enable = "neon")]
fn score(src: Plane8<'_>, r: Window<'_>, sampling: Sampling, limit: u32) -> u32 {
    let sparse = sampling == Sampling::Staggered;
    let mut sum = 0;
    mixed_rows(r, src.height, sparse, |y, pred| {
        let diff = vabdq_u8(read16(&src.data[y * src.stride..]), pred);
        sum += row_sad(diff, y, sparse);
        sum < limit
    });
    sum.min(limit)
}

// Process both eight-lane halves together. Keep horizontal intermediates
// unrounded until the vertical filter has used them. Even a staggered
// search needs every input row, but only every second output row.
#[inline]
#[target_feature(enable = "neon")]
fn mixed_rows(
    r: Window<'_>,
    height: usize,
    sparse: bool,
    mut visit: impl FnMut(usize, uint8x16_t) -> bool,
) {
    let stride = r.plane.stride;
    let column = usize::from(r.dx == 3);
    let line = usize::from(r.dy == 3);
    let taps = |start, step| taps16(&r.plane.data[start..], step);
    let vertical = |y| half16(taps(r.offset(column, y) - 2 * stride, stride));
    if r.dx != 2 && r.dy != 2 {
        // Odd/odd positions average two axial half samples.
        for y in (0..height).step_by(if sparse { 2 } else { 1 }) {
            let h = half16(taps(r.offset(0, y + line) - 2, 1));
            if !visit(y, vrhaddq_u8(h, vertical(y))) {
                break;
            }
        }
        return;
    }
    let mut left = [vdupq_n_s16(0); 6];
    let mut right = left;
    for i in 0..height + 5 {
        let row = taps((r.row - 2 + i) * stride + r.col - 2, 1);
        left[5] = six(row.map(|x| vget_low_u8(x)));
        right[5] = six(row.map(|x| vget_high_u8(x)));
        if i >= 5 && (!sparse || i % 2 == 1) {
            let y = i - 5;
            let d = vcombine_u8(diagonal(left), diagonal(right));
            let pred = if r.dy != 2 {
                let h = vcombine_u8(
                    vqrshrun_n_s16::<5>(left[2 + line]),
                    vqrshrun_n_s16::<5>(right[2 + line]),
                );
                vrhaddq_u8(d, h)
            } else if r.dx != 2 {
                vrhaddq_u8(d, vertical(y))
            } else {
                d
            };
            if !visit(y, pred) {
                break;
            }
        }
        left.copy_within(1.., 0);
        right.copy_within(1.., 0);
    }
}

fn predict8(r: Window<'_>) -> super::Pixels8 {
    // SAFETY: the table is selected after feature detection. The caller
    // has checked the 13×13 footprint, including the last filter tap.
    unsafe { rows8(r) }
}

#[target_feature(enable = "neon")]
fn rows8(r: Window<'_>) -> super::Pixels8 {
    std::array::from_fn(|y| {
        vget_lane_u64::<0>(vreinterpret_u64_u8(row::<8>(r, 0, y))).to_le_bytes()
    })
}

fn predict_mb(r: Window<'_>, dst: &mut super::Luma16) {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return super::predict_mb(r, dst);
    }
    // SAFETY: the runtime check enables NEON. The entire 21×21 footprint fits.
    if r.interior(16, 16) {
        unsafe { predict_rows(r, dst) }
    } else {
        with_border(r, 16, |w| unsafe { predict_rows(w, dst) })
    }
}

#[target_feature(enable = "neon")]
fn predict_rows(r: Window<'_>, dst: &mut super::Luma16) {
    let mut store = |y: usize, pixels| {
        let pair = vreinterpretq_u64_u8(pixels);
        dst[y][..8].copy_from_slice(&vgetq_lane_u64::<0>(pair).to_le_bytes());
        dst[y][8..].copy_from_slice(&vgetq_lane_u64::<1>(pair).to_le_bytes());
        true
    };
    luma_rows(r, 16, &mut store);
}

#[inline]
#[target_feature(enable = "neon")]
fn luma_rows(r: Window<'_>, height: usize, mut store: impl FnMut(usize, uint8x16_t) -> bool) {
    if r.dx != 0 && r.dy != 0 {
        mixed_rows(r, height, false, store);
    } else {
        let (phase, step) = if r.dx != 0 {
            (r.dx, 1)
        } else {
            (r.dy, r.plane.stride)
        };
        for y in 0..height {
            store(y, axial_row(r, y, phase, step));
        }
    }
}

// Even narrow luma partitions come with the full 21 columns of taps.
// Write only their own samples, including on the last row of the picture.
#[target_feature(enable = "neon")]
pub(in crate::h264) fn predict_luma<const W: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    height: usize,
    [dx, dy]: [u8; 2],
) {
    assert!(height <= 16);
    let plane = Plane8::new(wmedia_core::Plane { data: src, stride }, 21, height + 5).unwrap();
    let r = Window {
        plane,
        col: 2,
        row: 2,
        dx,
        dy,
    };
    luma_rows(r, height, |y, pixels| {
        let row = &mut dst[y * dst_stride..][..W];
        let bytes = vreinterpretq_u64_u8(pixels);
        let low = vgetq_lane_u64::<0>(bytes).to_le_bytes();
        if W == 16 {
            row[..8].copy_from_slice(&low);
            row[8..].copy_from_slice(&vgetq_lane_u64::<1>(bytes).to_le_bytes());
        } else {
            row.copy_from_slice(&low[..W]);
        }
        true
    });
}

fn rms_mb(a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
    // SAFETY: the table is selected only after NEON detection.
    unsafe { quadrant_rms(a, b) }
}

#[target_feature(enable = "neon")]
fn quadrant_rms(a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
    let half = |start: usize| {
        let mut left = vdupq_n_u32(0);
        let mut right = left;
        for y in start..start + 8 {
            // SAFETY: both arrays contain exactly 16 bytes per row.
            let diff = unsafe { vabdq_u8(vld1q_u8(a[y].as_ptr()), vld1q_u8(b[y].as_ptr())) };
            let lo = vget_low_u8(diff);
            left = vpadalq_u16(left, vmull_u8(lo, lo));
            right = vpadalq_u16(right, vmull_high_u8(diff, diff));
        }
        vpaddq_u32(left, right)
    };
    scaled_roots(vpaddq_u32(half(0), half(8)))
}

#[target_feature(enable = "neon")]
fn scaled_roots(sums: uint32x4_t) -> [u32; 4] {
    // Each sum is at most 64 * 255², exactly representable in f32
    // even after scaling by a power of two. The square root can round
    // up to the next integer. Subtract one on those lanes only.
    let scaled = vshlq_n_u32::<6>(sums);
    let root = vcvtq_u32_f32(vsqrtq_f32(vcvtq_f32_u32(scaled)));
    let over = vcgtq_u32(vmulq_u32(root, root), scaled);
    let mut output = [0; 4];
    // SAFETY: output holds four u32 lanes. A true mask adds −1 modulo 2³².
    unsafe { vst1q_u32(output.as_mut_ptr(), vaddq_u32(root, over)) };
    output
}

#[test]
fn every_quadrant_energy_matches_integer_sqrt() {
    if std::arch::is_aarch64_feature_detected!("neon") {
        for start in (0..=64 * 255 * 255).step_by(4) {
            let sums = [start, start + 1, start + 2, start + 3];
            // SAFETY: NEON was checked above and sums holds four lanes.
            let actual = unsafe { scaled_roots(vld1q_u32(sums.as_ptr())) };
            assert_eq!(actual, sums.map(|s| (s * 64u32).isqrt()));
        }
    }
}

fn cost_mb(a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return super::cost_mb(a, b);
    }
    // SAFETY: NEON checked here. All loads use checked array slices.
    unsafe { satd_mb(a, Some(b)) }
}

fn spatial_cost(a: &super::Luma16) -> u32 {
    // SAFETY: TABLE requires NEON. Each quadrant has eight full rows.
    unsafe { satd_mb(a, None) }.into_iter().sum()
}

#[inline]
#[target_feature(enable = "neon")]
fn butterflies<const DEPTH: usize>(mut a: int16x8_t, mut b: int16x8_t) -> (int16x8_t, int16x8_t) {
    for _ in 0..DEPTH {
        let (even, odd) = (vuzp1q_s16(a, b), vuzp2q_s16(a, b));
        (a, b) = (vaddq_s16(even, odd), vsubq_s16(even, odd));
    }
    (a, b)
}

#[inline]
#[target_feature(enable = "neon")]
fn satd4(src: uint8x16_t, pred: uint8x16_t) -> u32 {
    let lo = vreinterpretq_s16_u16(vsubl_u8(vget_low_u8(src), vget_low_u8(pred)));
    let hi = vreinterpretq_s16_u16(vsubl_high_u8(src, pred));
    // The first two butterflies operate within rows, the next two
    // between rows. Magnitudes are independent of coefficient order.
    let (a, b) = butterflies::<4>(lo, hi);
    // Each coefficient is bounded by 16 * 255.
    vaddlvq_u16(vreinterpretq_u16_s16(vaddq_s16(vabsq_s16(a), vabsq_s16(b)))) / 2
}

#[test]
fn packed_satd4_matches_scalar_cost() {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return;
    }
    let check = |a: [u8; 16], b: [u8; 16]| {
        let diff = std::array::from_fn(|i| i32::from(a[i]) - i32::from(b[i]));
        // SAFETY: feature checked above. The two arrays have 16 bytes each.
        let cost = unsafe { satd4(vld1q_u8(a.as_ptr()), vld1q_u8(b.as_ptr())) };
        assert_eq!(cost, super::super::satd(diff));
    };
    super::check_satd4(check);
}

fn intra4<const SATD: bool>(
    src: &[u8; 16],
    top: [u8; 8],
    left: [u8; 4],
    corner: u8,
    predicted: u8,
    penalty: u32,
) -> (u8, [u8; 16]) {
    // One continuous edge. Positions 2..=5 are the reversed left column,
    // 6 is the corner, 7..=14 are the top. Replicate endpoints for taps.
    let [a, b, c, d, e, f, g, h] = top;
    let [i, j, k, l] = left;
    let edge = [l, l, l, k, j, i, corner, a, b, c, d, e, f, g, h, h];
    // SAFETY: TABLE requires NEON. All loads and the store cover a
    // complete 16-byte array, including the constant index tables.
    unsafe {
        let px = vld1q_u8(src.as_ptr());
        let edge = vld1q_u8(edge.as_ptr());
        let cost = |mode, block| {
            let distortion = if SATD {
                satd4(px, block)
            } else {
                u32::from(vaddlvq_u8(vabdq_u8(px, block)))
            };
            if mode == predicted {
                distortion
            } else {
                distortion.saturating_add(penalty)
            }
        };
        let sum = [a, b, c, d, i, j, k, l]
            .into_iter()
            .map(u16::from)
            .sum::<u16>();
        let mut best = vdupq_n_u8(((sum + 4) >> 3) as u8);
        let mut score = cost(2, best);
        let mut mode = 2;
        // Preserve scalar tie order, including cross-direction ties.
        for (m, indices) in super::INTRA4_AXES {
            let block = vqtbl1q_u8(edge, vld1q_u8(indices.as_ptr()));
            let s = cost(m, block);
            if s < score {
                (mode, best, score) = (m, block, s);
            }
        }
        if score > penalty.saturating_mul(2) {
            let prev = vextq_u8::<15>(edge, edge);
            let next = vextq_u8::<1>(edge, edge);
            // Rounding only the outer average gives (a+2b+c+2)>>2.
            // Index n selects the three taps centred at n. Index 16+n
            // selects the rounded average of n and n+1 (§8.3.1.2).
            let smooth = vrhaddq_u8(edge, vhaddq_u8(prev, next));
            let table = uint8x16x2_t(smooth, vrhaddq_u8(edge, next));
            for (m, indices) in super::INTRA4_ANGLES {
                let block = vqtbl2q_u8(table, vld1q_u8(indices.as_ptr()));
                let s = cost(m, block);
                if s < score {
                    (mode, best, score) = (m, block, s);
                }
            }
        }
        let mut out = [0; 16];
        vst1q_u8(out.as_mut_ptr(), best);
        (mode, out)
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn butterfly([a, b, c, d]: [int16x8_t; 4]) -> [int16x8_t; 4] {
    let s = vaddq_s16(a, b);
    let t = vaddq_s16(c, d);
    let u = vsubq_s16(a, b);
    let v = vsubq_s16(c, d);
    [
        vaddq_s16(s, t),
        vaddq_s16(u, v),
        vsubq_s16(s, t),
        vsubq_s16(u, v),
    ]
}

fn satd8(a: &super::Pixels8, b: &super::Pixels8) -> u32 {
    // SAFETY: the NEON table is selected only after feature detection.
    unsafe { hadamard8(a, b) }
}

#[inline]
#[target_feature(enable = "neon")]
fn hadamard_pass([a, b, c, d, e, f, g, h]: [int16x8_t; 8]) -> [int16x8_t; 8] {
    let lo = butterfly([a, b, c, d]);
    let hi = butterfly([e, f, g, h]);
    std::array::from_fn(|i| {
        if i < 4 {
            vaddq_s16(lo[i], hi[i])
        } else {
            vsubq_s16(lo[i - 4], hi[i - 4])
        }
    })
}

#[inline]
#[target_feature(enable = "neon")]
fn magnitudes(coeff: [int16x8_t; 8]) -> u32 {
    // Each coefficient fits i16 (64 * 255). Widen before accumulating.
    let mut total = vdupq_n_u32(0);
    for row in coeff {
        total = vpadalq_u16(total, vreinterpretq_u16_s16(vabsq_s16(row)));
    }
    vaddvq_u32(total)
}

#[target_feature(enable = "neon")]
fn hadamard8(a: &super::Pixels8, b: &super::Pixels8) -> u32 {
    let rows = std::array::from_fn(|i| {
        vreinterpretq_s16_u16(vsubl_u8(load::<8>(&a[i]), load::<8>(&b[i])))
    });
    (magnitudes(hadamard_pass(transpose8(hadamard_pass(rows)))) + 2) / 4
}

// H.264 §8.3.2. Slots 7..=14 hold the reversed left edge, 15 the
// corner, and 16..=31 the extended top. Lower numbered slots replicate
// left[7]. Slots 0..31 select a three-tap centre, 32..63 a half sample.
const ANGLES8: [(u8, [[u8; 16]; 4]); 6] = {
    // Step along the main edge in half samples. Negative projections
    // cross the corner and move along the opposite edge in whole samples.
    const fn slant(origin: i32, step: i32, z: i32) -> i32 {
        if z < 0 {
            origin + step * (1 + z)
        } else if z & 1 == 0 {
            // A half-sample lookup starts at the smaller index.
            32 + origin + step * (z / 2) - (step < 0) as i32
        } else {
            origin + step * (1 + z / 2)
        }
    }

    let mut indices = [(0, [[0; 16]; 4]); 6];
    let mut i = 0;
    while i < 64 {
        let (x, y) = ((i % 8) as i32, (i / 8) as i32);
        let mut m = 0;
        while m < 6 {
            let mode = [3, 7, 8, 4, 5, 6][m];
            let idx = match mode {
                3 => 17 + x + y,
                4 => 15 + x - y,
                5 => slant(15, 1, 2 * x - y),
                6 => slant(15, -1, 2 * y - x),
                7 => slant(16, 1, 2 * x + y),
                8 => slant(14, -1, 2 * y + x),
                _ => unreachable!(),
            };
            assert!(idx >= 0 && idx < 64);
            indices[m].0 = mode;
            indices[m].1[i / 16][i % 16] = idx as u8;
            m += 1;
        }
        i += 1;
    }
    indices
};

fn intra8_angles(
    src: &super::Pixels8,
    top: [u8; 16],
    left: [u8; 8],
    corner: u8,
    predicted: u8,
    penalty: u32,
) -> (u32, u8, super::Pixels8) {
    let [a, b, c, d, e, f, g, h] = left;
    let border = [h, h, h, h, h, h, h, h, g, f, e, d, c, b, a, corner];
    // SAFETY: TABLE requires NEON. Each lookup, edge and pair of
    // contiguous rows has exactly 16 bytes, including the last pair.
    unsafe {
        let a = vld1q_u8(border.as_ptr());
        let b = vld1q_u8(top.as_ptr());
        let mid = vextq_u8::<1>(a, b);
        let end = vextq_u8::<1>(b, vdupq_n_u8(top[15]));
        let smooth = |prev, center, next| vrhaddq_u8(center, vhaddq_u8(prev, next));
        let table = uint8x16x4_t(
            smooth(vextq_u8::<15>(a, a), a, mid),
            smooth(vextq_u8::<15>(a, b), b, end),
            vrhaddq_u8(a, mid),
            vrhaddq_u8(b, end),
        );
        let pixels: [uint8x16_t; 4] =
            std::array::from_fn(|j| vld1q_u8(src.as_ptr().add(2 * j).cast()));
        let mut best = [vdupq_n_u8(0); 4];
        let mut cost = u32::MAX;
        let mut mode = 0;
        for (id, indices) in &ANGLES8 {
            let block = std::array::from_fn(|i| vqtbl4q_u8(table, vld1q_u8(indices[i].as_ptr())));
            let mut rows = [vdupq_n_s16(0); 8];
            for j in 0..4 {
                rows[j * 2] =
                    vreinterpretq_s16_u16(vsubl_u8(vget_low_u8(pixels[j]), vget_low_u8(block[j])));
                rows[j * 2 + 1] = vreinterpretq_s16_u16(vsubl_high_u8(pixels[j], block[j]));
            }
            let err = (magnitudes(hadamard_pass(transpose8(hadamard_pass(rows)))) + 2) / 4;
            let score = if *id == predicted {
                err
            } else {
                err.saturating_add(penalty)
            };
            if mode == 0 || score < cost {
                (cost, mode, best) = (score, *id, block);
            }
        }
        let mut out = [[0u8; 8]; 8];
        for (j, row) in best.into_iter().enumerate() {
            vst1q_u8(out.as_mut_ptr().add(j * 2).cast(), row);
        }
        (cost, mode, out)
    }
}

fn intra8_satd(src: &super::Pixels8, top: [u8; 8], left: [u8; 8], dc: u8) -> [u32; 3] {
    // SAFETY: TABLE requires NEON and each load has a full 8-byte array.
    unsafe { intra8_costs(src, top, left, dc) }
}

#[target_feature(enable = "neon")]
fn intra8_costs(src: &super::Pixels8, top: [u8; 8], left: [u8; 8], dc: u8) -> [u32; 3] {
    let widen = |p: &[u8; 8]| vreinterpretq_s16_u16(vmovl_u8(load::<8>(p)));
    let rows = std::array::from_fn(|i| widen(&src[i]));
    let coeff = hadamard_pass(transpose8(hadamard_pass(rows)));
    let total = magnitudes(coeff);

    // Transform the two edges together. Each unzip groups the next
    // butterfly's even and odd inputs. The final unzip separates edges.
    let (a, b) = butterflies::<3>(widen(&top), widen(&left));
    // A repeated edge changes only the zero frequency of its repeat
    // direction. Replace that axis in the unrounded source cost.
    let replace = |axis: int16x8_t, edge| {
        let delta = vsubq_s16(axis, vshlq_n_s16::<3>(edge));
        let sum = |v| vaddlvq_u16(vreinterpretq_u16_s16(vabsq_s16(v)));
        (total - sum(axis) + sum(delta) + 2) / 4
    };
    let sum = u32::from(vgetq_lane_s16::<0>(coeff[0]) as u16);
    [
        replace(transpose8(coeff)[0], vuzp1q_s16(a, b)),
        replace(coeff[0], vuzp2q_s16(a, b)),
        (total - sum + sum.abs_diff(64 * u32::from(dc)) + 2) / 4,
    ]
}

#[inline]
#[target_feature(enable = "neon")]
fn satd_mb(a: &super::Luma16, b: Option<&super::Luma16>) -> [u32; 4] {
    std::array::from_fn(|q| {
        let x = q % 2 * 8;
        let top = q / 2 * 8;
        // Both callers fix the predictor at compile time. Keep the eight
        // column sums in lanes and broadcast the rounded mean once.
        let mean = if b.is_none() {
            let mut columns = vdupq_n_u16(0);
            for row in &a[top..top + 8] {
                columns = vaddw_u8(columns, load::<8>(&row[x..]));
            }
            vdup_n_u8(((vaddlvq_u16(columns) + 32) / 64) as u8)
        } else {
            vdup_n_u8(0)
        };
        let mut total = vdupq_n_u16(0);
        for y in [top, top + 4] {
            let [a, b, c, d] = butterfly(std::array::from_fn(|i| {
                vreinterpretq_s16_u16(vsubl_u8(
                    load::<8>(&a[y + i][x..]),
                    b.map_or(mean, |p| load::<8>(&p[y + i][x..])),
                ))
            }));
            // Transpose two 4×4 blocks in parallel before the second pass.
            for v in butterfly(transpose([a, b, c, d])) {
                // 8 magnitudes per lane, each at most 16*255.
                total = vaddq_u16(total, vreinterpretq_u16_s16(vabsq_s16(v)));
            }
        }
        // All coefficients of a 4×4 Hadamard have the same parity.
        vaddlvq_u16(total) / 2
    })
}

#[inline]
#[target_feature(enable = "neon")]
fn transpose([a, b, c, d]: [int16x8_t; 4]) -> [int16x8_t; 4] {
    let pair = |v| vreinterpretq_s32_s16(v);
    let lo = pair(vtrn1q_s16(a, b));
    let hi = pair(vtrn2q_s16(a, b));
    let lo2 = pair(vtrn1q_s16(c, d));
    let hi2 = pair(vtrn2q_s16(c, d));
    [
        vreinterpretq_s16_s32(vtrn1q_s32(lo, lo2)),
        vreinterpretq_s16_s32(vtrn1q_s32(hi, hi2)),
        vreinterpretq_s16_s32(vtrn2q_s32(lo, lo2)),
        vreinterpretq_s16_s32(vtrn2q_s32(hi, hi2)),
    ]
}

fn forward8(a: &super::Luma16, b: &super::Luma16, q: usize) -> [i32; 64] {
    // SAFETY: dispatch requires NEON. The public entry point checks q.
    unsafe { forward_quadrant(a, b, q) }
}

#[inline]
#[target_feature(enable = "neon")]
fn transpose8([a, b, c, d, e, f, g, h]: [int16x8_t; 8]) -> [int16x8_t; 8] {
    let top = transpose([a, b, c, d]);
    let bottom = transpose([e, f, g, h]);
    std::array::from_fn(|i| {
        let a = vreinterpretq_s64_s16(top[i % 4]);
        let b = vreinterpretq_s64_s16(bottom[i % 4]);
        vreinterpretq_s16_s64(if i < 4 {
            vzip1q_s64(a, b)
        } else {
            vzip2q_s64(a, b)
        })
    })
}

#[target_feature(enable = "neon")]
fn forward_quadrant(a: &super::Luma16, b: &super::Luma16, q: usize) -> [i32; 64] {
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    let rows = std::array::from_fn(|i| {
        vreinterpretq_s16_u16(vsubl_u8(
            load::<8>(&a[y + i][x..]),
            load::<8>(&b[y + i][x..]),
        ))
    });
    // One pass on inputs bounded by B has magnitude at most 9B.
    // Both passes fit i16 because 81 * 255 < 32768.
    let pass = |[a, b, c, d, e, f, g, h]: [int16x8_t; 8]| {
        let add = vaddq_s16;
        let sub = vsubq_s16;
        let half = vshrq_n_s16::<1>;
        let quarter = vshrq_n_s16::<2>;
        let (s, t, u, v) = (add(a, h), add(b, g), add(c, f), add(d, e));
        let (p, q, r, l) = (add(s, v), add(t, u), sub(s, v), sub(t, u));
        let (a, b, c, d) = (sub(a, h), sub(b, g), sub(c, f), sub(d, e));
        let m = add(add(b, c), add(a, half(a)));
        let n = sub(sub(a, d), add(c, half(c)));
        let o = sub(add(a, d), add(b, half(b)));
        let k = add(sub(b, c), add(d, half(d)));
        [
            add(p, q),
            add(m, quarter(k)),
            add(r, half(l)),
            add(n, quarter(o)),
            sub(p, q),
            sub(o, quarter(n)),
            sub(half(r), l),
            sub(quarter(m), k),
        ]
    };
    let coeff = pass(transpose8(pass(transpose8(rows))));
    let mut out = [0; 64];
    for (row, v) in out.as_chunks_mut::<8>().0.iter_mut().zip(coeff) {
        // SAFETY: each half of this eight-element row has four i32 lanes.
        unsafe {
            vst1q_s32(row.as_mut_ptr(), vmovl_s16(vget_low_s16(v)));
            vst1q_s32(row[4..].as_mut_ptr(), vmovl_s16(vget_high_s16(v)));
        }
    }
    out
}

fn inverse8_add(pred: &mut super::Luma16, q: usize, scaled: &[i32; 64]) {
    // SAFETY: the dispatch table requires NEON and the caller checks q.
    unsafe { inverse_quadrant(pred, q, scaled) }
}

#[inline]
#[target_feature(enable = "neon")]
fn transpose4([a, b, c, d]: [int32x4_t; 4]) -> [int32x4_t; 4] {
    let lo = vreinterpretq_s64_s32(vtrn1q_s32(a, b));
    let hi = vreinterpretq_s64_s32(vtrn2q_s32(a, b));
    let lo2 = vreinterpretq_s64_s32(vtrn1q_s32(c, d));
    let hi2 = vreinterpretq_s64_s32(vtrn2q_s32(c, d));
    [
        vreinterpretq_s32_s64(vzip1q_s64(lo, lo2)),
        vreinterpretq_s32_s64(vzip1q_s64(hi, hi2)),
        vreinterpretq_s32_s64(vzip2q_s64(lo, lo2)),
        vreinterpretq_s32_s64(vzip2q_s64(hi, hi2)),
    ]
}

#[target_feature(enable = "neon")]
fn inverse_quadrant(pred: &mut super::Luma16, q: usize, scaled: &[i32; 64]) {
    // Keep dequantized values in signed 32-bit lanes through both passes.
    // The horizontal shifts must round before the vertical pass.
    let pass = |[a, b, c, d, e, f, g, h]: [int32x4_t; 8]| {
        let add = vaddq_s32;
        let sub = vsubq_s32;
        let half = vshrq_n_s32::<1>;
        let quarter = vshrq_n_s32::<2>;
        let (s, t, u, v) = (add(a, e), sub(a, e), sub(half(c), g), add(c, half(g)));
        let (p, q, r, l) = (add(s, v), add(t, u), sub(t, u), sub(s, v));
        let m = sub(sub(f, d), add(h, half(h)));
        let n = sub(add(b, h), add(d, half(d)));
        let o = add(sub(h, b), add(f, half(f)));
        let k = add(add(d, f), add(b, half(b)));
        let (i, j, x, y) = (
            add(m, quarter(k)),
            add(n, quarter(o)),
            sub(quarter(n), o),
            sub(k, quarter(m)),
        );
        [
            add(p, y),
            add(q, x),
            add(r, j),
            add(l, i),
            sub(l, i),
            sub(r, j),
            sub(q, x),
            sub(p, y),
        ]
    };
    let mut halves = [[vdupq_n_s32(0); 8]; 2];
    for top in [0, 4] {
        let columns = |x: usize| {
            transpose4(std::array::from_fn(|i| {
                // SAFETY: four lanes at column 0 or 4 of a complete 8-wide row.
                unsafe { vld1q_s32(scaled[(top + i) * 8 + x..].as_ptr()) }
            }))
        };
        let [a, b, c, d] = columns(0);
        let [e, f, g, h] = columns(4);
        let [a, b, c, d, e, f, g, h] = pass([a, b, c, d, e, f, g, h]);
        halves[0][top..top + 4].copy_from_slice(&transpose4([a, b, c, d]));
        halves[1][top..top + 4].copy_from_slice(&transpose4([e, f, g, h]));
    }
    let [left, right] = halves.map(pass);
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    for i in 0..8 {
        let row = &mut pred[y + i][x..x + 8];
        let pixels = vreinterpretq_s16_u16(vmovl_u8(load::<8>(row)));
        let residual = vcombine_s16(vqrshrn_n_s32::<6>(left[i]), vqrshrn_n_s32::<6>(right[i]));
        let recon = vqmovun_s16(vqaddq_s16(pixels, residual));
        // SAFETY: row is exactly eight bytes wide.
        unsafe { vst1_u8(row.as_mut_ptr(), recon) }
    }
}

fn levels(a: &super::Luma16, b: &super::Luma16, q: super::Quant4, out: &mut [Block; 16]) -> u16 {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return super::levels(a, b, q, out);
    }
    // SAFETY: checked NEON. Source, predictor and output are fixed-size arrays.
    unsafe { quant_mb::<false, _, _>(a, b, q, out, None) }
}

fn candidates(
    a: &super::Luma16,
    b: &super::Luma16,
    q: super::Quant4,
    out: &mut [Block; 16],
) -> u16 {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return super::candidates(a, b, q, out);
    }
    // SAFETY: checked NEON. Source, predictor and output are fixed-size arrays.
    unsafe { quant_mb::<true, _, _>(a, b, q, out, None) }
}

fn intra16_levels(
    a: &super::Luma16,
    b: &super::Luma16,
    q: super::Quant4,
    out: &mut [Block; 16],
) -> (Block, u16) {
    let mut dc = [0; 16];
    // SAFETY: TABLE requires NEON. Eight adjacent block pairs cover
    // the fixed 16×16 input and output arrays.
    let mask = unsafe { quant_mb::<false, _, _>(a, b, q, out, Some(&mut dc)) };
    (dc, mask)
}

fn chroma_levels<const RAW: bool>(
    a: &Chroma8,
    b: &Chroma8,
    q: super::Quant4,
    out: &mut [Block; 4],
) -> ([i32; 4], u8) {
    let mut dc = [0; 4];
    // SAFETY: the table is selected only after NEON detection. Two
    // pairs cover the four 4×4 tiles of the supplied 8×8 arrays.
    let mask = unsafe { quant_mb::<RAW, _, _>(a, b, q, out, Some(&mut dc)) };
    (dc, mask as u8)
}

// Let t = |coefficient| * factor / 2^shift. The integer one-third
// bias gives floor(t + 1/3) = floor((floor(3t) + 1) / 3). Do the
// first 15 shift bits in the doubling high multiply. The transform
// bounds 3*|coefficient| by 3*36*255 = 27540, so no lane saturates.
#[inline]
#[target_feature(enable = "neon")]
fn quant_magnitudes(c: int16x8_t, factor: int16x8_t, shift: int16x8_t) -> int16x8_t {
    let triple = vmulq_n_s16(vabsq_s16(c), 3);
    let scaled = vshlq_s16(vqdmulhq_s16(triple, factor), shift);
    // 10923 = (2^15 + 1)/3. For a numerator below 2^15 the
    // reciprocal error is less than 1/3 and cannot change the floor.
    vqdmulhq_n_s16(vaddq_s16(scaled, vdupq_n_s16(1)), 10923)
}

#[test]
fn third_bias_matches_full_precision_for_all_transform_magnitudes() {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return;
    }
    let factors: [i16; 8] = [0, 1, 2893, 5243, 8066, 13107, 16384, i16::MAX];
    for shift in 15..=23 {
        for c in 0..=36 * 255 {
            let mut actual = [0i16; 8];
            // SAFETY: NEON is available. Each array has exactly eight lanes.
            unsafe {
                let levels = quant_magnitudes(
                    vdupq_n_s16(if c % 2 == 0 { c } else { -c }),
                    vld1q_s16(factors.as_ptr()),
                    vdupq_n_s16(15 - shift),
                );
                vst1q_s16(actual.as_mut_ptr(), levels);
            }
            let expected =
                factors.map(|m| ((i32::from(c) * i32::from(m) + (1 << shift) / 3) >> shift) as i16);
            assert_eq!(actual, expected, "magnitude {c} shift {shift}");
        }
    }
}

#[target_feature(enable = "neon")]
fn quant_mb<const RAW: bool, const N: usize, const BLOCKS: usize>(
    a: &[[u8; N]; N],
    b: &[[u8; N]; N],
    q: super::Quant4,
    out: &mut [Block; BLOCKS],
    mut dc: Option<&mut [i32; BLOCKS]>,
) -> u16 {
    let [u, v, w] = q.mul;
    let factors = [(u, v), (v, w)]
        .map(|(a, b)| vreinterpretq_s16_s32(vdupq_n_s32(i32::from(a) | (i32::from(b) << 16))));
    let shift = vdupq_n_s16(15 - q.shift as i16);
    let transform = |[a, b, c, d]: [int16x8_t; 4]| {
        let s = vaddq_s16(a, d);
        let t = vaddq_s16(b, c);
        let u = vsubq_s16(b, c);
        let v = vsubq_s16(a, d);
        [
            vaddq_s16(s, t),
            vaddq_s16(vshlq_n_s16::<1>(v), u),
            vsubq_s16(s, t),
            vsubq_s16(v, vshlq_n_s16::<1>(u)),
        ]
    };
    let mut mask = 0;
    for i in (0..BLOCKS).step_by(2) {
        let x = i / 4 % 2 * 8;
        let y = i / 8 * 8 + i / 2 % 2 * 4;
        // Separable integer forward transform. Two adjacent 4×4 blocks
        // occupy the low and high halves. Max magnitude is 36*255.
        let rows = transform(std::array::from_fn(|k| {
            vreinterpretq_s16_u16(vsubl_u8(
                load::<8>(&a[y + k][x..]),
                load::<8>(&b[y + k][x..]),
            ))
        }));
        // Frequency classes are symmetric in x and y. Leave both
        // transforms transposed until we know a block has levels.
        let mut coeff = transform(transpose(rows));
        if let Some(dc) = dc.as_deref_mut() {
            // DC follows the spatial grid, even when the next pair of
            // coded luma blocks is in another row of the same quadrant.
            let pos = y / 4 * (N / 4) + x / 4;
            dc[pos] = i32::from(vgetq_lane_s16::<0>(coeff[0]));
            dc[pos + 1] = i32::from(vgetq_lane_s16::<4>(coeff[0]));
            coeff[0] = vsetq_lane_s16::<4>(0, vsetq_lane_s16::<0>(0, coeff[0]));
        }
        let mut any = vdupq_n_s16(0);
        let magnitudes = std::array::from_fn::<_, 4, _>(|j| {
            let abs = quant_magnitudes(coeff[j], factors[j % 2], shift);
            any = vorrq_s16(any, abs);
            abs
        });
        let flags = vreinterpretq_u64_s16(any);
        let halves = [vgetq_lane_u64::<0>(flags), vgetq_lane_u64::<1>(flags)];
        if halves == [0, 0] {
            continue;
        }
        let levels = transpose(if RAW {
            coeff
        } else {
            std::array::from_fn(|j| {
                let abs = magnitudes[j];
                vbslq_s16(vcltzq_s16(coeff[j]), vnegq_s16(abs), abs)
            })
        });
        for (k, nonzero) in halves.into_iter().enumerate() {
            if nonzero == 0 {
                continue;
            }
            mask |= 1 << (i + k);
            for (row, c) in out[i + k].as_chunks_mut::<4>().0.iter_mut().zip(levels) {
                let part = if k == 0 {
                    vget_low_s16(c)
                } else {
                    vget_high_s16(c)
                };
                // SAFETY: row contains exactly four writable i32 lanes.
                unsafe { vst1q_s32(row.as_mut_ptr(), vmovl_s16(part)) };
            }
        }
    }
    mask
}

fn integer16(src: Plane8<'_>, r: Window<'_>, limit: u32) -> u32 {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return super::integer_sad(src, r, 16, limit);
    }
    // Validate the full footprint once, including a short final row.
    assert!(src.width == 16 && src.height <= 16);
    assert!(r.plane.width >= 16 && r.col <= r.plane.width - 16);
    assert!(r.plane.height >= src.height && r.row <= r.plane.height - src.height);
    // SAFETY: NEON is available and both validated planes contain
    // src.height rows of 16 readable samples at their respective origins.
    unsafe { integer_rows(src, r, limit) }
}

// SAFETY: require NEON and the two 16-wide footprints checked in integer16.
#[target_feature(enable = "neon")]
unsafe fn integer_rows(src: Plane8<'_>, r: Window<'_>, limit: u32) -> u32 {
    let diff = |y| {
        // SAFETY: Plane8::new checks the last visible byte. integer16
        // validates the 16-wide footprints. All loops keep y below
        // src.height. The loads are unaligned and need no row padding.
        unsafe {
            let a = vld1q_u8(src.data.as_ptr().add(y * src.stride));
            let b = vld1q_u8(r.plane.data.as_ptr().add(r.offset(0, y)));
            vabdq_u8(a, b)
        }
    };
    if src.height == 16 {
        // With a full block the two fixed-length accumulators need only
        // one horizontal reduction. Each combined lane is at most 32*255.
        let mut even = vdupq_n_u16(0);
        let mut odd = even;
        for y in (0..16).step_by(2) {
            even = vpadalq_u8(even, diff(y));
            odd = vpadalq_u8(odd, diff(y + 1));
        }
        return vaddlvq_u16(vaddq_u16(even, odd)).min(limit);
    }
    let mut sums = vdupq_n_u16(0);
    let mut y = 0;
    // Cropped blocks can still reject a candidate every four rows.
    while y + 4 <= src.height {
        let a = vpadalq_u8(sums, diff(y));
        let b = vpaddlq_u8(diff(y + 1));
        sums = vaddq_u16(vpadalq_u8(a, diff(y + 2)), vpadalq_u8(b, diff(y + 3)));
        if vaddlvq_u16(sums) >= limit {
            return limit;
        }
        y += 4;
    }
    for row in y..src.height {
        sums = vpadalq_u8(sums, diff(row));
    }
    vaddlvq_u16(sums).min(limit)
}

#[inline]
#[target_feature(enable = "neon")]
fn read16(data: &[u8]) -> uint8x16_t {
    // SAFETY: the subslice requires all 16 bytes to be present.
    unsafe { vld1q_u8(data[..16].as_ptr()) }
}

#[inline]
#[target_feature(enable = "neon")]
fn taps16(data: &[u8], step: usize) -> [uint8x16_t; 6] {
    // Check the complete footprint once for either axis. The final
    // 16-byte vector may end on the very last visible sample.
    let end = step.checked_mul(5).and_then(|n| n.checked_add(16)).unwrap();
    let ptr = data[..end].as_ptr();
    // SAFETY: i <= 5 and the slice above covers 5 * step + 16 bytes.
    std::array::from_fn(|i| unsafe { vld1q_u8(ptr.add(i * step)) })
}

#[inline]
#[target_feature(enable = "neon")]
fn half16(taps: [uint8x16_t; 6]) -> uint8x16_t {
    let a = six(taps.map(|t| vget_low_u8(t)));
    let b = six(taps.map(|t| vget_high_u8(t)));
    vcombine_u8(vqrshrun_n_s16::<5>(a), vqrshrun_n_s16::<5>(b))
}

#[inline]
#[target_feature(enable = "neon")]
fn row_sad(diff: uint8x16_t, y: usize, sparse: bool) -> u32 {
    if sparse {
        let (a, b) = (vget_low_u8(diff), vget_high_u8(diff));
        u32::from(vaddlv_u8(if y & 2 == 0 {
            vuzp1_u8(a, b)
        } else {
            vuzp2_u8(a, b)
        }))
    } else {
        u32::from(vaddlvq_u8(diff))
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn axial_row(r: Window<'_>, y: usize, phase: u8, step: usize) -> uint8x16_t {
    let pos = r.offset(0, y);
    if phase == 0 {
        return read16(&r.plane.data[pos..]);
    }
    let start = pos - 2 * step;
    let taps = taps16(&r.plane.data[start..], step);
    let half = half16(taps);
    if phase == 2 {
        half
    } else {
        vrhaddq_u8(half, taps[2 + usize::from(phase == 3)])
    }
}

// Specialize axial candidates outside the loop. Horizontal reads touch
// exactly 21 bytes, vertical reads touch exactly six 16-byte rows.
#[target_feature(enable = "neon")]
fn axial<const H: bool, const V: bool>(
    src: Plane8<'_>,
    r: Window<'_>,
    sampling: Sampling,
    limit: u32,
) -> u32 {
    let sparse = sampling == Sampling::Staggered;
    let mut sum = 0;
    for y in (0..src.height).step_by(if sparse { 2 } else { 1 }) {
        let pred = if !H && !V {
            read16(&r.plane.data[r.offset(0, y)..])
        } else {
            let (phase, step) = if H { (r.dx, 1) } else { (r.dy, r.plane.stride) };
            axial_row(r, y, phase, step)
        };
        let diff = vabdq_u8(read16(&src.data[y * src.stride..]), pred);
        sum += row_sad(diff, y, sparse);
        if sum >= limit {
            return limit;
        }
    }
    sum
}

fn luma_edge(pixels: &mut [u8], stride: usize, vertical: bool, at: [u8; 2], bs: [u8; 4]) {
    // SAFETY: dispatch requires NEON. The caller validated all sixteen lines.
    unsafe { luma_lines(pixels, stride, vertical, at, bs) }
}

#[target_feature(enable = "neon")]
fn luma_lines(pixels: &mut [u8], stride: usize, vertical: bool, at: [u8; 2], bs: [u8; 4]) {
    let index = usize::from(at[0] - 16);
    let threshold = |i: usize| super::super::LIMITS[i][index] as i16;
    let [alpha, beta] = super::super::thresholds(at).map(|v| vdupq_n_s16(v as i16));
    let strong = bs == [4; 4];
    for (half, [lo, hi]) in [[bs[0], bs[1]], [bs[2], bs[3]]].into_iter().enumerate() {
        if lo | hi == 0 {
            continue;
        }
        let start = half * 8 * if vertical { stride } else { 1 };
        let rows = std::array::from_fn(|j| {
            let pos = start + j * stride;
            // SAFETY: the two halves cover exactly 8×16 or 16×8 bytes.
            let row = unsafe { vld1_u8(pixels.as_ptr().add(pos)) };
            vreinterpretq_s16_u16(vmovl_u8(row))
        });
        let [p3, p2, p1, p, q, q1, q2, q3] = if vertical { transpose8(rows) } else { rows };
        let gap = vabdq_s16(p, q);
        let enable = vandq_u16(
            vcltq_s16(gap, alpha),
            vcltq_s16(vmaxq_s16(vabdq_s16(p1, p), vabdq_s16(q1, q)), beta),
        );
        let ap = vcltq_s16(vabdq_s16(p2, p), beta);
        let aq = vcltq_s16(vabdq_s16(q2, q), beta);
        let add = vaddq_s16;
        let sub = vsubq_s16;
        let twice = |a| vshlq_n_s16::<1>(a);
        let [a, b, c, d, e, f] = if strong {
            let close = vcltq_s16(gap, vdupq_n_s16((threshold(0) >> 2) + 2));
            // Each weighted sum is at most 8×255. Both sides use the
            // original taps, including when just one side is smoothed.
            let side = |a3, a2, a1, a, b, b1, outer| {
                let wide = vandq_u16(close, outer);
                let pair = add(a, b);
                let sum = add(a1, pair);
                let centre = vrshrq_n_s16::<3>(add(add(a2, b1), twice(sum)));
                let narrow = vrshrq_n_s16::<2>(add(twice(a1), add(a, b1)));
                let next = vrshrq_n_s16::<2>(add(a2, sum));
                let far = vrshrq_n_s16::<3>(add(twice(add(a3, a2)), add(a2, sum)));
                let extend = vandq_u16(enable, wide);
                [
                    vbslq_s16(extend, far, a2),
                    vbslq_s16(extend, next, a1),
                    vbslq_s16(enable, vbslq_s16(wide, centre, narrow), a),
                ]
            };
            let [a, b, c] = side(p3, p2, p1, p, q, q1, ap);
            let [f, e, d] = side(q3, q2, q1, q, p, p1, aq);
            [a, b, c, d, e, f]
        } else {
            // A zero strength disables the corresponding four lanes.
            // A nonzero strength with a zero clipping limit still allows
            // the central pair to change when an outer test passes.
            let limit = |s: u8| {
                vdup_n_s16(if s == 0 {
                    -1
                } else {
                    threshold(usize::from(s) + 1)
                })
            };
            let tc0 = vcombine_s16(limit(lo), limit(hi));
            let enable = vandq_u16(enable, vcgezq_s16(tc0));
            let clip = |v, t| vmaxq_s16(vnegq_s16(t), vminq_s16(t, v));
            let avg = vrhaddq_s16(p, q);
            let outer = |a, b, active| {
                let change = clip(sub(vhaddq_s16(a, avg), b), tc0);
                vbslq_s16(vandq_u16(enable, active), add(b, change), b)
            };
            let tc = sub(
                sub(tc0, vreinterpretq_s16_u16(ap)),
                vreinterpretq_s16_u16(aq),
            );
            let raw = vrshrq_n_s16::<3>(add(vshlq_n_s16::<2>(sub(q, p)), sub(p1, q1)));
            let delta = vbslq_s16(enable, clip(raw, tc), vdupq_n_s16(0));
            [
                p2,
                outer(p2, p1, ap),
                add(p, delta),
                sub(q, delta),
                outer(q2, q1, aq),
                q2,
            ]
        };
        let taps = [p3, a, b, c, d, e, f, q3];
        let output = if vertical { transpose8(taps) } else { taps };
        for (j, line) in output.into_iter().enumerate() {
            // SAFETY: same complete row as the input load, including
            // unchanged outer samples. No writes to stride padding.
            unsafe {
                vst1_u8(
                    pixels.as_mut_ptr().add(start + j * stride),
                    vqmovun_s16(line),
                )
            }
        }
    }
}

fn weak_luma(pixels: &mut [u8], stride: usize, vertical: bool, qp: u8, strength: u8) {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return super::weak_luma(pixels, stride, vertical, qp, strength);
    }
    // SAFETY: NEON checked, weak_luma validated the 8×4 or 4×8 footprint.
    unsafe { weak_lines(pixels, stride, vertical, qp, strength) }
}

#[target_feature(enable = "neon")]
fn weak_lines(pixels: &mut [u8], stride: usize, vertical: bool, qp: u8, strength: u8) {
    let [p2, p1, p, q, q1, q2] = if vertical {
        // Four complete rows, including p3 and q3. Transpose pairs of
        // rows and then pairs of halfwords to gather four lines per tap.
        let [a, b, c, d] = [0, 1, 2, 3].map(|j| {
            let bytes = *pixels[j * stride..].first_chunk::<8>().unwrap();
            vcreate_u8(u64::from_le_bytes(bytes))
        });
        let columns = |lo, hi| {
            let x = vreinterpret_u16_u8(lo);
            let y = vreinterpret_u16_u8(hi);
            [vtrn1_u16(x, y), vtrn2_u16(x, y)].map(|pair| {
                let wide = vreinterpretq_s16_u16(vmovl_u8(vreinterpret_u8_u16(pair)));
                [vget_low_s16(wide), vget_high_s16(wide)]
            })
        };
        let [[_, q], [p1, q2]] = columns(vtrn1_u8(a, b), vtrn1_u8(c, d));
        let [[p2, q1], [p, _]] = columns(vtrn2_u8(a, b), vtrn2_u8(c, d));
        [p2, p1, p, q, q1, q2]
    } else {
        [1, 2, 3, 4, 5, 6].map(|i| {
            let bytes = *pixels[i * stride..].first_chunk::<4>().unwrap();
            let v = vcreate_u8(u64::from(u32::from_le_bytes(bytes)));
            vreinterpret_s16_u16(vget_low_u16(vmovl_u8(v)))
        })
    };
    let threshold = |i: usize| vdup_n_s16(super::super::LIMITS[i][usize::from(qp - 16)] as i16);
    let (alpha, beta, tc0) = (
        threshold(0),
        threshold(1),
        threshold(usize::from(strength) + 1),
    );
    let enable = vand_u16(
        vclt_s16(vabd_s16(p, q), alpha),
        vclt_s16(vmax_s16(vabd_s16(p1, p), vabd_s16(q1, q)), beta),
    );
    let ap = vclt_s16(vabd_s16(p2, p), beta);
    let aq = vclt_s16(vabd_s16(q2, q), beta);
    let clip = |v, t| vmax_s16(vneg_s16(t), vmin_s16(t, v));
    let avg = vrhadd_s16(p, q);
    let outer = |a, b, active| {
        let change = clip(vsub_s16(vhadd_s16(a, avg), b), tc0);
        vadd_s16(
            b,
            vreinterpret_s16_u16(vand_u16(
                vand_u16(enable, active),
                vreinterpret_u16_s16(change),
            )),
        )
    };
    // True comparisons are -1 in signed lanes.
    let tc = vsub_s16(
        vsub_s16(tc0, vreinterpret_s16_u16(ap)),
        vreinterpret_s16_u16(aq),
    );
    let raw = vrshr_n_s16::<3>(vadd_s16(vshl_n_s16::<2>(vsub_s16(q, p)), vsub_s16(p1, q1)));
    let delta = vbsl_s16(enable, clip(raw, tc), vdup_n_s16(0));
    let inner = [
        outer(p2, p1, ap),
        vadd_s16(p, delta),
        vsub_s16(q, delta),
        outer(q2, q1, aq),
    ];
    let [a, b, c, d] = inner;
    let ab = vqmovun_s16(vcombine_s16(a, b));
    let cd = vqmovun_s16(vcombine_s16(c, d));
    let [lo, hi] = if vertical {
        // Interleave p1/p and q/q1, then write the four central bytes
        // of each row. Leave all outer taps and stride padding alone.
        let left = vreinterpret_u16_u8(vzip1_u8(ab, vext_u8::<4>(ab, ab)));
        let right = vreinterpret_u16_u8(vzip1_u8(cd, vext_u8::<4>(cd, cd)));
        [vzip1_u16(left, right), vzip2_u16(left, right)].map(|v| vreinterpret_u8_u16(v))
    } else {
        [ab, cd]
    };
    let [lo, hi] = [lo, hi].map(|v| vreinterpret_u32_u8(v));
    let words = [
        vget_lane_u32::<0>(lo),
        vget_lane_u32::<1>(lo),
        vget_lane_u32::<0>(hi),
        vget_lane_u32::<1>(hi),
    ];
    let start = if vertical { 2 } else { 2 * stride };
    for (j, word) in words.into_iter().enumerate() {
        let at = start + j * stride;
        pixels[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
}

fn chroma_edge(pixels: &mut [u8], stride: usize, vertical: bool, at: [u8; 2], bs: [u8; 4]) {
    // SAFETY: dispatch checks NEON and chroma_edge checks the full rectangle.
    unsafe { chroma_lines(pixels, stride, vertical, at, bs) }
}

#[target_feature(enable = "neon")]
fn chroma_lines(pixels: &mut [u8], stride: usize, vertical: bool, at: [u8; 2], bs: [u8; 4]) {
    let [p1, p, q, q1] = if vertical {
        // Gather the four columns of eight rows without reading any padding.
        let [a, b, c, d] = [0, 2, 4, 6].map(|j| {
            let word = |i: usize| u32::from_le_bytes(*pixels[i * stride..].first_chunk().unwrap());
            vcreate_u8(u64::from(word(j)) | (u64::from(word(j + 1)) << 32))
        });
        let even = [vuzp1_u8(a, b), vuzp1_u8(c, d)];
        let odd = [vuzp2_u8(a, b), vuzp2_u8(c, d)];
        [
            vuzp1_u8(even[0], even[1]),
            vuzp1_u8(odd[0], odd[1]),
            vuzp2_u8(even[0], even[1]),
            vuzp2_u8(odd[0], odd[1]),
        ]
    } else {
        [0, 1, 2, 3].map(|j| load::<8>(&pixels[j * stride..]))
    };
    let i = usize::from(at[0] - 16);
    let limits = &super::super::LIMITS;
    let [alpha, beta] = super::super::thresholds(at);
    let enable = vand_u8(
        vclt_u8(vabd_u8(p, q), vdup_n_u8(alpha as u8)),
        vclt_u8(
            vmax_u8(vabd_u8(p1, p), vabd_u8(q1, q)),
            vdup_n_u8(beta as u8),
        ),
    );
    let (left, right) = if bs[0] == 4 {
        let strong = |outer, inner, other| {
            let sum = vaddq_u16(vaddl_u8(inner, other), vaddl_u8(outer, outer));
            vrshrn_n_u16::<2>(sum)
        };
        (strong(p1, p, q1), strong(q1, q, p1))
    } else {
        // Zero strength must clip to zero even where the edge passes both tests.
        let tc = bs.map(|s| {
            if s == 0 {
                0
            } else {
                1 + limits[usize::from(s) + 1][i] as u8
            }
        });
        let pairs = vcreate_u8(u64::from(u32::from_le_bytes(tc)));
        let bound = vreinterpretq_s16_u16(vmovl_u8(vzip1_u8(pairs, pairs)));
        let sub = |a, b| vreinterpretq_s16_u16(vsubl_u8(a, b));
        let raw = vrshrq_n_s16::<3>(vaddq_s16(vshlq_n_s16::<2>(sub(q, p)), sub(p1, q1)));
        let delta = vmaxq_s16(vnegq_s16(bound), vminq_s16(bound, raw));
        let widen = |a| vreinterpretq_s16_u16(vmovl_u8(a));
        (
            vqmovun_s16(vaddq_s16(widen(p), delta)),
            vqmovun_s16(vsubq_s16(widen(q), delta)),
        )
    };
    let a = vbsl_u8(enable, left, p);
    let b = vbsl_u8(enable, right, q);
    if vertical {
        for (half, rows) in [vzip1_u8(a, b), vzip2_u8(a, b)].into_iter().enumerate() {
            let bytes = vget_lane_u64::<0>(vreinterpret_u64_u8(rows)).to_le_bytes();
            for (j, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
                let start = (half * 4 + j) * stride + 1;
                pixels[start..start + 2].copy_from_slice(pair);
            }
        }
    } else {
        for (j, row) in [(1, a), (2, b)] {
            pixels[j * stride..][..8]
                .copy_from_slice(&vget_lane_u64::<0>(vreinterpret_u64_u8(row)).to_le_bytes());
        }
    }
}

fn sad_mb(a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
    // SAFETY: TABLE requires NEON. Both blocks have sixteen full rows.
    unsafe { quadrant_sads(a, b) }
}

#[target_feature(enable = "neon")]
fn quadrant_sads(a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
    // Four pair sums per quadrant, each at most 16 * 255.
    let half = |start: usize| {
        let mut sum = vdupq_n_u16(0);
        for y in start..start + 8 {
            sum = vpadalq_u8(sum, vabdq_u8(read16(&a[y]), read16(&b[y])));
        }
        vpaddlq_u16(sum)
    };
    quads(vpaddq_u32(half(0), half(8)))
}

#[inline]
#[target_feature(enable = "neon")]
fn quads(v: uint32x4_t) -> [u32; 4] {
    let mut out = [0; 4];
    // SAFETY: the array holds exactly four lanes.
    unsafe { vst1q_u32(out.as_mut_ptr(), v) };
    out
}

fn cost_dc(a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
    // SAFETY: TABLE requires NEON. Both blocks have sixteen full rows.
    let dc = unsafe { dc_errors(a, b) };
    let cost = cost_mb(a, b);
    std::array::from_fn(|i| cost[i] + dc[i])
}

// A quarter of the absolute residual sum in each quadrant.
#[target_feature(enable = "neon")]
fn dc_errors(a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
    let half = |block: &super::Luma16, start: usize| {
        let mut sum = vdupq_n_u16(0);
        for row in &block[start..start + 8] {
            sum = vpadalq_u8(sum, read16(row));
        }
        vpaddlq_u16(sum)
    };
    let total = |block| vpaddq_u32(half(block, 0), half(block, 8));
    quads(vshrq_n_u32::<2>(vabdq_u32(total(a), total(b))))
}

fn intra_cost(src: &super::Luma16, left: &[u8; 16], top: &[u8; 16], limit: u32) -> u32 {
    // SAFETY: TABLE requires NEON. Every input has a fixed, full extent.
    unsafe { intra_costs(src, left, top, limit) }
}

// Four-point Hadamard transform within each half, in butterfly order.
#[inline]
#[target_feature(enable = "neon")]
fn hadamard_lanes(v: int16x8_t) -> int16x8_t {
    let swap = vrev32q_s16(v);
    let v = vreinterpretq_s32_s16(vtrn1q_s16(vaddq_s16(v, swap), vsubq_s16(v, swap)));
    let (v, swap) = (
        vreinterpretq_s16_s32(v),
        vreinterpretq_s16_s32(vrev64q_s32(v)),
    );
    vreinterpretq_s16_s32(vtrn1q_s32(
        vreinterpretq_s32_s16(vaddq_s16(v, swap)),
        vreinterpretq_s32_s16(vsubq_s16(v, swap)),
    ))
}

// Transform each source block once. A vertical or DC prediction changes
// only the lowest vertical frequency, a horizontal one only the lowest
// horizontal frequency. Adjust those four terms for each prediction.
#[target_feature(enable = "neon")]
fn intra_costs(src: &super::Luma16, left: &[u8; 16], top: &[u8; 16], limit: u32) -> u32 {
    let wide = |v| vreinterpretq_s16_u16(vmovl_u8(v));
    let mut sum = 0;
    for y in (0..16).step_by(4) {
        let above = if y == 0 { top } else { &src[y - 1] };
        // The last column of the block to the left, in the upper half.
        let mut edge = wide(vreinterpret_u8_u32(vdup_lane_u32::<0>(
            vreinterpret_u32_u8(load::<4>(&left[y..])),
        )));
        for x in [0, 8] {
            let columns = transpose(std::array::from_fn(|j| wide(load::<8>(&src[y + j][x..]))));
            let l = vextq_s16::<4>(edge, columns[3]);
            edge = columns[3];
            let t = wide(load::<8>(&above[x..]));
            let rows = butterfly(columns);
            let coeff = butterfly(transpose(rows));
            let magnitude = |v| vreinterpretq_u16_s16(vabsq_s16(v));
            // The absolute sum of a whole block is at most 64 * 255.
            let total = coeff
                .into_iter()
                .fold(vdupq_n_u16(0), |acc, v| vaddq_u16(acc, magnitude(v)));
            let replace = |old, pred| {
                vaddq_u16(
                    vsubq_u16(total, magnitude(old)),
                    magnitude(vsubq_s16(old, pred)),
                )
            };
            let (l, t) = (hadamard_lanes(l), hadamard_lanes(t));
            // The first lane of each half now contains the edge sums.
            let mean = vshrq_n_s16::<3>(vaddq_s16(vaddq_s16(l, t), vdupq_n_s16(4)));
            let mean = vandq_s16(mean, vreinterpretq_s16_u64(vdupq_n_u64(0xffff)));
            let dc = replace(coeff[0], vshlq_n_s16::<4>(mean));
            let vertical = replace(coeff[0], vshlq_n_s16::<2>(t));
            let horizontal = replace(hadamard_lanes(rows[0]), vshlq_n_s16::<2>(l));
            let sums = vpaddq_u16(vpaddq_u16(dc, horizontal), vpaddq_u16(vertical, vertical));
            let least = vminq_u16(
                vminq_u16(sums, vextq_u16::<2>(sums, sums)),
                vextq_u16::<4>(sums, sums),
            );
            // Coefficients of one block share their parity.
            sum += u32::from(vgetq_lane_u16::<0>(least)) / 2;
            sum += u32::from(vgetq_lane_u16::<1>(least)) / 2;
        }
        if sum >= limit {
            return limit;
        }
    }
    sum
}

fn weak_edge(pixels: &mut [u8], stride: usize, vertical: bool, qp: u8, bs: [u8; 4], chroma: bool) {
    // The public entry point checks the footprint, which starts at p3
    // for both planes. The chroma kernel starts at p1.
    if chroma {
        let start = if vertical { 2 } else { 2 * stride };
        chroma_edge(&mut pixels[start..], stride, vertical, [qp; 2], bs);
    } else {
        luma_edge(pixels, stride, vertical, [qp; 2], bs);
    }
}

fn quadrants(src: &super::Luma16, area: Window<'_>) -> [[i32; 2]; 4] {
    std::array::from_fn(|i| {
        let (x, y) = (i % 2 * 8, i / 2 * 8);
        let samples = std::array::from_fn(|j| std::array::from_fn(|k| src[y + 2 * j][x + 2 * k]));
        let tile = Window {
            col: area.col + x,
            row: area.row + y,
            ..area
        };
        sparse_search(samples, tile)
    })
}

fn cross(src: Plane8<'_>, r: Window<'_>) -> [u32; 9] {
    let sums = axial_costs(src, r);
    // Centre, the four half-sample positions, then the quarter samples.
    [0, 2, 5, 8, 11, 1, 4, 7, 10].map(|i| sums[i].into())
}

fn gradient(src: Plane8<'_>, r: Window<'_>) -> [i32; 5] {
    // SAFETY: TABLE requires NEON. All loads use checked slices.
    unsafe { gradient_sums(src, r) }
}

#[target_feature(enable = "neon")]
fn gradient_sums(src: Plane8<'_>, r: Window<'_>) -> [i32; 5] {
    let stride = r.plane.stride;
    let start = r.offset(0, 0);
    let read = |k: usize| read16(&r.plane.data[k..]);
    let mut above = read(start - stride);
    let mut centre = read(start);
    let mut sums = [vdupq_n_s32(0); 5];
    for j in 0..16 {
        let k = start + j * stride;
        let below = read(k + stride);
        let (right, left) = (read(k + 1), read(k - 1));
        let source = read16(&src.data[j * src.stride..]);
        let low = |a, b| vreinterpretq_s16_u16(vsubl_u8(vget_low_u8(a), vget_low_u8(b)));
        let high = |a, b| vreinterpretq_s16_u16(vsubl_high_u8(a, b));
        for [x, y, d] in [
            [low(right, left), low(below, above), low(source, centre)],
            [high(right, left), high(below, above), high(source, centre)],
        ] {
            for (sum, (a, b)) in sums
                .iter_mut()
                .zip([(x, x), (x, y), (y, y), (x, d), (y, d)])
            {
                let half = vmlal_s16(*sum, vget_low_s16(a), vget_low_s16(b));
                *sum = vmlal_high_s16(half, a, b);
            }
        }
        above = centre;
        centre = below;
    }
    sums.map(|v| vaddvq_s32(v))
}

fn horizontal_sads(
    samples: &[(usize, u8); 256],
    data: &[u8],
    first: usize,
    limit: u16,
) -> Option<[[u16; 2]; 16]> {
    // SAFETY: TABLE requires NEON. Every read is checked per sample.
    unsafe { horizontal_rows(samples, data, first, limit) }
}

#[target_feature(enable = "neon")]
fn horizontal_rows(
    samples: &[(usize, u8); 256],
    data: &[u8],
    first: usize,
    limit: u16,
) -> Option<[[u16; 2]; 16]> {
    let reach = first.checked_add(15)?;
    // Lanes 0..16 cover the positive offsets, 16..32 the negative ones.
    // Each sums at most 256 * 255.
    let mut sums = [vdupq_n_u16(0); 4];
    for group in samples.as_chunks::<16>().0 {
        for &(at, sample) in group {
            let left = data.get(at.checked_sub(reach)?..)?.first_chunk::<16>()?;
            let right = data.get(at.checked_add(first)?..)?.first_chunk::<16>()?;
            let value = vdupq_n_u8(sample);
            for (pair, row) in sums.as_chunks_mut::<2>().0.iter_mut().zip([right, left]) {
                let row = read16(row);
                pair[0] = vabal_u8(pair[0], vget_low_u8(value), vget_low_u8(row));
                pair[1] = vabal_high_u8(pair[1], value, row);
            }
        }
        let least = vminq_u16(vminq_u16(sums[0], sums[1]), vminq_u16(sums[2], sums[3]));
        if vminvq_u16(least) >= limit {
            return Some([[limit; 2]; 16]);
        }
    }
    let mut costs = [0u16; 32];
    for (out, v) in costs.as_chunks_mut::<8>().0.iter_mut().zip(sums) {
        // SAFETY: each chunk holds eight lanes.
        unsafe { vst1q_u16(out.as_mut_ptr(), vminq_u16(v, vdupq_n_u16(limit))) }
    }
    // Increasing distance runs backwards through the negative offsets.
    Some(std::array::from_fn(|i| [costs[i], costs[31 - i]]))
}

fn tile_search(samples: [u8; 16], area: Window<'_>, limit: u8) -> [i32; 2] {
    // SAFETY: TABLE requires NEON. All loads use checked slices.
    unsafe { tile_rows(samples, area, limit) }
}

#[target_feature(enable = "neon")]
fn tile_rows(samples: [u8; 16], area: Window<'_>, mut limit: u8) -> [i32; 2] {
    let stride = area.plane.stride;
    let top = area.row.saturating_sub(16);
    let bottom = (area.row + 16).min(area.plane.height - 16);
    let mut best = [0, 0];
    for y in top..=bottom {
        let offset = y * stride + area.col;
        // One byte per horizontal displacement from -16 to 15. Saturation
        // cannot hide an improvement because the bound fits in u8.
        let mut sums = [vdupq_n_u8(0); 2];
        let mut last = 0;
        for (j, line) in samples.as_chunks::<4>().0.iter().enumerate() {
            let row = &area.plane.data[offset + (2 + 4 * j) * stride..][..48];
            for (i, &sample) in line.iter().enumerate() {
                let value = vdupq_n_u8(sample);
                for (k, sum) in sums.iter_mut().enumerate() {
                    let pixels = read16(&row[2 + 4 * i + 16 * k..]);
                    *sum = vqaddq_u8(*sum, vabdq_u8(value, pixels));
                }
                last += u32::from(sample.abs_diff(row[34 + 4 * i]));
            }
        }
        let dy = y as i32 - area.row as i32;
        if vminvq_u8(vminq_u8(sums[0], sums[1])) < limit {
            let mut costs = [0u8; 32];
            for (out, v) in costs.as_chunks_mut::<16>().0.iter_mut().zip(sums) {
                // SAFETY: each chunk holds sixteen lanes.
                unsafe { vst1q_u8(out.as_mut_ptr(), v) }
            }
            for (i, sad) in costs.into_iter().enumerate() {
                if sad < limit {
                    limit = sad;
                    best = [i as i32 - 16, dy];
                }
            }
        }
        if last < u32::from(limit) {
            limit = last as u8;
            best = [16, dy];
        }
        if limit == 0 {
            break;
        }
    }
    best
}

#[test]
fn block_costs_match_scalar() {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return;
    }
    let mut seed = 97u32;
    let mut rand = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 24) as u8
    };
    for round in 0..4096 {
        // Cover flat, saturated and textured blocks.
        let mut next = || match round % 4 {
            0 => rand(),
            1 => 128 + rand() % 4,
            2 => rand() / 128 * 255,
            _ => (round / 16) as u8,
        };
        let mut block = || std::array::from_fn(|_| std::array::from_fn(|_| next()));
        let (a, b): (super::Luma16, super::Luma16) = (block(), block());
        let (left, top) = (&b[3], &b[9]);
        assert_eq!(
            cost_dc(&a, &b),
            super::add_dc(&a, &b, super::cost_mb(&a, &b))
        );
        assert_eq!(sad_mb(&a, &b), super::sad_mb(&a, &b));
        let cost = super::intra_cost(&a, left, top, u32::MAX);
        for limit in [0, cost / 2, cost, cost + 1, u32::MAX] {
            assert_eq!(intra_cost(&a, left, top, limit), cost.min(limit));
        }
        let pixels: [u8; 18 * 18] = std::array::from_fn(|i| b[i / 18 % 16][(i + i / 18) % 16]);
        let plane = |data, stride, side| Plane8 {
            data,
            stride,
            width: side,
            height: side,
        };
        let src = plane(a.as_flattened(), 16, 16);
        let window = plane(&pixels, 18, 18).window([1, 1], 0, 17, 17).unwrap();
        assert_eq!(gradient(src, window), super::gradient(src, window));
    }
}

#[test]
fn weak_edges_match_scalar() {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return;
    }
    let mut seed = 5u32;
    for round in 0..8192u32 {
        let mut rand = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as u8
        };
        let range = [255, 31, 7][round as usize % 3];
        let original: [u8; 20 * 16] = std::array::from_fn(|_| 100 + (rand() & range) % 156);
        let bs = std::array::from_fn(|_| rand() % 4);
        let qp = 16 + rand() % 36;
        for (vertical, chroma) in [(false, false), (false, true), (true, false), (true, true)] {
            let (mut actual, mut expected) = (original, original);
            weak_edge(&mut actual, 20, vertical, qp, bs, chroma);
            super::weak_edge(&mut expected, 20, vertical, qp, bs, chroma);
            assert_eq!(actual, expected, "{vertical} {chroma} {qp} {bs:?}");
        }
    }
}

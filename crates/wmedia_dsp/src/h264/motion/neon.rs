//! AArch64 motion kernels. Validate each load or the complete footprint,
//! including the last row without stride padding.
use super::{Block, Diamond, DspFns, Plane8, Sampling, Window};
use std::arch::aarch64::*;

pub(super) static TABLE: DspFns = DspFns {
    luma: predict,
    chroma,
    predict_mb,
    cost_mb,
    levels,
    weak_luma,
    integer16,
    fractional_sad: sad,
    diamond_costs: Some(diamond_costs),
    bounded_diamond: Some(bounded_diamond),
    sparse_search: Some(sparse_search),
    axial_costs: Some(axial_costs),
};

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

fn bounded_diamond(src: Plane8<'_>, r: Window<'_>, step: usize, limit: u32) -> Diamond {
    assert!(src.width == 16 && src.height == 16);
    assert!(step <= r.col && step <= r.row);
    assert!(r.plane.width - r.col >= 16 + step && r.plane.height - r.row >= 16 + step);
    // SAFETY: dispatched NEON and the same four footprints as diamond_costs.
    unsafe {
        match option_env!("WMEDIA_GTE5").map(str::as_bytes) {
            Some(b"P") => bounded_rows::<true>(src, r, step, limit),
            Some(b"F") => {
                let costs = diamond_rows(src, r, step);
                if costs.iter().all(|&c| u32::from(c) > limit) {
                    Diamond::Rejected
                } else {
                    Diamond::Costs(costs)
                }
            }
            _ => bounded_rows::<false>(src, r, step, limit),
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn bounded_rows<const PAIRS: bool>(
    src: Plane8<'_>,
    r: Window<'_>,
    step: usize,
    limit: u32,
) -> Diamond {
    let vertical = step * r.plane.stride;
    let mut sums = [vdupq_n_u16(0); 4];
    for y in (0..16).step_by(2) {
        let at = r.offset(0, y);
        let offsets = [at - step, at + step, at - vertical, at + vertical];
        // SAFETY: bounded_diamond validated all 16-byte rows, y <= 14.
        let row = unsafe { vld1q_u8(src.data.as_ptr().add(y * src.stride)) };
        for (sum, pos) in sums.iter_mut().zip(offsets) {
            // SAFETY: pos starts a row in a validated 16x16 candidate.
            let other = unsafe { vld1q_u8(r.plane.data.as_ptr().add(pos)) };
            *sum = if PAIRS {
                vabaq_u16(*sum, vpaddlq_u8(row), vpaddlq_u8(other))
            } else {
                vpadalq_u8(*sum, vabdq_u8(row, other))
            };
        }
    }
    // Each horizontal pair satisfies |a+b| <= |a|+|b|. The unvisited
    // odd rows can only increase the SAD. All eight rows fit in 32640.
    let [a, b, c, d] = sums;
    let halves = vpaddq_u16(vpaddq_u16(a, b), vpaddq_u16(c, d));
    let bounds = vpadd_u16(vget_low_u16(halves), vget_high_u16(halves));
    if u32::from(vminv_u16(bounds)) > limit {
        return Diamond::Rejected;
    }
    if PAIRS {
        // SAFETY: identical footprint to the validated original batch.
        return Diamond::Costs(unsafe { diamond_rows(src, r, step) });
    }
    for y in (1..16).step_by(2) {
        let at = r.offset(0, y);
        let offsets = [at - step, at + step, at - vertical, at + vertical];
        // SAFETY: same footprint, including the unpadded final row.
        let row = unsafe { vld1q_u8(src.data.as_ptr().add(y * src.stride)) };
        for (sum, pos) in sums.iter_mut().zip(offsets) {
            // SAFETY: pos starts a row in a validated 16x16 candidate.
            let other = unsafe { vld1q_u8(r.plane.data.as_ptr().add(pos)) };
            *sum = vpadalq_u8(*sum, vabdq_u8(row, other));
        }
    }
    Diamond::Costs(sums.map(|s| vaddvq_u16(s)))
}

fn axial_costs(src: Plane8<'_>, r: Window<'_>) -> [u16; 13] {
    // SAFETY: the table is selected only after checking for NEON.
    unsafe { axial_rows(src, r) }
}

#[target_feature(enable = "neon")]
fn axial_rows(src: Plane8<'_>, r: Window<'_>) -> [u16; 13] {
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
        let target = pick(read16(&src.data[y * src.stride..]));
        let pos = r.offset(0, y);
        let load = |offset| pick(read16(&r.plane.data[offset..]));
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
    let bits = if N == 4 {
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
    // Pairs still fit in i16. Widen before multiplying by 20.
    let a = vaddq_s16(p[0], p[5]);
    let b = vaddq_s16(p[1], p[4]);
    let c = vaddq_s16(p[2], p[3]);
    let filter = |x, y, z| {
        let partial = vmlsl_n_s16(vmovl_s16(x), y, 5);
        vqrshrun_n_s32::<10>(vmlal_n_s16(partial, z, 20))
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
    let taps = |start, step| std::array::from_fn(|i| read16(&r.plane.data[start + i * step..]));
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
    if r.dx != 0 && r.dy != 0 {
        mixed_rows(r, 16, false, store);
    } else {
        let (phase, step) = if r.dx != 0 {
            (r.dx, 1)
        } else {
            (r.dy, r.plane.stride)
        };
        for y in 0..16 {
            store(y, axial_row(r, y, phase, step));
        }
    }
}

fn cost_mb(a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return super::cost_mb(a, b);
    }
    // SAFETY: NEON checked here. All loads use checked array slices.
    unsafe { satd_mb(a, b) }
}

#[target_feature(enable = "neon")]
fn satd_mb(a: &super::Luma16, b: &super::Luma16) -> [u32; 4] {
    let butterfly = |[a, b, c, d]: [int16x8_t; 4]| {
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
    };
    std::array::from_fn(|q| {
        let x = q % 2 * 8;
        let mut total = vdupq_n_u16(0);
        for y in [q / 2 * 8, q / 2 * 8 + 4] {
            let [a, b, c, d] = butterfly(std::array::from_fn(|i| {
                vreinterpretq_s16_u16(vsubl_u8(
                    load::<8>(&a[y + i][x..]),
                    load::<8>(&b[y + i][x..]),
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

fn levels(a: &super::Luma16, b: &super::Luma16, q: super::Quant4, out: &mut [Block; 16]) -> u16 {
    if !std::arch::is_aarch64_feature_detected!("neon") {
        return super::levels(a, b, q, out);
    }
    // SAFETY: checked NEON. Source, predictor and output are fixed-size arrays.
    unsafe { quant_mb(a, b, q, out) }
}

#[target_feature(enable = "neon")]
fn quant_mb(a: &super::Luma16, b: &super::Luma16, q: super::Quant4, out: &mut [Block; 16]) -> u16 {
    let [u, v, w] = q.mul;
    let factors = [(u, v), (v, w)]
        .map(|(a, b)| vreinterpret_s16_s32(vdup_n_s32(i32::from(a) | (i32::from(b) << 16))));
    let shift = vdupq_n_s32(-(q.shift as i32));
    let bias = vdupq_n_s32((1 << q.shift) / 3);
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
    for i in (0..16).step_by(2) {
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
        let coeff = transpose(transform(transpose(rows)));
        let mut any = vdupq_n_s16(0);
        let levels = std::array::from_fn::<_, 4, _>(|j| {
            let c = coeff[j];
            let f = factors[j % 2];
            let mag = vabsq_s16(c);
            let quant = |m| vshlq_s32(vmlal_s16(bias, m, f), shift);
            let abs = vcombine_s16(
                vmovn_s32(quant(vget_low_s16(mag))),
                vmovn_s32(quant(vget_high_s16(mag))),
            );
            any = vorrq_s16(any, abs);
            vbslq_s16(vcltzq_s16(c), vnegq_s16(abs), abs)
        });
        let flags = vreinterpretq_u64_s16(any);
        for (k, nonzero) in [vgetq_lane_u64::<0>(flags), vgetq_lane_u64::<1>(flags)]
            .into_iter()
            .enumerate()
        {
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
        // validates the 16-wide footprints. Both loops keep y below
        // src.height. The loads are unaligned and need no row padding.
        unsafe {
            let a = vld1q_u8(src.data.as_ptr().add(y * src.stride));
            let b = vld1q_u8(r.plane.data.as_ptr().add(r.offset(0, y)));
            vabdq_u8(a, b)
        }
    };
    let mut sums = vdupq_n_u16(0);
    let mut y = 0;
    // Keep the four-row rejection cadence. Independent pairwise sums
    // allow loads and differences for the next two rows to overlap.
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
    let taps = std::array::from_fn(|i| read16(&r.plane.data[start + i * step..]));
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

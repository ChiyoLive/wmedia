//! AArch64 interior kernels. Row loads use checked slices, including for a
//! four-pixel prediction with exactly three more filter samples on its right.
use super::{Block, DspFns, Plane8, Sampling, Window};
use std::arch::aarch64::*;

pub(super) static TABLE: DspFns = DspFns {
    luma: predict,
    chroma,
    fractional_sad: sad,
};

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

fn sad(src: Plane8<'_>, r: Window<'_>, sampling: Sampling, limit: u32) -> u32 {
    if src.width != 16
        || !r.interior(16, src.height)
        || !std::arch::is_aarch64_feature_detected!("neon")
    {
        return super::fractional_sad(src, r, sampling, limit);
    }
    // SAFETY: NEON is available, as checked above.
    unsafe { score(src, r, sampling, limit) }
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
    for y in (0..src.height).step_by(if sparse { 2 } else { 1 }) {
        let input = &src.data[y * src.stride..];
        let left = vabd_u8(load::<8>(input), row::<8>(r, 0, y));
        let right = vabd_u8(load::<8>(&input[8..]), row::<8>(r, 8, y));
        sum += if sparse {
            // Selected columns alternate between even and odd every other row.
            let diff = if y & 2 == 0 {
                vuzp1_u8(left, right)
            } else {
                vuzp2_u8(left, right)
            };
            u32::from(vaddlv_u8(diff))
        } else {
            u32::from(vaddlvq_u8(vcombine_u8(left, right)))
        };
        if sum >= limit {
            return limit;
        }
    }
    sum
}

//! AVX2 prediction, motion costs and quantization. Interpolation follows
//! H.264 §8.4.2.2.1–2. Transform and rounding match the scalar DSP functions.
use super::{Block, DspFns, Luma16, Plane8, Quant4, Sampling, Window};
use std::arch::x86_64::*;

pub(super) static TABLE: DspFns = DspFns {
    chroma,
    levels,
    candidates,
    cost_mb,
    fractional_sad: sad,
    predict_mb,
    ..super::SCALAR
};

fn chroma(r: Window<'_>) -> Block {
    if r.col + 4 == r.plane.width || r.row + 4 == r.plane.height {
        return super::chroma_block(r);
    }
    // SAFETY: TABLE is only returned after AVX2 detection in DspFns::detect.
    unsafe { bilinear(r) }
}

#[target_feature(enable = "avx2")]
fn bilinear(r: Window<'_>) -> Block {
    // The four H.264 weights sum to 64. Even the combined result fits i16.
    let (x, y) = (i32::from(r.dx), i32::from(r.dy));
    let pair = (8 - x) | (x << 8);
    let weights = _mm256_set1_epi32((pair * (8 - y)) | ((pair * y) << 16));
    let row = |j| {
        let src = &r.plane.data[r.offset(0, j)..][..5];
        let a = i32::from_le_bytes(*src.first_chunk().unwrap());
        let b = i32::from_le_bytes(*src.last_chunk().unwrap());
        _mm_unpacklo_epi8(_mm_cvtsi32_si128(a), _mm_cvtsi32_si128(b))
    };
    let pairs = |a, b, c| {
        let top = _mm_unpacklo_epi16(a, b);
        let bottom = _mm_unpacklo_epi16(b, c);
        let pixels = _mm256_set_m128i(bottom, top);
        let sums = _mm256_maddubs_epi16(pixels, weights);
        let full = _mm256_madd_epi16(sums, _mm256_set1_epi16(1));
        _mm256_srli_epi32::<6>(_mm256_add_epi32(full, _mm256_set1_epi32(32)))
    };
    let mid = row(2);
    // SAFETY: two registers hold exactly sixteen i32 samples in row order.
    unsafe {
        std::mem::transmute::<[__m256i; 2], Block>([
            pairs(row(0), row(1), mid),
            pairs(mid, row(3), row(4)),
        ])
    }
}

// Four adjacent 4x4 blocks. Each vector holds one row from all four blocks.
type Stripe = [__m256i; 4];

#[target_feature(enable = "avx2")]
fn residual(a: &Luma16, b: &Luma16, y: usize) -> Stripe {
    std::array::from_fn(|i| {
        _mm256_sub_epi16(
            _mm256_cvtepu8_epi16(load(&a[y + i])),
            _mm256_cvtepu8_epi16(load(&b[y + i])),
        )
    })
}

#[target_feature(enable = "avx2")]
fn transpose([a, b, c, d]: Stripe) -> Stripe {
    let ab = _mm256_unpacklo_epi16(a, b);
    let cd = _mm256_unpacklo_epi16(c, d);
    let ef = _mm256_unpackhi_epi16(a, b);
    let gh = _mm256_unpackhi_epi16(c, d);
    let ac = _mm256_unpacklo_epi32(ab, cd);
    let bd = _mm256_unpackhi_epi32(ab, cd);
    let eg = _mm256_unpacklo_epi32(ef, gh);
    let fh = _mm256_unpackhi_epi32(ef, gh);
    [
        _mm256_unpacklo_epi64(ac, eg),
        _mm256_unpackhi_epi64(ac, eg),
        _mm256_unpacklo_epi64(bd, fh),
        _mm256_unpackhi_epi64(bd, fh),
    ]
}

#[target_feature(enable = "avx2")]
fn hadamard([a, b, c, d]: Stripe) -> Stripe {
    let s = _mm256_add_epi16(a, b);
    let t = _mm256_add_epi16(c, d);
    let u = _mm256_sub_epi16(a, b);
    let v = _mm256_sub_epi16(c, d);
    [
        _mm256_add_epi16(s, t),
        _mm256_add_epi16(u, v),
        _mm256_sub_epi16(s, t),
        _mm256_sub_epi16(u, v),
    ]
}

fn cost_mb(a: &Luma16, b: &Luma16) -> [u32; 4] {
    // SAFETY: TABLE is only reachable after runtime AVX2 detection.
    unsafe { satd(a, b) }
}

#[target_feature(enable = "avx2")]
fn satd(a: &Luma16, b: &Luma16) -> [u32; 4] {
    let mut result = [0; 4];
    for y in [0, 8] {
        // Each 128-bit lane covers one quadrant. Eight absolute coefficients
        // per column sum to at most 8 * (16 * 255) = 32640.
        let mut sums = _mm256_setzero_si256();
        for j in [y, y + 4] {
            let h = hadamard(transpose(hadamard(residual(a, b, j))));
            for v in h {
                sums = _mm256_add_epi16(sums, _mm256_abs_epi16(v));
            }
        }
        let pairs = _mm256_madd_epi16(sums, _mm256_set1_epi16(1));
        let halves = _mm256_add_epi32(pairs, _mm256_srli_si256::<8>(pairs));
        let total = _mm256_add_epi32(halves, _mm256_srli_si256::<4>(halves));
        // All coefficients of each Hadamard block share parity, so its
        // absolute sum is even. Normalize once per quadrant.
        result[y / 4] = _mm256_extract_epi32::<0>(total) as u32 / 2;
        result[y / 4 + 1] = _mm256_extract_epi32::<4>(total) as u32 / 2;
    }
    result
}

#[target_feature(enable = "avx2")]
fn forward([a, b, c, d]: Stripe) -> Stripe {
    let s = _mm256_add_epi16(a, d);
    let t = _mm256_add_epi16(b, c);
    let u = _mm256_sub_epi16(b, c);
    let v = _mm256_sub_epi16(a, d);
    [
        _mm256_add_epi16(s, t),
        _mm256_add_epi16(_mm256_add_epi16(v, v), u),
        _mm256_sub_epi16(s, t),
        _mm256_sub_epi16(v, _mm256_add_epi16(u, u)),
    ]
}

fn levels(src: &Luma16, pred: &Luma16, q: Quant4, out: &mut [Block; 16]) -> u16 {
    // SAFETY: TABLE is only reachable after runtime AVX2 detection.
    unsafe { quantize::<false>(src, pred, q, out) }
}

fn candidates(src: &Luma16, pred: &Luma16, q: Quant4, out: &mut [Block; 16]) -> u16 {
    // SAFETY: TABLE is only reachable after runtime AVX2 detection.
    unsafe { quantize::<true>(src, pred, q, out) }
}

#[target_feature(enable = "avx2")]
fn quantize<const RAW: bool>(src: &Luma16, pred: &Luma16, q: Quant4, out: &mut [Block; 16]) -> u16 {
    let scale = |i: usize| _mm256_set1_epi32(i32::from(q.mul[i]) | (i32::from(q.mul[i + 1]) << 16));
    let weights = [scale(0), scale(1)];
    let shift = _mm_cvtsi32_si128(q.shift as i32);
    let bias = _mm256_set1_epi32((1 << q.shift) / 3);
    let mut mask = 0;
    for y in (0..16).step_by(4) {
        // Forward coefficients fit in i16 (6*6*255). Keep all 32 product
        // bits until after adding the scalar quantizer's one-third bias.
        let coeff = transpose(forward(transpose(forward(residual(src, pred, y)))));
        let [a, b, c, d]: Stripe = std::array::from_fn(|i| {
            let m = weights[i % 2];
            let v = coeff[i];
            let mag = _mm256_abs_epi16(v);
            let lo = _mm256_mullo_epi16(mag, m);
            let hi = _mm256_mulhi_epi16(mag, m);
            let round = |p| _mm256_srl_epi32(_mm256_add_epi32(p, bias), shift);
            let quant = _mm256_packs_epi32(
                round(_mm256_unpacklo_epi16(lo, hi)),
                round(_mm256_unpackhi_epi16(lo, hi)),
            );
            _mm256_sign_epi16(quant, v)
        });
        let any = _mm256_or_si256(_mm256_or_si256(a, b), _mm256_or_si256(c, d));
        let zero = _mm256_movemask_epi8(_mm256_cmpeq_epi16(any, _mm256_setzero_si256())) as u32;
        let [a, b, c, d] = if RAW { coeff } else { [a, b, c, d] };
        for x in 0..4 {
            if (zero >> (8 * x)) & 255 == 255 {
                continue;
            }
            let idx = (y / 8) * 8 + (y / 4 % 2) * 2 + x / 2 * 4 + x % 2;
            mask |= 1 << idx;
            let combine = |u, v| {
                let pair = if x % 2 == 0 {
                    _mm256_unpacklo_epi64(u, v)
                } else {
                    _mm256_unpackhi_epi64(u, v)
                };
                let half = if x < 2 {
                    _mm256_castsi256_si128(pair)
                } else {
                    _mm256_extracti128_si256::<1>(pair)
                };
                _mm256_cvtepi16_epi32(half)
            };
            // SAFETY: two registers contain the block's 16 signed i32 values.
            out[idx] = unsafe {
                std::mem::transmute::<[__m256i; 2], Block>([combine(a, b), combine(c, d)])
            };
        }
    }
    mask
}

#[inline]
fn load(bytes: &[u8]) -> __m128i {
    let row = bytes.first_chunk::<16>().unwrap();
    // SAFETY: the array contains exactly 16 initialized bytes. No alignment required.
    unsafe { _mm_loadu_si128(row.as_ptr().cast()) }
}

#[inline]
fn distance(a: __m128i, b: __m128i) -> u32 {
    // SAFETY: SSE2 is part of the x86-64 baseline. Each partial sum is at most 2040.
    unsafe {
        let d = _mm_sad_epu8(a, b);
        _mm_cvtsi128_si32(_mm_add_epi64(d, _mm_srli_si128::<8>(d))) as u32
    }
}

// The caller supplies exactly two left/top and three right/bottom samples.
// Only border candidates need a stack copy. Never read stride padding.
#[inline]
fn with_border<T>(r: Window<'_>, height: usize, f: impl FnOnce(&[u8], usize) -> T) -> T {
    let p = r.plane;
    if r.interior(16, height) {
        return f(&p.data[(r.row - 2) * p.stride + r.col - 2..], p.stride);
    }
    let mut buf = [0; 21 * 21];
    let left = 2usize.saturating_sub(r.col);
    let first = r.col.saturating_sub(2);
    let end = (r.col + 19).min(p.width);
    let rows = &mut buf.as_chunks_mut::<21>().0[..height + 5];
    for (i, dst) in rows.iter_mut().enumerate() {
        let y = (r.row + i).saturating_sub(2).min(p.height - 1);
        let row = &p.data[y * p.stride + first..y * p.stride + end];
        dst[..left].fill(row[0]);
        dst[left..left + row.len()].copy_from_slice(row);
        dst[left + row.len()..].fill(row[row.len() - 1]);
    }
    f(&buf, 21)
}

#[target_feature(enable = "avx2")]
fn six([a, b, c, d, e, f]: [__m256i; 6]) -> __m256i {
    let inner = _mm256_add_epi16(c, d);
    let outer = _mm256_add_epi16(a, f);
    let t = _mm256_sub_epi16(_mm256_slli_epi16::<2>(inner), _mm256_add_epi16(b, e));
    _mm256_add_epi16(outer, _mm256_mullo_epi16(t, _mm256_set1_epi16(5)))
}

#[target_feature(enable = "avx2")]
fn bytes(v: __m256i) -> __m128i {
    _mm_packus_epi16(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v))
}

#[target_feature(enable = "avx2")]
fn half(raw: __m256i) -> __m128i {
    bytes(_mm256_srai_epi16::<5>(_mm256_add_epi16(
        raw,
        _mm256_set1_epi16(16),
    )))
}

#[target_feature(enable = "avx2")]
fn diagonal([a, b, c, d, e, f]: [__m256i; 6]) -> __m128i {
    // First pass is in [-2550,10710]. Pair sums fit i16, products need i32.
    let outer = _mm256_add_epi16(a, f);
    let mid = _mm256_add_epi16(b, e);
    let inner = _mm256_add_epi16(c, d);
    let finish = |ab, cd| {
        let x = _mm256_madd_epi16(ab, _mm256_set1_epi32((-5 << 16) | 1));
        let y = _mm256_madd_epi16(cd, _mm256_set1_epi32((512 << 16) | 20));
        _mm256_srai_epi32::<10>(_mm256_add_epi32(x, y))
    };
    let one = _mm256_set1_epi16(1);
    let lo = finish(
        _mm256_unpacklo_epi16(outer, mid),
        _mm256_unpacklo_epi16(inner, one),
    );
    let hi = finish(
        _mm256_unpackhi_epi16(outer, mid),
        _mm256_unpackhi_epi16(inner, one),
    );
    bytes(_mm256_packs_epi32(lo, hi))
}

#[target_feature(enable = "avx2")]
fn predict(data: &[u8], stride: usize, dx: u8, dy: u8) -> __m128i {
    let x = 2 + usize::from(dx == 3);
    let y = 2 + usize::from(dy == 3);
    let sample = |i, j| load(&data[j * stride + i..]);
    let wide = |i, j| _mm256_cvtepu8_epi16(sample(i, j));
    let horizontal = |j| six(std::array::from_fn(|i| wide(i, j)));
    let vertical = || half(six(std::array::from_fn(|j| wide(x, j))));
    let h = || half(horizontal(y));
    let d = || diagonal(std::array::from_fn(horizontal));
    match (dx, dy) {
        (0, 0) => sample(x, y),
        (2, 0) => h(),
        (0, 2) => vertical(),
        (2, 2) => d(),
        (_, 0) => _mm_avg_epu8(h(), sample(x, y)),
        (0, _) => _mm_avg_epu8(vertical(), sample(x, y)),
        (2, _) => _mm_avg_epu8(d(), h()),
        (_, 2) => _mm_avg_epu8(d(), vertical()),
        _ => _mm_avg_epu8(h(), vertical()),
    }
}

fn predict_mb(r: Window<'_>, dst: &mut Luma16) {
    if !std::is_x86_feature_detected!("avx2") {
        return super::predict_mb(r, dst);
    }
    with_border(r, 16, |data, stride| {
        for (y, line) in dst.iter_mut().enumerate() {
            // SAFETY: AVX2 detected above, line is a full writable 16-byte row.
            unsafe {
                let v = predict(&data[y * stride..], stride, r.dx, r.dy);
                _mm_storeu_si128(line.as_mut_ptr().cast(), v);
            }
        }
    });
}

fn sad(src: Plane8<'_>, r: Window<'_>, sampling: Sampling, limit: u32) -> u32 {
    if src.width != 16 || !std::is_x86_feature_detected!("avx2") {
        return super::fractional_sad(src, r, sampling, limit);
    }
    with_border(r, src.height, |data, stride| {
        // SAFETY: this entry point checks AVX2 before invoking the kernel.
        unsafe { score(data, stride, src, r.dx, r.dy, sampling, limit) }
    })
}

#[target_feature(enable = "avx2")]
fn score(
    data: &[u8],
    stride: usize,
    src: Plane8<'_>,
    dx: u8,
    dy: u8,
    sampling: Sampling,
    limit: u32,
) -> u32 {
    let mut total = 0;
    let step = if sampling == Sampling::Full { 1 } else { 2 };
    for y in (0..src.height).step_by(step) {
        let a = load(&src.data[y * src.stride..]);
        let b = predict(&data[y * stride..], stride, dx, dy);
        let mask = if step == 1 {
            -1
        } else if y & 2 == 0 {
            255
        } else {
            -256
        };
        // Set skipped pixels equal before computing the two partial sums.
        total += distance(a, _mm_blendv_epi8(a, b, _mm_set1_epi16(mask)));
        if total >= limit {
            return limit;
        }
    }
    total
}

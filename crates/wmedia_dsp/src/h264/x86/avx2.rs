//! AVX2 prediction, motion costs and quantization. Interpolation follows
//! H.264 §8.4.2.2.1–2. Transform and rounding match the scalar DSP functions.
use super::{Block, Chroma8, DspFns, Luma16, Pixels8, Plane8, Quant4, Sampling, Window};
use std::arch::x86_64::*;

pub(super) static TABLE: DspFns = DspFns {
    // SAFETY: runtime AVX2 dispatch with complete 4x4 blocks.
    intra4_sad: Some(|s, t, l, c, p, w| unsafe { intra4::<false>(s, t, l, c, p, w) }),
    intra4_satd: Some(|s, t, l, c, p, w| unsafe { intra4::<true>(s, t, l, c, p, w) }),
    // SAFETY: dispatch checks AVX2 and all edges are fixed-size arrays.
    intra8_angles: Some(|s, t, l, c, p, w| unsafe { intra8_angles(s, t, l, c, p, w) }),
    gradient: |src, r| {
        // SAFETY: runtime AVX2 dispatch and a validated one-pixel halo.
        unsafe { gradient(src, r) }
    },
    // SAFETY: runtime AVX2 dispatch and two complete 16×16 inputs.
    gradients: |src, pred, sparse| unsafe { gradient_products(src, pred, sparse) },
    luma8: Some(predict8),
    // SAFETY: runtime AVX2 dispatch and a validated quadrant of a 16×16 array.
    luma8_variance: |src, q| unsafe { variance8(src, q) },
    quadrant_variance: |src| {
        if src.width != 16 || src.height != 16 {
            return super::quadrant_variance(src);
        }
        // SAFETY: runtime dispatch requires AVX2. Every row has 16 visible bytes.
        unsafe { quadrant_variance(src) }
    },
    quadrant_moments: |a, b| {
        if a.width != 16 || a.height != 16 {
            return super::quadrant_moments(a, b);
        }
        // SAFETY: dispatch requires AVX2. Both views have the same validated extent.
        unsafe { quadrant_moments(a, b) }
    },
    variance: |src| {
        if src.width != 16 || src.height != 16 {
            return super::variance(src);
        }
        // SAFETY: runtime detection checks AVX2 and luma_variance checks the extent.
        unsafe { variance16(src) }
    },
    // SAFETY: DspFns::detect checks AVX2 before exposing TABLE.
    forward_block: |b| unsafe { transform8::<false>(b) },
    inverse8: |b| unsafe { transform8::<true>(b) },
    chroma_mb: Some(|r| {
        // SAFETY: dispatch requires AVX2 and chroma_pixels validates the 9×9 footprint.
        unsafe { bilinear8(r) }
    }),
    // SAFETY: runtime AVX2 dispatch, with validated quadrants and squares.
    forward8: |src, pred, q| unsafe { forward8(src, pred, q) },
    inverse8_add: |pred, q, scaled| unsafe { inverse8_add(pred, q, scaled) },
    block_error: Some(|a, b, dst, limit| unsafe {
        if a.width == 16 {
            block_error::<16>(a, b, dst, limit)
        } else {
            block_error::<8>(a, b, dst, limit)
        }
    }),
    luma_edge: |pixels, stride, vertical, at, bs| {
        if bs == [4; 4] {
            // SAFETY: AVX2 dispatch and a validated p3..q3 footprint.
            unsafe { strong_edge(pixels, stride, vertical, at) }
        } else {
            // SAFETY: TABLE requires AVX2 and luma_edge validates the whole p3..q3 footprint.
            unsafe { edge(pixels, stride, vertical, at, bs) }
        }
    },
    // SAFETY: AVX2 dispatch, with a validated p1..q1 footprint.
    chroma_edge: |p, s, v, at, bs| unsafe { chroma_edge(p, s, v, at, bs) },
    chroma,
    intra16_levels: |src, pred, q, out| {
        let mut dc = [0; 16];
        // SAFETY: dispatch requires AVX2 and both luma inputs are full macroblocks.
        let mask = unsafe { quantize::<false>(src, pred, q, out, Some(&mut dc)) };
        (dc, mask)
    },
    chroma_levels: |src, pred, q, out| {
        // SAFETY: DspFns::detect checks AVX2 before exposing TABLE.
        unsafe { chroma_levels::<false>(src, pred, q, out) }
    },
    chroma_candidates: |src, pred, q, out| {
        // SAFETY: same dispatch and buffer sizes as chroma_levels.
        unsafe { chroma_levels::<true>(src, pred, q, out) }
    },
    levels,
    candidates,
    cost_mb,
    // SAFETY: runtime AVX2 dispatch with a full luma block.
    spatial_cost: Some(|a| unsafe { satd::<false, true>(a, a) }.into_iter().sum()),
    // SAFETY: TABLE requires AVX2. Each input has a fixed, complete extent.
    sad_mb: |a, b| unsafe { sad_mb(a, b) },
    rms_mb: |a, b| unsafe { rms_mb(a, b) },
    satd8: |a, b| unsafe { satd8(a, b) },
    intra8_satd: |src, top, left, dc| unsafe { intra8_satd(src, top, left, dc) },
    cost_dc: |a, b| {
        // SAFETY: TABLE is only reachable after runtime AVX2 detection.
        unsafe { satd::<true, false>(a, b) }
    },
    intra_cost: |src, left, top, limit| {
        // SAFETY: DspFns::detect checks AVX2 before exposing TABLE.
        unsafe { intra_cost(src, left, top) }.min(limit)
    },
    weak_edge: |pixels, stride, vertical, qp, bs, chroma| {
        // SAFETY: the public entry point checks the complete footprint.
        // This table is selected only after runtime AVX2 detection.
        unsafe {
            if chroma {
                // The legacy weak_edge API starts at p3 for both planes.
                let start = if vertical { 2 } else { 2 * stride };
                chroma_edge(&mut pixels[start..], stride, vertical, [qp; 2], bs);
            } else {
                edge(pixels, stride, vertical, [qp; 2], bs);
            }
        }
    },
    weak_luma,
    horizontal_sads: Some(|samples, data, first, limit| {
        // SAFETY: runtime AVX2 dispatch. Both reads are checked per sample.
        unsafe { horizontal_sads(samples, data, first, limit) }
    }),
    tile_search: Some(|samples, area, limit| {
        // SAFETY: runtime AVX2 detection and a validated 48×16 horizontal strip.
        unsafe { tile_search(samples, area, limit) }
    }),
    diamond_costs: Some(|src, area, step| {
        // SAFETY: runtime AVX2 dispatch and verified source and search area.
        unsafe { diamond(src, area, step) }.map(|v| v as u16)
    }),
    quadrants: Some(|src, area| {
        // SAFETY: runtime dispatch checks AVX2 and quadrant_search checks
        // the complete 30×30 reference footprint.
        unsafe { quadrants(src, area) }
    }),
    cross: Some(|src, r| {
        // SAFETY: DspFns::detect checks AVX2 before exposing TABLE.
        unsafe { cross::<9>(src, r) }
    }),
    axial_costs: Some(|src, r| {
        // SAFETY: same runtime detection and three-pixel halo as cross.
        let sums = unsafe { cross::<13>(src, r) };
        // Each SAD covers 64 pixels and is at most 16320.
        [0, 5, 1, 9, 6, 2, 10, 7, 3, 11, 8, 4, 12].map(|i| sums[i] as u16)
    }),
    integer16,
    fractional_sad: sad,
    luma_cross: Some(luma_cross),
    predict_mb,
    ..super::PORTABLE
};

#[inline]
#[target_feature(enable = "avx2")]
fn satd4(src: __m128i, pred: __m128i) -> u32 {
    // Two horizontal and two vertical Hadamard stages. The last
    // pair needs only max(|a|, |b|) = (|a+b| + |a-b|) / 2.
    let d = _mm256_sub_epi16(_mm256_cvtepu8_epi16(src), _mm256_cvtepu8_epi16(pred));
    let mut a = _mm256_castsi256_si128(d);
    let mut b = _mm256_extracti128_si256::<1>(d);
    for _ in 0..3 {
        (a, b) = (_mm_hadd_epi16(a, b), _mm_hsub_epi16(a, b));
    }
    // Each even word holds the pair maximum. Ignore odd words in the sum.
    let pair_max = |v| {
        let v = _mm_abs_epi16(v);
        _mm_max_epi16(v, _mm_srli_epi32::<16>(v))
    };
    let v = _mm_add_epi16(pair_max(a), pair_max(b));
    let sum = _mm_madd_epi16(v, _mm_set1_epi32(1));
    let sum = _mm_add_epi32(sum, _mm_srli_si128::<8>(sum));
    _mm_cvtsi128_si32(_mm_add_epi32(sum, _mm_srli_si128::<4>(sum))) as u32
}

#[test]
fn packed_satd4_matches_scalar_cost() {
    if !std::arch::is_x86_feature_detected!("avx2") {
        return;
    }
    let check = |a: [u8; 16], b: [u8; 16]| {
        let diff = std::array::from_fn(|i| i32::from(a[i]) - i32::from(b[i]));
        // SAFETY: feature checked above. The two arrays have 16 bytes each.
        let cost = unsafe { satd4(load(&a), load(&b)) };
        assert_eq!(cost, super::super::satd(diff));
    };
    super::check_satd4(check);
}

#[target_feature(enable = "avx2")]
fn intra4<const SATD: bool>(
    src: &[u8; 16],
    top: [u8; 8],
    left: [u8; 4],
    corner: u8,
    predicted: u8,
    penalty: u32,
) -> (u8, [u8; 16]) {
    let pixels = load(src);
    let cost = |mode, block| {
        let distortion = if SATD {
            satd4(pixels, block)
        } else {
            distance(pixels, block)
        };
        distortion.saturating_add(if mode == predicted { 0 } else { penalty })
    };
    let [a, b, c, d, e, f, g, h] = top;
    let [i, j, k, l] = left;
    let edge = load(&[l, l, l, k, j, i, corner, a, b, c, d, e, f, g, h, h]);
    let sum = [a, b, c, d, i, j, k, l]
        .into_iter()
        .map(u16::from)
        .sum::<u16>();
    let mut best = _mm_set1_epi8(((sum + 4) >> 3) as i8);
    let mut score = cost(2, best);
    let mut mode = 2;
    for (m, indices) in super::INTRA4_AXES {
        let block = _mm_shuffle_epi8(edge, load(&indices));
        let s = cost(m, block);
        if s < score {
            (mode, best, score) = (m, block, s);
        }
    }
    if score > penalty.saturating_mul(2) {
        let prev = _mm_slli_si128::<1>(edge);
        let next = _mm_srli_si128::<1>(edge);
        // Round the outer pair down and the final average up.
        let odd = _mm_and_si128(_mm_xor_si128(prev, next), _mm_set1_epi8(1));
        let smooth = _mm_avg_epu8(edge, _mm_sub_epi8(_mm_avg_epu8(prev, next), odd));
        let half = _mm_avg_epu8(edge, next);
        for (m, indices) in super::INTRA4_ANGLES {
            let idx = load(&indices);
            let block = _mm_blendv_epi8(
                _mm_shuffle_epi8(smooth, idx),
                _mm_shuffle_epi8(half, idx),
                _mm_cmpgt_epi8(idx, _mm_set1_epi8(15)),
            );
            let s = cost(m, block);
            if s < score {
                (mode, best, score) = (m, block, s);
            }
        }
    }
    // SAFETY: the register contains all 16 predicted pixels in raster order.
    (mode, unsafe {
        std::mem::transmute::<__m128i, [u8; 16]>(best)
    })
}

type Rows8 = [__m256i; 8];

// Interleave 32-bit cells, pairs and finally the two 128-bit halves.
#[target_feature(enable = "avx2")]
fn transpose8([a, b, c, d, e, f, g, h]: Rows8) -> Rows8 {
    let four = |a, b, c, d| {
        let ab = _mm256_unpacklo_epi32(a, b);
        let cd = _mm256_unpacklo_epi32(c, d);
        let ab_hi = _mm256_unpackhi_epi32(a, b);
        let cd_hi = _mm256_unpackhi_epi32(c, d);
        [
            _mm256_unpacklo_epi64(ab, cd),
            _mm256_unpackhi_epi64(ab, cd),
            _mm256_unpacklo_epi64(ab_hi, cd_hi),
            _mm256_unpackhi_epi64(ab_hi, cd_hi),
        ]
    };
    let top = four(a, b, c, d);
    let bottom = four(e, f, g, h);
    std::array::from_fn(|i| {
        if i < 4 {
            _mm256_permute2x128_si256::<0x20>(top[i], bottom[i])
        } else {
            _mm256_permute2x128_si256::<0x31>(top[i - 4], bottom[i - 4])
        }
    })
}

#[target_feature(enable = "avx2")]
fn pass8<const INVERSE: bool>([a, b, c, d, e, f, g, h]: Rows8) -> Rows8 {
    let add = _mm256_add_epi32;
    let sub = _mm256_sub_epi32;
    let half = _mm256_srai_epi32::<1>;
    let quarter = _mm256_srai_epi32::<2>;
    let extra = |v| add(v, half(v));
    if INVERSE {
        let (s, t, u, v) = (add(a, e), sub(a, e), sub(half(c), g), add(c, half(g)));
        let (p, q, r, l) = (add(s, v), add(t, u), sub(t, u), sub(s, v));
        let m = sub(sub(f, d), extra(h));
        let n = sub(add(b, h), extra(d));
        let o = add(sub(h, b), extra(f));
        let k = add(add(d, f), extra(b));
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
    } else {
        let (s, t, u, v) = (add(a, h), add(b, g), add(c, f), add(d, e));
        let (p, q, r, l) = (add(s, v), add(t, u), sub(s, v), sub(t, u));
        let (a, b, c, d) = (sub(a, h), sub(b, g), sub(c, f), sub(d, e));
        let m = add(add(b, c), extra(a));
        let n = sub(sub(a, d), extra(c));
        let o = sub(add(a, d), extra(b));
        let k = add(sub(b, c), extra(d));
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
    }
}

#[target_feature(enable = "avx2")]
fn transform8<const INVERSE: bool>(block: [i32; 64]) -> [i32; 64] {
    // SAFETY: both representations contain exactly 64 contiguous i32
    // lanes. Keep the scalar horizontal-first order for signed shifts.
    let rows = unsafe { std::mem::transmute::<[i32; 64], Rows8>(block) };
    let horizontal = pass8::<INVERSE>(transpose8(rows));
    let vertical = pass8::<INVERSE>(transpose8(horizontal));
    // SAFETY: the output lanes are back in raster order.
    unsafe { std::mem::transmute::<Rows8, [i32; 64]>(vertical) }
}

// Widen a complete quadrant row at once. Keep signed 32-bit lanes
// through both passes, including the inverse rounding and prediction.
#[target_feature(enable = "avx2")]
fn widen8(row: &[u8; 8]) -> __m256i {
    _mm256_cvtepu8_epi32(_mm_cvtsi64_si128(i64::from_le_bytes(*row)))
}

#[target_feature(enable = "avx2")]
fn forward8(src: &Luma16, pred: &Luma16, q: usize) -> [i32; 64] {
    let rows: Rows8 = std::array::from_fn(|j| {
        let row = |a: &Luma16| widen8(&a[q / 2 * 8 + j].as_chunks::<8>().0[q % 2]);
        _mm256_sub_epi32(row(src), row(pred))
    });
    // SAFETY: eight vectors hold 64 contiguous i32 residuals in raster order.
    transform8::<false>(unsafe { std::mem::transmute::<Rows8, [i32; 64]>(rows) })
}

#[target_feature(enable = "avx2")]
fn inverse8_add(pred: &mut Luma16, q: usize, scaled: &[i32; 64]) {
    let block = transform8::<true>(*scaled);
    for (j, row) in block.as_chunks::<8>().0.iter().enumerate() {
        let dst = &mut pred[q / 2 * 8 + j].as_chunks_mut::<8>().0[q % 2];
        // SAFETY: each row contains exactly eight i32 lanes.
        let v = unsafe { std::mem::transmute::<[i32; 8], __m256i>(*row) };
        let residual = _mm256_srai_epi32::<6>(_mm256_add_epi32(v, _mm256_set1_epi32(32)));
        let sum = _mm256_add_epi32(widen8(dst), residual);
        let words = _mm_packs_epi32(
            _mm256_castsi256_si128(sum),
            _mm256_extracti128_si256::<1>(sum),
        );
        *dst = _mm_cvtsi128_si64(_mm_packus_epi16(words, words)).to_le_bytes();
    }
}

// Transpose eight rows of four chroma or eight luma samples. Each result holds two adjacent columns.
#[inline]
#[target_feature(enable = "avx2")]
fn columns<const CHROMA: bool>(pixels: &[u8], stride: usize) -> [__m128i; 4] {
    let width = if CHROMA { 4 } else { 8 };
    let len = stride
        .checked_mul(7)
        .and_then(|n| n.checked_add(width))
        .unwrap();
    let ptr = pixels[..len].as_ptr();
    let row = |j: usize| {
        // SAFETY: the four pairs below read rows 0..=7. The slice includes
        // four chroma bytes or eight luma bytes on the last row too.
        unsafe {
            let p = ptr.add(j * stride);
            if CHROMA {
                _mm_cvtsi32_si128(p.cast::<i32>().read_unaligned())
            } else {
                _mm_cvtsi64_si128(p.cast::<i64>().read_unaligned())
            }
        }
    };
    let pair = |j| _mm_unpacklo_epi8(row(j), row(j + 1));
    let [a, b, c, d] = [0, 2, 4, 6].map(pair);
    let lo = _mm_unpacklo_epi16(a, b);
    let hi = _mm_unpackhi_epi16(a, b);
    let lo2 = _mm_unpacklo_epi16(c, d);
    let hi2 = _mm_unpackhi_epi16(c, d);
    [
        _mm_unpacklo_epi32(lo, lo2),
        _mm_unpackhi_epi32(lo, lo2),
        _mm_unpacklo_epi32(hi, hi2),
        _mm_unpackhi_epi32(hi, hi2),
    ]
}

#[inline]
#[target_feature(enable = "avx2")]
fn edge_samples<const N: usize>(pixels: &[u8], stride: usize, vertical: bool) -> [__m256i; N] {
    // Weak edges need only p2..q2. A strong edge also uses p3 and q3.
    let first = (8 - N) / 2;
    if vertical {
        let top = columns::<false>(pixels, stride);
        let bottom = columns::<false>(&pixels[8 * stride..], stride);
        std::array::from_fn(|i| {
            let i = i + first;
            let j = i / 2;
            let join = if i % 2 == 1 {
                _mm_unpackhi_epi64(top[j], bottom[j])
            } else {
                _mm_unpacklo_epi64(top[j], bottom[j])
            };
            _mm256_cvtepu8_epi16(join)
        })
    } else {
        std::array::from_fn(|i| _mm256_cvtepu8_epi16(load(&pixels[(first + i) * stride..])))
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn store_columns<const CHROMA: bool>(pixels: &mut [u8], stride: usize, [a, b, c, d]: [__m128i; 4]) {
    // Four adjacent output bytes per row, including unchanged p1/q1
    // for chroma. Never read or write across the validated footprint.
    let last = if CHROMA { 7 } else { 15 };
    let len = stride
        .checked_mul(last)
        .and_then(|n| n.checked_add(4))
        .unwrap();
    let ptr = pixels[..len].as_mut_ptr();
    let store = |j: usize, v: __m128i| {
        let put = |k: usize, bits: i32| {
            // SAFETY: k <= 3, j <= last - 3. All four output bytes on
            // every row are in the validated exclusive slice.
            unsafe {
                ptr.add((j + k) * stride)
                    .cast::<i32>()
                    .write_unaligned(bits)
            };
        };
        put(0, _mm_cvtsi128_si32(v));
        put(1, _mm_extract_epi32::<1>(v));
        put(2, _mm_extract_epi32::<2>(v));
        put(3, _mm_extract_epi32::<3>(v));
    };
    let ab = _mm_unpacklo_epi8(a, b);
    let cd = _mm_unpacklo_epi8(c, d);
    store(0, _mm_unpacklo_epi16(ab, cd));
    store(4, _mm_unpackhi_epi16(ab, cd));
    if !CHROMA {
        let ab = _mm_unpackhi_epi8(a, b);
        let cd = _mm_unpackhi_epi8(c, d);
        store(8, _mm_unpacklo_epi16(ab, cd));
        store(12, _mm_unpackhi_epi16(ab, cd));
    }
}

// Index limits by indexA and strength, with -1 for an unfiltered segment.
const TC: [[u8; 4]; 36] = {
    let mut rows = [[0; 4]; 36];
    let mut i = 0;
    while i < rows.len() {
        let limits = &super::super::LIMITS;
        rows[i] = [
            255,
            limits[2][i] as u8,
            limits[3][i] as u8,
            limits[4][i] as u8,
        ];
        i += 1;
    }
    rows
};

// Eight 4:2:0 lines occupy exactly one 128-bit register. Strength zero
// has a zero correction limit, including when its neighbours are enabled.
#[target_feature(enable = "avx2")]
fn chroma_edge(pixels: &mut [u8], stride: usize, vertical: bool, at: [u8; 2], bs: [u8; 4]) {
    let taps = if vertical {
        let [a, b, _, _] = columns::<true>(pixels, stride);
        [a, _mm_srli_si128::<8>(a), b, _mm_srli_si128::<8>(b)]
    } else {
        [0, 1, 2, 3].map(|i| {
            _mm_cvtsi64_si128(i64::from_le_bytes(
                *pixels[i * stride..].first_chunk().unwrap(),
            ))
        })
    };
    let [p1, p, q, q1] = taps.map(|a| _mm_cvtepu8_epi16(a));
    let [alpha, beta] = super::super::thresholds(at).map(|v| _mm_set1_epi16(v as i16));
    let diff = |a, b| _mm_abs_epi16(_mm_sub_epi16(a, b));
    let enable = _mm_and_si128(
        _mm_cmpgt_epi16(alpha, diff(p, q)),
        _mm_cmpgt_epi16(beta, _mm_max_epi16(diff(p1, p), diff(q1, q))),
    );
    let add = _mm_add_epi16;
    let sub = _mm_sub_epi16;
    let (left, right) = if bs == [4; 4] {
        let side = |a1, a, b1| {
            let sum = add(add(a1, a1), add(a, b1));
            let v = _mm_srli_epi16::<2>(add(sum, _mm_set1_epi16(2)));
            _mm_blendv_epi8(a, v, enable)
        };
        (side(p1, p, q1), side(q1, q, p1))
    } else {
        let table = _mm_cvtsi32_si128(i32::from_le_bytes(TC[usize::from(at[0] - 16)]));
        let strength = _mm_cvtsi32_si128(i32::from_le_bytes(bs));
        let v = _mm_shuffle_epi8(table, strength);
        let tc = add(
            _mm_cvtepi8_epi16(_mm_unpacklo_epi8(v, v)),
            _mm_set1_epi16(1),
        );
        let tc = _mm_and_si128(enable, tc);
        let d = add(
            _mm_slli_epi16::<2>(sub(q, p)),
            add(sub(p1, q1), _mm_set1_epi16(4)),
        );
        let delta = _mm_max_epi16(
            sub(_mm_setzero_si128(), tc),
            _mm_min_epi16(_mm_srai_epi16::<3>(d), tc),
        );
        (add(p, delta), sub(q, delta))
    };
    let pair = _mm_packus_epi16(left, right);
    if vertical {
        store_columns::<true>(
            pixels,
            stride,
            [taps[0], pair, _mm_srli_si128::<8>(pair), taps[3]],
        );
    } else {
        pixels[stride..][..8].copy_from_slice(&_mm_cvtsi128_si64(pair).to_le_bytes());
        pixels[2 * stride..][..8].copy_from_slice(&_mm_extract_epi64::<1>(pair).to_le_bytes());
    }
}

// Strength four may update three samples on either side independently.
// Test both sides against the original pixels before writing either one.
#[target_feature(enable = "avx2")]
fn strong_edge(pixels: &mut [u8], stride: usize, vertical: bool, at: [u8; 2]) {
    let [p3, p2, p1, p, q, q1, q2, q3] = edge_samples(pixels, stride, vertical);
    let [alpha, beta] = super::super::thresholds(at).map(|v| v as i16);
    let beta = _mm256_set1_epi16(beta);
    let diff = |a, b| _mm256_abs_epi16(_mm256_sub_epi16(a, b));
    let boundary = diff(p, q);
    let enable = _mm256_and_si256(
        _mm256_cmpgt_epi16(_mm256_set1_epi16(alpha), boundary),
        _mm256_cmpgt_epi16(beta, _mm256_max_epi16(diff(p1, p), diff(q1, q))),
    );
    if _mm256_testz_si256(enable, enable) != 0 {
        return;
    }
    let close = _mm256_cmpgt_epi16(_mm256_set1_epi16((alpha >> 2) + 2), boundary);
    let add = |a, b| _mm256_add_epi16(a, b);
    let twice = |a| add(a, a);
    let quarter = |a| _mm256_srli_epi16::<2>(add(a, _mm256_set1_epi16(2)));
    let eighth = |a| _mm256_srli_epi16::<3>(add(a, _mm256_set1_epi16(4)));
    let side = |a3, a2, a1, a, b1| {
        let narrow = quarter(add(twice(a1), add(a, b1)));
        let wide = _mm256_and_si256(close, _mm256_cmpgt_epi16(beta, diff(a2, a)));
        let inner = add(a1, add(p, q));
        let centre = eighth(add(add(a2, b1), twice(inner)));
        let first = quarter(add(a2, inner));
        let second = eighth(add(twice(add(a3, a2)), add(a2, inner)));
        let mask = _mm256_and_si256(enable, wide);
        [
            bytes(_mm256_blendv_epi8(a2, second, mask)),
            bytes(_mm256_blendv_epi8(a1, first, mask)),
            bytes(_mm256_blendv_epi8(
                a,
                _mm256_blendv_epi8(narrow, centre, wide),
                enable,
            )),
        ]
    };
    let ([p2, p1, p], [q2, q1, q]) = (side(p3, p2, p1, p, q1), side(q3, q2, q1, q, p1));
    if vertical {
        store_columns::<false>(pixels, stride, [bytes(p3), p2, p1, p]);
        store_columns::<false>(&mut pixels[4..], stride, [q, q1, q2, bytes(q3)]);
    } else {
        for (i, v) in [p2, p1, p, q, q1, q2].into_iter().enumerate() {
            // SAFETY: a packed row holds exactly 16 bytes.
            pixels[(i + 1) * stride..][..16]
                .copy_from_slice(&unsafe { std::mem::transmute::<__m128i, [u8; 16]>(v) });
        }
    }
}

#[target_feature(enable = "avx2")]
fn edge(pixels: &mut [u8], stride: usize, vertical: bool, at: [u8; 2], bs: [u8; 4]) {
    let [p2, p1, p, q, q1, q2] = edge_samples(pixels, stride, vertical);
    let [alpha, beta] = super::super::thresholds(at).map(|v| v as i16);
    let index = usize::from(at[0] - 16);
    let table = _mm_cvtsi32_si128(i32::from_le_bytes(TC[index]));
    let strengths = _mm_cvtsi32_si128(i32::from_le_bytes(bs));
    let repeat = _mm_setr_epi8(0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3);
    let tc0 = _mm256_cvtepi8_epi16(_mm_shuffle_epi8(table, _mm_shuffle_epi8(strengths, repeat)));
    let beta = _mm256_set1_epi16(beta);
    let zero = _mm256_setzero_si256();
    let diff = |a, b| _mm256_abs_epi16(_mm256_sub_epi16(a, b));
    let enable = _mm256_andnot_si256(
        _mm256_cmpgt_epi16(zero, tc0),
        _mm256_and_si256(
            _mm256_cmpgt_epi16(_mm256_set1_epi16(alpha), diff(p, q)),
            _mm256_cmpgt_epi16(beta, _mm256_max_epi16(diff(p1, p), diff(q1, q))),
        ),
    );
    if _mm256_testz_si256(enable, enable) != 0 {
        return;
    }
    let ap = _mm256_cmpgt_epi16(beta, diff(p2, p));
    let aq = _mm256_cmpgt_epi16(beta, diff(q2, q));
    let tc = _mm256_sub_epi16(tc0, _mm256_add_epi16(ap, aq));
    let clip = |v, t| {
        _mm256_and_si256(
            enable,
            _mm256_max_epi16(_mm256_sub_epi16(zero, t), _mm256_min_epi16(v, t)),
        )
    };
    let delta = _mm256_add_epi16(
        _mm256_slli_epi16::<2>(_mm256_sub_epi16(q, p)),
        _mm256_add_epi16(_mm256_sub_epi16(p1, q1), _mm256_set1_epi16(4)),
    );
    let delta = clip(_mm256_srai_epi16::<3>(delta), tc);
    let avg = _mm256_avg_epu16(p, q);
    let outer = |a, b, mask| {
        let d = _mm256_sub_epi16(_mm256_srli_epi16::<1>(_mm256_add_epi16(a, avg)), b);
        bytes(_mm256_add_epi16(b, _mm256_and_si256(mask, clip(d, tc0))))
    };
    let a = outer(p2, p1, ap);
    let b = bytes(_mm256_add_epi16(p, delta));
    let c = bytes(_mm256_sub_epi16(q, delta));
    let d = outer(q2, q1, aq);
    if vertical {
        store_columns::<false>(&mut pixels[2..], stride, [a, b, c, d]);
    } else {
        for (j, v) in [a, b, c, d].into_iter().enumerate() {
            let dst = pixels[(j + 2) * stride..].first_chunk_mut::<16>().unwrap();
            // SAFETY: dst is exactly 16 writable bytes, alignment is unrestricted.
            unsafe {
                _mm_storeu_si128(dst.as_mut_ptr().cast(), v);
            }
        }
    }
}

fn weak_luma(pixels: &mut [u8], stride: usize, vertical: bool, qp: u8, strength: u8) {
    // SAFETY: DspFns::detect selects this table only on AVX2 CPUs.
    unsafe { weak_lines(pixels, stride, vertical, qp, strength) }
}

// Four lines in parallel. Each of the low four i16 lanes holds one line.
#[target_feature(enable = "avx2")]
fn weak_lines(pixels: &mut [u8], stride: usize, vertical: bool, qp: u8, strength: u8) {
    let [p2, p1, p, q, q1, q2] = if vertical {
        // Transpose four 8-byte rows into columns, keeping pairs together.
        let row = |j: usize| {
            let bytes = pixels[j * stride..].first_chunk::<8>().unwrap();
            _mm_cvtsi64_si128(i64::from_le_bytes(*bytes))
        };
        let a = _mm_unpacklo_epi8(row(0), row(1));
        let b = _mm_unpacklo_epi8(row(2), row(3));
        let left = _mm_unpacklo_epi16(a, b);
        let right = _mm_unpackhi_epi16(a, b);
        [
            _mm_srli_si128::<4>(left),
            _mm_srli_si128::<8>(left),
            _mm_srli_si128::<12>(left),
            right,
            _mm_srli_si128::<4>(right),
            _mm_srli_si128::<8>(right),
        ]
        .map(|v| _mm_cvtepu8_epi16(v))
    } else {
        std::array::from_fn(|i| {
            let bytes = pixels[(i + 1) * stride..].first_chunk::<4>().unwrap();
            _mm_cvtepu8_epi16(_mm_cvtsi32_si128(i32::from_le_bytes(*bytes)))
        })
    };
    let threshold = |i: usize| _mm_set1_epi16(super::super::LIMITS[i][usize::from(qp - 16)] as i16);
    let beta = threshold(1);
    let diff = |a, b| _mm_abs_epi16(_mm_sub_epi16(a, b));
    let enable = _mm_and_si128(
        _mm_cmpgt_epi16(threshold(0), diff(p, q)),
        _mm_cmpgt_epi16(beta, _mm_max_epi16(diff(p1, p), diff(q1, q))),
    );
    if _mm_cvtsi128_si64(enable) == 0 {
        return;
    }
    let ap = _mm_cmpgt_epi16(beta, diff(p2, p));
    let aq = _mm_cmpgt_epi16(beta, diff(q2, q));
    let tc0 = threshold(usize::from(strength) + 1);
    // True masks are -1, so subtracting them adds one to the clip limit.
    let tc = _mm_sub_epi16(tc0, _mm_add_epi16(ap, aq));
    let clip = |v, t| _mm_max_epi16(_mm_sub_epi16(_mm_setzero_si128(), t), _mm_min_epi16(v, t));
    let delta = _mm_add_epi16(
        _mm_slli_epi16::<2>(_mm_sub_epi16(q, p)),
        _mm_add_epi16(_mm_sub_epi16(p1, q1), _mm_set1_epi16(4)),
    );
    let delta = _mm_and_si128(enable, clip(_mm_srai_epi16::<3>(delta), tc));
    let avg = _mm_avg_epu16(p, q);
    let outer = |a, b, active| {
        let d = _mm_sub_epi16(_mm_srli_epi16::<1>(_mm_add_epi16(a, avg)), b);
        _mm_add_epi16(
            b,
            _mm_and_si128(_mm_and_si128(enable, active), clip(d, tc0)),
        )
    };
    let a = outer(p2, p1, ap);
    let b = _mm_add_epi16(p, delta);
    let c = _mm_sub_epi16(q, delta);
    let d = outer(q2, q1, aq);
    // Pack and transpose back to memory order. Only p1..q1 can change.
    let (lo, hi) = if vertical {
        let ab = _mm_unpacklo_epi16(a, b);
        let cd = _mm_unpacklo_epi16(c, d);
        (_mm_unpacklo_epi32(ab, cd), _mm_unpackhi_epi32(ab, cd))
    } else {
        (_mm_unpacklo_epi64(a, b), _mm_unpacklo_epi64(c, d))
    };
    let packed = _mm_packus_epi16(lo, hi);
    let start = if vertical { 2 } else { 2 * stride };
    let mut store = |i: usize, value: i32| {
        let offset = start + i * stride;
        pixels[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    };
    store(0, _mm_cvtsi128_si32(packed));
    store(1, _mm_extract_epi32::<1>(packed));
    store(2, _mm_extract_epi32::<2>(packed));
    store(3, _mm_extract_epi32::<3>(packed));
}

#[target_feature(enable = "avx2")]
fn bilinear8(r: Window<'_>) -> Chroma8 {
    let (x, y) = (i16::from(r.dx), i16::from(r.dy));
    let weights = _mm_set1_epi16((8 - x) | (x << 8));
    let horizontal = |j| {
        let row = &r.plane.data[r.offset(0, j)..][..9];
        let a = _mm_cvtsi64_si128(i64::from_le_bytes(*row.first_chunk().unwrap()));
        let b = _mm_cvtsi64_si128(i64::from_le_bytes(*row.last_chunk().unwrap()));
        _mm_maddubs_epi16(_mm_unpacklo_epi8(a, b), weights)
    };
    // Keep all six fractional bits through both passes. The maximum
    // weighted sum including rounding is 255 * 64 + 32.
    let mut top = horizontal(0);
    std::array::from_fn(|j| {
        let bottom = horizontal(j + 1);
        let sum = _mm_add_epi16(
            _mm_mullo_epi16(top, _mm_set1_epi16(8 - y)),
            _mm_mullo_epi16(bottom, _mm_set1_epi16(y)),
        );
        top = bottom;
        let v = _mm_srli_epi16::<6>(_mm_add_epi16(sum, _mm_set1_epi16(32)));
        _mm_cvtsi128_si64(_mm_packus_epi16(v, v)).to_le_bytes()
    })
}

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

// H8 down columns, then across rows. Each register pairs rows i and
// i+4. The final coefficient magnitude is bounded by 64 * 255.
#[target_feature(enable = "avx2")]
fn hadamard_rows(mut v: __m256i) -> __m256i {
    // Each butterfly adds the swapped pair to [a, -b].
    let sign = _mm256_setr_epi16(1, -1, 1, -1, 1, -1, 1, -1, 1, -1, 1, -1, 1, -1, 1, -1);
    let swap = _mm256_shufflehi_epi16::<0xb1>(_mm256_shufflelo_epi16::<0xb1>(v));
    v = _mm256_add_epi16(swap, _mm256_sign_epi16(v, sign));
    let sign = _mm256_setr_epi16(1, 1, -1, -1, 1, 1, -1, -1, 1, 1, -1, -1, 1, 1, -1, -1);
    v = _mm256_add_epi16(_mm256_shuffle_epi32::<0xb1>(v), _mm256_sign_epi16(v, sign));
    let sign = _mm256_setr_epi16(1, 1, 1, 1, -1, -1, -1, -1, 1, 1, 1, 1, -1, -1, -1, -1);
    _mm256_add_epi16(_mm256_shuffle_epi32::<0x4e>(v), _mm256_sign_epi16(v, sign))
}

#[target_feature(enable = "avx2")]
fn paired_rows(a: &[u8; 8], b: &[u8; 8]) -> __m256i {
    let row = |r: &[u8; 8]| _mm_cvtsi64_si128(i64::from_le_bytes(*r));
    _mm256_cvtepu8_epi16(_mm_unpacklo_epi64(row(a), row(b)))
}

#[target_feature(enable = "avx2")]
fn spectrum(rows: Stripe) -> Stripe {
    hadamard(rows).map(|v| {
        let low = _mm256_permute2x128_si256::<0x00>(v, v);
        let high = _mm256_permute2x128_si256::<0x11>(v, v);
        let sign = _mm256_set_m128i(_mm_set1_epi16(-1), _mm_set1_epi16(1));
        hadamard_rows(_mm256_add_epi16(low, _mm256_sign_epi16(high, sign)))
    })
}

#[target_feature(enable = "avx2")]
fn magnitude8(coeff: Stripe) -> i32 {
    let [a, b, c, d] = coeff.map(|v| _mm256_madd_epi16(_mm256_abs_epi16(v), _mm256_set1_epi16(1)));
    sum_i32(_mm256_add_epi32(
        _mm256_add_epi32(a, b),
        _mm256_add_epi32(c, d),
    ))
}

#[target_feature(enable = "avx2")]
fn satd8(a: &Pixels8, b: &Pixels8) -> u32 {
    let diff = std::array::from_fn(|i| {
        _mm256_sub_epi16(paired_rows(&a[i], &a[i + 4]), paired_rows(&b[i], &b[i + 4]))
    });
    (magnitude8(spectrum(diff)) as u32 + 2) / 4
}

// H.264 §8.3.2. Index a three-tap edge (0..15) or an adjacent pair
// (16..31). The diagonal edge runs from left[7] through the corner to
// top[7]. A backward projection crosses the corner in whole steps.
const fn angle_indices(mode: u8) -> [u8; 64] {
    let mut indices = [0; 64];
    let mut i = 0;
    while i < 64 {
        let (x, y) = ((i % 8) as i32, (i / 8) as i32);
        let (u, v) = if mode == 6 || mode == 8 {
            (y, x)
        } else {
            (x, y)
        };
        indices[i] = match mode {
            3 => x + y,
            4 => 7 + x - y,
            7 | 8 => u + v / 2 + if v % 2 == 0 { 16 } else { 0 },
            _ => {
                let z = 2 * u - v;
                let sign = if mode == 5 { 1 } else { -1 };
                if z >= 0 && z % 2 == 0 {
                    16 + if mode == 5 { 8 + z / 2 } else { 7 - z / 2 }
                } else {
                    7 + sign * if z < 0 { z + 1 } else { (z + 1) / 2 }
                }
            }
        } as u8;
        i += 1;
    }
    indices
}

#[target_feature(enable = "avx2")]
fn intra8_angles(
    src: &Pixels8,
    top: [u8; 16],
    left: [u8; 8],
    corner: u8,
    predicted: u8,
    penalty: u32,
) -> (u32, u8, Pixels8) {
    // Extend by one byte. Floor the outer average before rounding the
    // second average up, giving (a + 2*b + c + 2) >> 2 without widening.
    let filter = |edge, end: u8| {
        let tail = _mm_set1_epi8(end as i8);
        let next = _mm_alignr_epi8::<1>(tail, edge);
        let last = _mm_alignr_epi8::<2>(tail, edge);
        let odd = _mm_and_si128(_mm_xor_si128(edge, last), _mm_set1_epi8(1));
        let outer = _mm_sub_epi8(_mm_avg_epu8(edge, last), odd);
        (_mm_avg_epu8(next, outer), _mm_avg_epu8(edge, next))
    };
    let t = load(&top);
    let l = _mm_cvtsi64_si128(i64::from_le_bytes(left));
    let side = _mm_unpacklo_epi64(l, _mm_set1_epi8(left[7] as i8));
    let reversed = _mm_cvtsi64_si128(i64::from_be_bytes(left));
    let across = _mm_alignr_epi8::<15>(t, _mm_set1_epi8(corner as i8));
    let diagonal = filter(_mm_unpacklo_epi64(reversed, across), top[7]);
    let upper = filter(t, top[15]);
    let lower = filter(side, left[7]);
    let mut best = (u32::MAX, 3, [[0; 8]; 8]);
    const MODES: [u8; 6] = [3, 7, 8, 4, 5, 6];
    const INDEX: [[u8; 64]; 6] = [
        angle_indices(3),
        angle_indices(7),
        angle_indices(8),
        angle_indices(4),
        angle_indices(5),
        angle_indices(6),
    ];
    for (mode, idx) in MODES.into_iter().zip(&INDEX) {
        let (smooth, half) = match mode {
            3 | 7 => upper,
            8 => lower,
            _ => diagonal,
        };
        let quad = |offset| {
            // SAFETY: each 32-byte load covers four complete rows of INDEX.
            let index = unsafe { _mm256_loadu_si256(idx.as_ptr().add(offset).cast()) };
            let gather = |a| _mm256_shuffle_epi8(_mm256_broadcastsi128_si256(a), index);
            _mm256_blendv_epi8(gather(smooth), gather(half), _mm256_slli_epi64::<3>(index))
        };
        // SAFETY: two consecutive vectors represent the 64 raster-order bytes.
        let pixels = unsafe { std::mem::transmute::<[__m256i; 2], Pixels8>([quad(0), quad(32)]) };
        let cost = satd8(src, &pixels).saturating_add(if mode == predicted { 0 } else { penalty });
        if mode == 3 || cost < best.0 {
            best = (cost, mode, pixels);
        }
    }
    best
}

#[target_feature(enable = "avx2")]
fn intra8_satd(src: &Pixels8, top: [u8; 8], left: [u8; 8], dc: u8) -> [u32; 3] {
    let coeff = spectrum(std::array::from_fn(|i| paired_rows(&src[i], &src[i + 4])));
    let total = magnitude8(coeff);
    // Repeating a row or column changes only the corresponding DC axis.
    // Pack the first row and first column in the low and high lanes.
    let [a, b, c, d] = coeff;
    let col = _mm256_unpacklo_epi32(_mm256_unpacklo_epi16(a, b), _mm256_unpacklo_epi16(c, d));
    let col = _mm_unpacklo_epi64(
        _mm256_castsi256_si128(col),
        _mm256_extracti128_si256::<1>(col),
    );
    let axes = _mm256_inserti128_si256::<1>(a, col);
    let edge = _mm256_slli_epi16::<3>(hadamard_rows(paired_rows(&top, &left)));
    let delta = _mm256_sub_epi16(
        _mm256_abs_epi16(_mm256_sub_epi16(axes, edge)),
        _mm256_abs_epi16(axes),
    );
    let pairs = _mm256_madd_epi16(delta, _mm256_set1_epi16(1));
    let halves = _mm256_add_epi32(pairs, _mm256_srli_si256::<8>(pairs));
    let sums = _mm256_add_epi32(halves, _mm256_srli_si256::<4>(halves));
    let mean = _mm256_extract_epi16::<0>(axes);
    let dc_delta = (mean - 64 * i32::from(dc)).abs() - mean;
    [
        _mm256_extract_epi32::<0>(sums),
        _mm256_extract_epi32::<4>(sums),
        dc_delta,
    ]
    .map(|diff| (total + diff + 2) as u32 / 4)
}

#[target_feature(enable = "avx2")]
fn sad_mb(a: &Luma16, b: &Luma16) -> [u32; 4] {
    let mut sum = _mm256_setzero_si256();
    for i in 0..8 {
        let rows = |src: &Luma16| _mm256_set_m128i(load(&src[i + 8]), load(&src[i]));
        sum = _mm256_add_epi32(sum, _mm256_sad_epu8(rows(a), rows(b)));
    }
    let packed = _mm256_permutevar8x32_epi32(sum, _mm256_setr_epi32(0, 2, 4, 6, 0, 0, 0, 0));
    // SAFETY: four raster-order u32 SADs fill the low 128 bits.
    unsafe { std::mem::transmute::<__m128i, [u32; 4]>(_mm256_castsi256_si128(packed)) }
}

// Sum squared residuals in each half row before reducing the four quadrants.
#[target_feature(enable = "avx2")]
fn rms_mb(a: &Luma16, b: &Luma16) -> [u32; 4] {
    let half = |start: usize| {
        let mut sum = _mm256_setzero_si256();
        for y in start..start + 8 {
            let d = _mm256_sub_epi16(
                _mm256_cvtepu8_epi16(load(&a[y])),
                _mm256_cvtepu8_epi16(load(&b[y])),
            );
            sum = _mm256_add_epi32(sum, _mm256_madd_epi16(d, d));
        }
        sum
    };
    let pairs = _mm256_hadd_epi32(half(0), half(8));
    let sums = _mm256_hadd_epi32(pairs, pairs);
    let q = _mm_unpacklo_epi32(
        _mm256_castsi256_si128(sums),
        _mm256_extracti128_si256::<1>(sums),
    );
    // The radicand is an exact integer <= 16320². A non-square root
    // is more than 1/32641 from an integer, far beyond f64 rounding
    // error. Truncation thus matches isqrt, including perfect squares.
    let scaled = _mm256_cvtepi32_pd(_mm_slli_epi32::<6>(q));
    let roots = _mm256_cvttpd_epi32(_mm256_sqrt_pd(scaled));
    // SAFETY: four nonnegative i32 lanes have the same layout as [u32; 4].
    unsafe { std::mem::transmute::<__m128i, [u32; 4]>(roots) }
}

fn cost_mb(a: &Luma16, b: &Luma16) -> [u32; 4] {
    // SAFETY: TABLE is only reachable after runtime AVX2 detection.
    unsafe { paired_satd(a, b) }
}

// Two adjacent rows occupy the two halves of a register. Compute
// horizontal sum and difference before subtracting the prediction.
// The unsigned/signed multiply-add cannot saturate (two 8-bit terms).
#[target_feature(enable = "avx2")]
fn paired_satd(a: &Luma16, b: &Luma16) -> [u32; 4] {
    let pairs = |j: usize| {
        let rows = |p: &Luma16| {
            let pair = p[j..].first_chunk::<2>().unwrap();
            // SAFETY: two complete 16-byte rows, no alignment required.
            unsafe { _mm256_loadu_si256(pair.as_ptr().cast()) }
        };
        let src = rows(a);
        let pred = rows(b);
        let dot = |sign: i8| {
            let weights = _mm256_set1_epi16(i16::from_le_bytes([1, sign as u8]));
            _mm256_sub_epi16(
                _mm256_maddubs_epi16(src, weights),
                _mm256_maddubs_epi16(pred, weights),
            )
        };
        [dot(1), dot(-1)]
    };
    let horizontal = |v| {
        // Adjacent words contain the two halves of each 4-pixel row.
        let swap = _mm256_setr_epi8(
            2, 3, 0, 1, 6, 7, 4, 5, 10, 11, 8, 9, 14, 15, 12, 13, 2, 3, 0, 1, 6, 7, 4, 5, 10, 11,
            8, 9, 14, 15, 12, 13,
        );
        // Alternating +1, -1 in signed 16-bit lanes.
        let signs = _mm256_set1_epi32(1 - (1 << 16));
        _mm256_abs_epi16(_mm256_add_epi16(
            _mm256_shuffle_epi8(v, swap),
            _mm256_sign_epi16(v, signs),
        ))
    };
    let reduce = |x, y| {
        let a = horizontal(_mm256_add_epi16(x, y));
        let b = horizontal(_mm256_sub_epi16(x, y));
        // The final vertical butterfly combines even and odd rows.
        // (|u+v| + |u-v|) / 2 = max(|u|, |v|).
        _mm256_max_epi16(
            _mm256_permute2x128_si256::<0x20>(a, b),
            _mm256_permute2x128_si256::<0x31>(a, b),
        )
    };
    let mut result = [0; 4];
    for y in [0, 8] {
        let mut sums = _mm256_setzero_si256();
        for j in [y, y + 4] {
            let [s, d] = pairs(j);
            let [t, e] = pairs(j + 2);
            // Four terms of at most 8 * 255 fit in each signed word.
            sums = _mm256_add_epi16(sums, _mm256_add_epi16(reduce(s, t), reduce(d, e)));
        }
        let packed = _mm256_madd_epi16(sums, _mm256_set1_epi16(1));
        let halves = _mm_add_epi32(
            _mm256_castsi256_si128(packed),
            _mm256_extracti128_si256::<1>(packed),
        );
        let total = _mm_add_epi32(halves, _mm_shuffle_epi32::<0xb1>(halves));
        result[y / 4] = _mm_cvtsi128_si32(total) as u32;
        result[y / 4 + 1] = _mm_extract_epi32::<2>(total) as u32;
    }
    result
}

#[target_feature(enable = "avx2")]
fn intra_cost(src: &Luma16, left: &[u8; 16], top: &[u8; 16]) -> u32 {
    let zero = _mm256_setzero_si256();
    let mut total = zero;
    let mut above = load(top);
    for y in [0, 4, 8, 12] {
        let rows: [__m128i; 4] = std::array::from_fn(|k| load(&src[y + k]));
        let columns = transpose(rows.map(|row| _mm256_cvtepu8_epi16(row)));
        // Each 64-bit group holds a column of one 4×4 block. Shift the
        // rightmost columns by one block and insert the external edge.
        let edge = i32::from_le_bytes(*left[y..].first_chunk().unwrap());
        let l = _mm256_blend_epi32::<3>(
            _mm256_permute4x64_epi64::<0x90>(columns[3]),
            _mm256_cvtepu8_epi16(_mm_cvtsi32_si128(edge)),
        );
        // A constant along one axis has only a DC component on that
        // axis. Each predictor thus changes at most four coefficients.
        let h = hadamard(transpose(hadamard(columns)));
        let transform_edge = |v| transpose(hadamard(transpose([v, zero, zero, zero])))[0];
        let left_freq = transform_edge(l);
        let top_freq = transform_edge(_mm256_cvtepu8_epi16(above));
        above = rows[3];
        // Each group starts with the edge sum. Only that lane is used
        // to compute 16 times the rounded mean for DC prediction.
        let sum = _mm256_add_epi16(left_freq, top_freq);
        let mean = _mm256_srli_epi16::<3>(_mm256_add_epi16(sum, _mm256_set1_epi16(4)));
        let dc = _mm256_blend_epi16::<0x11>(zero, _mm256_slli_epi16::<4>(mean));
        let abs = _mm256_abs_epi16;
        let ac = _mm256_add_epi16(abs(h[1]), _mm256_add_epi16(abs(h[2]), abs(h[3])));
        let cost = |v| _mm256_add_epi16(ac, abs(_mm256_sub_epi16(h[0], v)));
        let sum4 = |a, b| {
            let pairs = _mm256_hadd_epi16(a, b);
            _mm256_hadd_epi16(pairs, pairs)
        };
        // Each 128-bit lane now holds two 4x4 costs per mode. The
        // unnormalized SATD is at most 4 * sqrt(16 * 16 * 255²) = 16320.
        let both = sum4(cost(_mm256_slli_epi16::<2>(top_freq)), cost(dc));
        let common = _mm256_add_epi16(ac, abs(h[0]));
        let first = transpose(h)[0];
        let adjusted = abs(_mm256_sub_epi16(first, _mm256_slli_epi16::<2>(left_freq)));
        // Replace the absolute cost of column zero before reducing.
        let hor = _mm256_add_epi16(_mm256_sub_epi16(common, abs(first)), adjusted);
        let hor = sum4(hor, hor);
        let best = _mm256_min_epi16(
            hor,
            _mm256_min_epi16(both, _mm256_shuffle_epi32::<0xb1>(both)),
        );
        total = _mm256_add_epi32(total, _mm256_madd_epi16(best, _mm256_set1_epi16(1)));
    }
    // All coefficients share parity, so normalize once after summing.
    (_mm256_extract_epi32::<0>(total) + _mm256_extract_epi32::<4>(total)) as u32 / 2
}

#[target_feature(enable = "avx2")]
fn satd<const DC: bool, const SPATIAL: bool>(a: &Luma16, b: &Luma16) -> [u32; 4] {
    let mut result = [0; 4];
    for y in [0, 8] {
        // Each 128-bit lane covers one quadrant. For spatial activity,
        // broadcast the rounded mean without materializing a flat block.
        let mut sums = _mm256_setzero_si256();
        let mut dc = _mm256_setzero_si256();
        let mean = if SPATIAL {
            let mut sum = _mm_set1_epi64x(32);
            for row in &a[y..y + 8] {
                sum = _mm_add_epi64(sum, _mm_sad_epu8(load(row), _mm_setzero_si128()));
            }
            let avg = _mm_srli_epi64::<6>(sum);
            _mm256_cvtepu8_epi16(_mm_shuffle_epi8(avg, _mm_set_epi64x(0x0808080808080808, 0)))
        } else {
            _mm256_setzero_si256()
        };
        for j in [y, y + 4] {
            let diff = if SPATIAL {
                std::array::from_fn(|i| {
                    _mm256_sub_epi16(_mm256_cvtepu8_epi16(load(&a[j + i])), mean)
                })
            } else {
                residual(a, b, j)
            };
            let [a, b, c, d] = transpose(hadamard(diff));
            let x = _mm256_add_epi16(a, b);
            let z = _mm256_add_epi16(c, d);
            if DC {
                dc = _mm256_add_epi16(dc, _mm256_add_epi16(x, z));
            }
            // Fold normalization into the last butterfly as in satd4.
            // Four maxima per lane sum to at most 4 * 8 * 255.
            let pair = |u, v| _mm256_max_epi16(_mm256_abs_epi16(u), _mm256_abs_epi16(v));
            let lo = pair(x, z);
            let hi = pair(_mm256_sub_epi16(a, b), _mm256_sub_epi16(c, d));
            sums = _mm256_add_epi16(sums, _mm256_add_epi16(lo, hi));
        }
        let pairs = _mm256_madd_epi16(sums, _mm256_set1_epi16(1));
        let halves = _mm256_add_epi32(pairs, _mm256_srli_si256::<8>(pairs));
        let total = _mm256_add_epi32(halves, _mm256_srli_si256::<4>(halves));
        let mut cost = total;
        if DC {
            // Each 128-bit half starts with two 4×4 column groups. Add
            // their signed DC terms before taking the absolute value.
            // The 8×8 sum fits in i16 even for opposite extremes.
            let dc = _mm256_add_epi16(dc, _mm256_srli_si256::<8>(dc));
            let dc = _mm256_and_si256(_mm256_abs_epi16(dc), _mm256_set1_epi32(0xffff));
            cost = _mm256_add_epi32(cost, _mm256_srli_epi32::<2>(dc));
        }
        result[y / 4] = _mm256_extract_epi32::<0>(cost) as u32;
        result[y / 4 + 1] = _mm256_extract_epi32::<4>(cost) as u32;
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

// For S = 2^shift and p = |coefficient| * factor, the one-third bias
// gives floor((p + S/3) / S) = floor((floor(3p / S) + 1) / 3).
// Tripling a forward coefficient fits in i16 (3 * 36 * 255 = 27540).
#[target_feature(enable = "avx2")]
fn quantize_rows<const RAW: bool>(coeff: Stripe, q: Quant4) -> (Stripe, u32) {
    let scale = |i: usize| _mm256_set1_epi32(i32::from(q.mul[i]) | (i32::from(q.mul[i + 1]) << 16));
    let weights = [scale(0), scale(1)];
    let triple = |v| _mm256_add_epi16(v, _mm256_slli_epi16::<1>(v));
    if RAW {
        // The trellis needs the original coefficients and just one
        // nonzero flag per block. Rows with the same parity share factors.
        // A level survives iff 3p >= 2S, a multiple of 2^16.
        let peak = |i: usize| {
            let mag = _mm256_max_epi16(_mm256_abs_epi16(coeff[i]), _mm256_abs_epi16(coeff[i + 2]));
            _mm256_mulhi_epi16(triple(mag), weights[i])
        };
        let threshold = _mm256_set1_epi16(1 << (q.shift - 15));
        let zero = _mm256_cmpgt_epi16(threshold, _mm256_max_epi16(peak(0), peak(1)));
        return (coeff, _mm256_movemask_epi8(zero) as u32);
    }
    // Doubling the factor fits in u16. The high product accounts for
    // the first 15 shift bits. For n < 32768, floor(n * 21846 / 65536)
    // is exactly floor(n / 3), since the reciprocal error is below 1/3.
    let shift = _mm_cvtsi32_si128(q.shift as i32 - 15);
    let levels = std::array::from_fn(|i| {
        let v = coeff[i];
        let m = _mm256_slli_epi16::<1>(weights[i % 2]);
        let high = _mm256_mulhi_epu16(triple(_mm256_abs_epi16(v)), m);
        let n = _mm256_add_epi16(_mm256_srl_epi16(high, shift), _mm256_set1_epi16(1));
        let quant = _mm256_mulhi_epu16(n, _mm256_set1_epi16(21846));
        _mm256_sign_epi16(quant, v)
    });
    (levels, zero_mask(levels))
}

#[test]
fn third_bias_and_raw_mask_match_the_full_transform_range() {
    if !std::is_x86_feature_detected!("avx2") {
        return;
    }
    for shift in 15..=23 {
        for factors in [[0, 13107, i16::MAX], [1, 8066, 5243], [2893, 16384, 8192]] {
            let q = Quant4::new(factors, shift).unwrap();
            // Exercise both signs and both parity classes. Only one
            // row is active so an error cannot hide behind another row.
            for row in 0..4 {
                for mag in 0..=36 * 255 {
                    let mut coeff = [[0i16; 16]; 4];
                    let mut expected = coeff;
                    for x in 0..16 {
                        let factor = i32::from(factors[(row & 1) + (x & 1)]);
                        let sign = if x & 2 == 0 { 1 } else { -1 };
                        coeff[row][x] = (sign * mag) as i16;
                        let level = (mag * factor + (1 << shift) / 3) >> shift;
                        expected[row][x] = (sign * level) as i16;
                    }
                    // SAFETY: AVX2 was detected. Four vectors represent
                    // exactly four rows of sixteen initialized i16 lanes.
                    let (actual, zero, raw_zero) = unsafe {
                        let rows = std::mem::transmute::<[[i16; 16]; 4], Stripe>(coeff);
                        let (levels, mask) = quantize_rows::<false>(rows, q);
                        let (_, raw) = quantize_rows::<true>(rows, q);
                        (
                            std::mem::transmute::<Stripe, [[i16; 16]; 4]>(levels),
                            mask,
                            raw,
                        )
                    };
                    assert_eq!(actual, expected, "shift {shift}, magnitude {mag}");
                    assert_eq!(zero, raw_zero, "shift {shift}, magnitude {mag}, row {row}");
                }
            }
        }
    }
}

#[target_feature(enable = "avx2")]
fn zero_mask([a, b, c, d]: Stripe) -> u32 {
    let any = _mm256_or_si256(_mm256_or_si256(a, b), _mm256_or_si256(c, d));
    _mm256_movemask_epi8(_mm256_cmpeq_epi16(any, _mm256_setzero_si256())) as u32
}

#[target_feature(enable = "avx2")]
fn unpack_block([a, b, c, d]: Stripe, x: usize) -> Block {
    let combine = |u, v| {
        let pair = if x.is_multiple_of(2) {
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
    // SAFETY: two registers contain the block's 16 signed i32 levels.
    unsafe { std::mem::transmute::<[__m256i; 2], Block>([combine(a, b), combine(c, d)]) }
}

// The first signed lane in every 4×4 block is a separate DC input.
// Return those four coefficients in raster order and clear them before
// quantization so the nonzero mask depends only on AC.
#[target_feature(enable = "avx2")]
fn take_dc(row: &mut __m256i) -> [i32; 4] {
    let first = _mm256_srai_epi32::<16>(_mm256_slli_epi32::<16>(*row));
    let packed = _mm256_permutevar8x32_epi32(first, _mm256_setr_epi32(0, 2, 4, 6, 0, 0, 0, 0));
    *row = _mm256_blend_epi16::<0x11>(*row, _mm256_setzero_si256());
    // SAFETY: four i32 values fill one 128-bit vector.
    unsafe { std::mem::transmute::<__m128i, [i32; 4]>(_mm256_castsi256_si128(packed)) }
}

#[target_feature(enable = "avx2")]
fn chroma_levels<const RAW: bool>(
    src: &Chroma8,
    pred: &Chroma8,
    q: Quant4,
    out: &mut [Block; 4],
) -> ([i32; 4], u8) {
    // Each half contains the same row of a pair of horizontal blocks.
    let rows = |p: &Chroma8, i: usize| {
        _mm256_cvtepu8_epi16(_mm_set_epi64x(
            i64::from_le_bytes(p[i + 4]),
            i64::from_le_bytes(p[i]),
        ))
    };
    let diff = std::array::from_fn(|i| _mm256_sub_epi16(rows(src, i), rows(pred, i)));
    // The quantizer is symmetric in row and column. Leave the blocks
    // transposed until a surviving level requires a raster-order output.
    let mut coeff = forward(transpose(forward(diff)));
    let dc = take_dc(&mut coeff[0]);
    let (output, zero) = quantize_rows::<RAW>(coeff, q);
    if zero == u32::MAX {
        return (dc, 0);
    }
    let output = transpose(output);
    let mut mask = 0;
    for (x, block) in out.iter_mut().enumerate() {
        if (zero >> (8 * x)) & 255 != 255 {
            mask |= 1 << x;
            *block = unpack_block(output, x);
        }
    }
    (dc, mask)
}

fn levels(src: &Luma16, pred: &Luma16, q: Quant4, out: &mut [Block; 16]) -> u16 {
    // SAFETY: TABLE is only reachable after runtime AVX2 detection.
    unsafe { quantize::<false>(src, pred, q, out, None) }
}

fn candidates(src: &Luma16, pred: &Luma16, q: Quant4, out: &mut [Block; 16]) -> u16 {
    // SAFETY: TABLE is only reachable after runtime AVX2 detection.
    unsafe { quantize::<true>(src, pred, q, out, None) }
}

#[target_feature(enable = "avx2")]
fn quantize<const RAW: bool>(
    src: &Luma16,
    pred: &Luma16,
    q: Quant4,
    out: &mut [Block; 16],
    mut dc: Option<&mut Block>,
) -> u16 {
    let mut mask = 0;
    for y in (0..16).step_by(4) {
        let mut coeff = forward(transpose(forward(residual(src, pred, y))));
        if let Some(dc) = dc.as_deref_mut() {
            dc[y..y + 4].copy_from_slice(&take_dc(&mut coeff[0]));
        }
        let (output, zero) = quantize_rows::<RAW>(coeff, q);
        if zero == u32::MAX {
            continue;
        }
        let output = transpose(output);
        for x in 0..4 {
            if (zero >> (8 * x)) & 255 == 255 {
                continue;
            }
            let idx = (y / 8) * 8 + (y / 4 % 2) * 2 + x / 2 * 4 + x % 2;
            mask |= 1 << idx;
            out[idx] = unpack_block(output, x);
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

#[target_feature(enable = "avx2")]
fn gradient_products(src: &Luma16, pred: &Luma16, sparse: bool) -> [[i32; 5]; 4] {
    // One 8×8 quadrant per 128-bit lane. The outer columns are masked
    // before multiplication, so byte shifts never cross a quadrant.
    let widen = |v: &[u8; 16]| _mm256_cvtepu8_epi16(load(v));
    let sum = |j: usize| _mm256_add_epi16(widen(&src[j]), widen(&pred[j]));
    let all = _mm256_broadcastsi128_si256(_mm_setr_epi16(0, -1, -1, -1, -1, -1, -1, 0));
    let even = _mm256_and_si256(all, _mm256_set1_epi32(0xffff));
    let mask = if sparse {
        [even, _mm256_xor_si256(all, even)]
    } else {
        [all; 2]
    };
    let mut result = [[0; 5]; 4];
    for (half, out) in result.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let start = half * 8;
        let mut prev = sum(start);
        let mut mid = sum(start + 1);
        let mut accum = [_mm256_setzero_si256(); 5];
        for y in start + 1..start + 7 {
            let next = sum(y + 1);
            // Match signed division by two, including negative odd deltas.
            let slope = |a, b| {
                let v = _mm256_sub_epi16(a, b);
                let bias = _mm256_srli_epi16::<15>(v);
                let half = _mm256_srai_epi16::<1>(_mm256_add_epi16(v, bias));
                _mm256_and_si256(half, mask[y & 1])
            };
            let x = slope(_mm256_srli_si256::<2>(mid), _mm256_slli_si256::<2>(mid));
            let v = slope(next, prev);
            let d = _mm256_sub_epi16(widen(&src[y]), widen(&pred[y]));
            // Each quadrant sums at most 36 products bounded by 255².
            for (slot, (a, b)) in accum
                .iter_mut()
                .zip([(x, x), (x, v), (v, v), (x, d), (v, d)])
            {
                *slot = _mm256_add_epi32(*slot, _mm256_madd_epi16(a, b));
            }
            (prev, mid) = (mid, next);
        }
        for (i, v) in accum.into_iter().enumerate() {
            let pairs = _mm256_add_epi32(v, _mm256_srli_si256::<8>(v));
            let totals = _mm256_add_epi32(pairs, _mm256_srli_si256::<4>(pairs));
            out[0][i] = _mm256_extract_epi32::<0>(totals);
            out[1][i] = _mm256_extract_epi32::<4>(totals);
        }
    }
    result
}

#[target_feature(enable = "avx2")]
fn gradient(src: Plane8<'_>, r: Window<'_>) -> [i32; 5] {
    let stride = r.plane.stride;
    let start = r.offset(0, 0);
    let wide = |k| _mm256_cvtepu8_epi16(load(&r.plane.data[k..]));
    let mut above = wide(start - stride);
    let mut centre = wide(start);
    let mut sums = [_mm256_setzero_si256(); 5];
    for j in 0..16 {
        let k = start + j * stride;
        let below = wide(k + stride);
        let x = _mm256_sub_epi16(wide(k + 1), wide(k - 1));
        let y = _mm256_sub_epi16(below, above);
        let row = _mm256_cvtepu8_epi16(load(&src.data[j * src.stride..]));
        let d = _mm256_sub_epi16(row, centre);
        for (s, (a, b)) in sums
            .iter_mut()
            .zip([(x, x), (x, y), (y, y), (x, d), (y, d)])
        {
            *s = _mm256_add_epi32(*s, _mm256_madd_epi16(a, b));
        }
        above = centre;
        centre = below;
    }
    sums.map(|v| sum_i32(v))
}

#[target_feature(enable = "avx2")]
fn sum_i32(v: __m256i) -> i32 {
    let halves = _mm_add_epi32(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
    let pairs = _mm_add_epi32(halves, _mm_srli_si128::<8>(halves));
    _mm_cvtsi128_si32(_mm_add_epi32(pairs, _mm_srli_si128::<4>(pairs)))
}

#[target_feature(enable = "avx2")]
fn block_error<const N: usize>(
    a: Plane8<'_>,
    b: Plane8<'_>,
    mut dst: Option<(&mut [u8], usize)>,
    limit: u32,
) -> u32 {
    let mut sum = _mm256_setzero_si256();
    for j in 0..N {
        let row = |r: &[u8]| {
            if N == 16 {
                load(r)
            } else {
                _mm_cvtsi64_si128(i64::from_le_bytes(*r.first_chunk().unwrap()))
            }
        };
        let source = row(&a.data[j * a.stride..]);
        let pred = &b.data[j * b.stride..][..N];
        let d = _mm256_sub_epi16(
            _mm256_cvtepu8_epi16(source),
            _mm256_cvtepu8_epi16(row(pred)),
        );
        sum = _mm256_add_epi32(sum, _mm256_madd_epi16(d, d));
        if j == 1 {
            let partial = sum_i32(sum) as u32;
            if partial > limit {
                return partial;
            }
        }
        if let Some((data, stride)) = &mut dst {
            data[j * *stride..][..N].copy_from_slice(pred);
        }
    }
    sum_i32(sum) as u32
}

#[target_feature(enable = "avx2")]
fn variance8(src: &Luma16, q: usize) -> u32 {
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    let mut sums = _mm256_setzero_si256();
    let mut squares = _mm256_setzero_si256();
    for rows in src[y..y + 8].as_chunks::<2>().0 {
        let pair = paired_rows(
            rows[0][x..].first_chunk().unwrap(),
            rows[1][x..].first_chunk().unwrap(),
        );
        sums = _mm256_add_epi16(sums, pair);
        squares = _mm256_add_epi32(squares, _mm256_madd_epi16(pair, pair));
    }
    let sum = sum_i32(_mm256_madd_epi16(sums, _mm256_set1_epi16(1))) as u32;
    64 * sum_i32(squares) as u32 - sum * sum
}

#[target_feature(enable = "avx2")]
fn quadrant_totals(v: __m256i) -> [u32; 2] {
    let pairs = _mm256_add_epi32(v, _mm256_srli_si256::<8>(v));
    let total = _mm256_add_epi32(pairs, _mm256_srli_si256::<4>(pairs));
    [
        _mm256_extract_epi32::<0>(total) as u32,
        _mm256_extract_epi32::<4>(total) as u32,
    ]
}

#[target_feature(enable = "avx2")]
fn quadrant_variance(src: Plane8<'_>) -> [u32; 4] {
    let mut result = [0; 4];
    for (band, dst) in result.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        // Keep the two 8×8 regions in separate lanes. A column sum
        // fits in 16 bits and a sum of 64 squares fits in 32 bits.
        let mut sums = _mm256_setzero_si256();
        let mut squares = _mm256_setzero_si256();
        for y in band * 8..band * 8 + 8 {
            let row = _mm256_cvtepu8_epi16(load(&src.data[y * src.stride..]));
            sums = _mm256_add_epi16(sums, row);
            squares = _mm256_add_epi32(squares, _mm256_madd_epi16(row, row));
        }
        let sum = quadrant_totals(_mm256_madd_epi16(sums, _mm256_set1_epi16(1)));
        let total = quadrant_totals(squares);
        // 64² samples in the denominator cancel the Q12 scale.
        for i in 0..2 {
            dst[i] = 64 * total[i] - sum[i] * sum[i];
        }
    }
    result
}

#[target_feature(enable = "avx2")]
fn quadrant_moments(a: Plane8<'_>, b: Plane8<'_>) -> [[u32; 5]; 4] {
    // Each 128-bit lane covers one quadrant. Widen before multiplying so
    // samples above 127 retain their unsigned value, including white.
    let mut result = [[0; 5]; 4];
    for (band, dst) in result.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let mut sums = [_mm256_setzero_si256(); 5];
        for j in band * 8..band * 8 + 8 {
            let s = _mm256_cvtepu8_epi16(load(&a.data[j * a.stride..]));
            let r = _mm256_cvtepu8_epi16(load(&b.data[j * b.stride..]));
            let diff = _mm256_sub_epi16(s, r);
            sums[0] = _mm256_add_epi16(sums[0], s);
            sums[1] = _mm256_add_epi16(sums[1], r);
            sums[2] = _mm256_add_epi32(sums[2], _mm256_madd_epi16(s, s));
            sums[3] = _mm256_add_epi32(sums[3], _mm256_madd_epi16(r, r));
            sums[4] = _mm256_add_epi32(sums[4], _mm256_madd_epi16(diff, diff));
        }
        for v in &mut sums[..2] {
            *v = _mm256_madd_epi16(*v, _mm256_set1_epi16(1));
        }
        for (k, v) in sums.into_iter().enumerate() {
            [dst[0][k], dst[1][k]] = quadrant_totals(v);
        }
    }
    result
}

#[target_feature(enable = "avx2")]
fn variance16(src: Plane8<'_>) -> u32 {
    let mut sums = _mm_setzero_si128();
    let mut squares = _mm256_setzero_si256();
    for i in 0..16 {
        let row = load(&src.data[i * src.stride..]);
        sums = _mm_add_epi64(sums, _mm_sad_epu8(row, _mm_setzero_si128()));
        let wide = _mm256_cvtepu8_epi16(row);
        squares = _mm256_add_epi32(squares, _mm256_madd_epi16(wide, wide));
    }
    let sum = _mm_cvtsi128_si32(_mm_add_epi64(sums, _mm_srli_si128::<8>(sums))) as u32;
    let total = sum_i32(squares) as u32;
    // Divide once after subtracting the unrounded mean term.
    ((total << 8) - sum * sum) >> 16
}

// Integer candidates use SSE2, available on every x86-64 CPU.
// Check the bound once per four rows to amortize horizontal reductions.
fn integer16(src: Plane8<'_>, r: Window<'_>, limit: u32) -> u32 {
    if src.height != 16 {
        return super::integer_sad(src, r, 16, limit);
    }
    let stride = r.plane.stride;
    let reference = &r.plane.data[r.offset(0, 0)..];
    let mut sum = 0;
    // SAFETY: Plane8 and window validated both 16×16 footprints,
    // including the short last row. Each load reads exactly 16 bytes.
    unsafe {
        let mut sums = _mm_setzero_si128();
        for y in (0..16).step_by(4) {
            for j in y..y + 4 {
                let a = _mm_loadu_si128(src.data.as_ptr().add(j * src.stride).cast());
                let b = _mm_loadu_si128(reference.as_ptr().add(j * stride).cast());
                sums = _mm_add_epi64(sums, _mm_sad_epu8(a, b));
            }
            sum = _mm_cvtsi128_si32(_mm_add_epi64(sums, _mm_srli_si128::<8>(sums))) as u32;
            if sum >= limit {
                return limit;
            }
        }
    }
    sum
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

#[inline]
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
fn horizontal(data: &[u8]) -> __m256i {
    // Overlap the two 16-byte lanes by eleven bytes. The high half
    // starts at pixel five, three bytes before output eight's first tap.
    let row = data.first_chunk::<21>().unwrap();
    let v = _mm256_set_m128i(load(&row[5..]), load(row));
    let index = _mm256_setr_epi8(
        0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10,
        10, 11,
    );
    // Each signed pair lies in [-1275, 10200], so maddubs never saturates.
    let pair = |delta, a: i8, b: i8| {
        let bytes = _mm256_shuffle_epi8(v, _mm256_add_epi8(index, _mm256_set1_epi8(delta)));
        _mm256_maddubs_epi16(
            bytes,
            _mm256_set1_epi16(i16::from_le_bytes([a as u8, b as u8])),
        )
    };
    _mm256_add_epi16(
        _mm256_add_epi16(pair(0, 1, -5), pair(2, 20, 20)),
        pair(4, -5, 1),
    )
}

// Dispatch once per block. Both SAD and compensation consume the same rows.
// The consumer returns false as soon as the SAD bound is reached.
#[target_feature(enable = "avx2")]
fn rows(
    data: &[u8],
    stride: usize,
    [dx, dy]: [u8; 2],
    height: usize,
    step: usize,
    mut emit: impl FnMut(usize, __m128i) -> bool,
) {
    let x = 2 + usize::from(dx == 3);
    let y = 2 + usize::from(dy == 3);
    // with_border supplies 21 columns for height + 5 rows. Keep the
    // width explicit so the two horizontal loads share one bounds check.
    let row = |j: usize| &data[j * stride..][..21];
    let sample = |j: usize| {
        debug_assert!(j * stride + x + 16 <= data.len());
        // SAFETY: j <= height + 4, and x is 2 or 3. Even on an unpadded
        // last row the full 16-byte load lies inside the 21 columns.
        unsafe { _mm_loadu_si128(data.as_ptr().add(j * stride + x).cast()) }
    };
    let vertical = |j: usize| {
        half(six(std::array::from_fn(|i| {
            _mm256_cvtepu8_epi16(sample(j + i))
        })))
    };
    let h = |j: usize| half(horizontal(row(j + y)));
    // Consecutive rows share five taps, so load only one line for each.
    macro_rules! columns {
        ($predict:expr) => {{
            let predict = $predict;
            let wide = |j: usize| _mm256_cvtepu8_epi16(sample(j));
            let mut taps: [__m256i; 6] = std::array::from_fn(wide);
            for j in 0..height {
                if !emit(j, predict(j, half(six(taps)))) || j + 1 == height {
                    break;
                }
                let [_, b, c, d, e, f] = taps;
                taps = [b, c, d, e, f, wide(j + 6)];
            }
        }};
    }
    macro_rules! each {
        ($predict:expr) => {{
            let predict = $predict;
            for j in (0..height).step_by(step) {
                if !emit(j, predict(j)) {
                    break;
                }
            }
        }};
    }
    match (dx, dy) {
        (2, 0) => each!(h),
        (0, 2) if step == 1 => columns!(|_, v| v),
        (0, 1 | 3) if step == 1 => columns!(|j: usize, v| _mm_avg_epu8(v, sample(j + y))),
        (1 | 3, 1 | 3) if step == 1 => columns!(|j: usize, v| _mm_avg_epu8(v, h(j))),
        (0, 2) => each!(vertical),
        (_, 0) => each!(|j: usize| _mm_avg_epu8(h(j), sample(j + y))),
        (0, _) => each!(|j: usize| _mm_avg_epu8(vertical(j), sample(j + y))),
        (2, _) | (_, 2) => {
            // Keep unrounded horizontal sums. Two consecutive output rows
            // share five taps, or four for the staggered shortlist.
            let mut taps = std::array::from_fn(|i| horizontal(row(i)));
            let mut j = 0;
            loop {
                let diag = diagonal(taps);
                let v = match (dx, dy) {
                    (2, 2) => diag,
                    (2, _) => _mm_avg_epu8(diag, half(taps[y])),
                    _ => _mm_avg_epu8(diag, vertical(j)),
                };
                if !emit(j, v) || j + step >= height {
                    break;
                }
                let [_, b, c, d, e, f] = taps;
                let next = horizontal(row(j + 6));
                taps = if step == 1 {
                    [b, c, d, e, f, next]
                } else {
                    [c, d, e, f, next, horizontal(row(j + 7))]
                };
                j += step;
            }
        }
        _ => each!(|j: usize| _mm_avg_epu8(h(j), vertical(j))),
    }
}

// Store the first `W` bytes, 16, 8 or 4.
#[target_feature(enable = "avx2")]
fn store_row<const W: usize>(row: &mut [u8], v: __m128i) {
    if let Some(row) = row.first_chunk_mut::<16>().filter(|_| W == 16) {
        // SAFETY: the array has 16 bytes. No alignment is required.
        unsafe { _mm_storeu_si128(row.as_mut_ptr().cast(), v) };
    } else if W == 8 {
        row[..8].copy_from_slice(&_mm_cvtsi128_si64(v).to_le_bytes());
    } else {
        row[..W].copy_from_slice(&_mm_cvtsi128_si32(v).to_le_bytes()[..W]);
    }
}

// The common square blocks have a fixed number of rows. Use one
// bounds check per plane, including the last row without any padding.
#[inline]
fn copy_block<const W: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    height: usize,
) {
    if height == 0 {
        return;
    }
    let extent = |step: usize| {
        step.checked_mul(height - 1)
            .and_then(|n| n.checked_add(W))
            .unwrap()
    };
    let dst = dst[..extent(dst_stride)].as_mut_ptr();
    let src = src[..extent(stride)].as_ptr();
    let copy = |h: usize| {
        for y in 0..h {
            // SAFETY: h is height. Both ranges include W bytes on the
            // last row. The source and destination slices do not overlap.
            unsafe {
                std::ptr::copy_nonoverlapping(src.add(y * stride), dst.add(y * dst_stride), W);
            }
        }
    };
    if height == W { copy(W) } else { copy(height) }
}

// Luma prediction for decoders. `src` starts two rows above and two columns
// before the block and has 21 columns.
#[target_feature(enable = "avx2")]
pub(in crate::h264) fn predict_luma<const W: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    height: usize,
    phase: [u8; 2],
) {
    // The rows below are read without further checks.
    assert!((1..=16).contains(&height));
    let plane = Plane8::new(wmedia_core::Plane { data: src, stride }, 21, height + 5).unwrap();
    let src = plane.data;
    if phase == [0, 0] {
        return copy_block::<W>(dst, dst_stride, &src[2 * stride + 2..], stride, height);
    }
    rows(src, stride, phase, height, 1, |y, v| {
        store_row::<W>(&mut dst[y * dst_stride..], v);
        true
    });
}

// One 8x8 partition. Validate the two footprints once, including
// when the last row has no padding.
#[target_feature(enable = "avx2")]
fn chroma8(dst: &mut [u8], dst_stride: usize, src: &[u8], stride: usize, [x, y]: [u8; 2]) {
    let plane = Plane8::new(wmedia_core::Plane { data: src, stride }, 9, 9).unwrap();
    let last = dst_stride
        .checked_mul(7)
        .and_then(|n| n.checked_add(8))
        .unwrap();
    let ptr = dst[..last].as_mut_ptr();
    let row = |j: usize| {
        // SAFETY: j is 0..=8. Both unaligned 8-byte loads are in the
        // nine columns of the validated row.
        unsafe {
            let p = plane.data.as_ptr().add(j * stride);
            _mm_unpacklo_epi8(_mm_loadl_epi64(p.cast()), _mm_loadl_epi64(p.add(1).cast()))
        }
    };
    let [above, below] =
        [8 - y, y].map(|k| _mm_set1_epi16(i16::from_le_bytes([k * (8 - x), k * x])));
    let mut top = row(0);
    for j in 0..8 {
        let bottom = row(j + 1);
        let sum = _mm_add_epi16(
            _mm_maddubs_epi16(top, above),
            _mm_maddubs_epi16(bottom, below),
        );
        let v = _mm_srli_epi16::<6>(_mm_add_epi16(sum, _mm_set1_epi16(32)));
        // SAFETY: all eight bytes of rows 0..=7 fit the destination.
        unsafe { _mm_storel_epi64(ptr.add(j * dst_stride).cast(), _mm_packus_epi16(v, v)) };
        top = bottom;
    }
}

// Chroma prediction for blocks 8, 4 or 2 wide with one more row and column.
#[target_feature(enable = "avx2")]
pub(in crate::h264) fn predict_chroma<const W: usize>(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    height: usize,
    [dx, dy]: [u8; 2],
) {
    if [dx, dy] == [0, 0] {
        return copy_block::<W>(dst, dst_stride, src, stride, height);
    }
    if W == 8 && height == 8 {
        return chroma8(dst, dst_stride, src, stride, [dx, dy]);
    }
    let load = |row: &[u8]| {
        let mut bytes = [0; 8];
        bytes[..W].copy_from_slice(&row[..W]);
        _mm_cvtsi64_si128(i64::from_le_bytes(bytes))
    };
    let across = _mm_set1_epi16(i16::from_le_bytes([8 - dx, dx]));
    let line = |y: usize| {
        let row = &src[y * stride..][..W + 1];
        _mm_maddubs_epi16(_mm_unpacklo_epi8(load(row), load(&row[1..])), across)
    };
    if dy == 0 {
        for y in 0..height {
            let v = _mm_srli_epi16::<3>(_mm_add_epi16(line(y), _mm_set1_epi16(4)));
            store_row::<W>(&mut dst[y * dst_stride..], _mm_packus_epi16(v, v));
        }
        return;
    }
    if dx == 0 {
        let vertical = _mm_set1_epi16(i16::from_le_bytes([8 - dy, dy]));
        let mut top = load(src);
        for y in 0..height {
            let bottom = load(&src[(y + 1) * stride..]);
            let sum = _mm_maddubs_epi16(_mm_unpacklo_epi8(top, bottom), vertical);
            let v = _mm_srli_epi16::<3>(_mm_add_epi16(sum, _mm_set1_epi16(4)));
            store_row::<W>(&mut dst[y * dst_stride..], _mm_packus_epi16(v, v));
            top = bottom;
        }
        return;
    }
    let [above, below] = [8 - dy, dy].map(|w| _mm_set1_epi16(w.into()));
    let mut top = line(0);
    for y in 0..height {
        let bottom = line(y + 1);
        let sum = _mm_add_epi16(_mm_mullo_epi16(top, above), _mm_mullo_epi16(bottom, below));
        let v = _mm_srli_epi16::<6>(_mm_add_epi16(sum, _mm_set1_epi16(32)));
        store_row::<W>(&mut dst[y * dst_stride..], _mm_packus_epi16(v, v));
        top = bottom;
    }
}

fn luma_cross(r: Window<'_>, dst: &mut [Luma16; 5]) -> bool {
    // An adjacent phase can move the first tap back one sample.
    if r.col < 3 || r.row < 3 || !r.interior(16, 16) {
        return false;
    }
    // SAFETY: TABLE requires AVX2. The 22×22 window covers all five
    // phases, including the last row without stride padding.
    unsafe { quarter_neighbours(r, dst) }
    true
}

#[target_feature(enable = "avx2")]
fn quarter_neighbours(r: Window<'_>, dst: &mut [Luma16; 5]) {
    let stride = r.plane.stride;
    let data = r.plane.data;
    let avg = |a, b| _mm_avg_epu8(a, b);
    let h = |p: usize| horizontal(&data[p - 2..]);
    let v = |p: usize| {
        debug_assert!(p >= 2 * stride && p + 3 * stride + 16 <= data.len());
        half(six(std::array::from_fn(|i| {
            // SAFETY: luma_cross verified three halo samples on all
            // sides. The first tap can be at y=-3, the last at y=18,
            // and both x=0 and x=1 have space for a full 16-byte load.
            unsafe {
                let row = data.as_ptr().add(p - 2 * stride + i * stride);
                _mm256_cvtepu8_epi16(_mm_loadu_si128(row.cast()))
            }
        })))
    };
    let mut put = |y: usize, rows: [__m128i; 5]| {
        for (out, row) in dst.iter_mut().zip(rows) {
            // SAFETY: one vector contains exactly one row of 16 bytes.
            out[y] = unsafe { std::mem::transmute::<__m128i, [u8; 16]>(row) };
        }
    };
    let sx = usize::from(r.dx == 3);
    let sy = usize::from(r.dy == 3);
    if r.dy == 0 && r.dx != 2 {
        // Adjacent rows share the vertical half sample.
        let mut up = v(r.offset(sx, 0) - stride);
        for y in 0..16 {
            let p = r.offset(0, y);
            let f = load(&data[p + sx..]);
            let right = half(h(p));
            let down = v(p + sx);
            let row = match r.dx {
                0 => [
                    f,
                    avg(f, half(h(p - 1))),
                    avg(f, right),
                    avg(f, up),
                    avg(f, down),
                ],
                1 => [avg(f, right), f, right, avg(right, up), avg(right, down)],
                _ => [avg(f, right), right, f, avg(right, up), avg(right, down)],
            };
            put(y, row);
            up = down;
        }
        return;
    }
    if r.dx == 0 && r.dy != 2 {
        for y in 0..16 {
            let p = r.offset(0, y + sy);
            let f = load(&data[p..]);
            let mid = v(r.offset(0, y));
            let mut row = [
                avg(f, mid),
                avg(half(h(p - 1)), mid),
                avg(half(h(p)), mid),
                f,
                mid,
            ];
            if sy != 0 {
                row.swap(3, 4);
            }
            put(y, row);
        }
        return;
    }

    // Keep unrounded horizontal taps for the diagonal. At an axial
    // half-pixel the two perpendicular neighbours need *two* diagonals.
    let start = r.offset(0, 0) - 2 * stride;
    let mut taps = std::array::from_fn(|i| h(start + i * stride));
    let mut left_taps = if r.dx == 0 {
        Some(std::array::from_fn(|i| h(start - 1 + i * stride)))
    } else {
        None
    };
    let mut above = if r.dy == 0 {
        Some(diagonal(std::array::from_fn(|i| {
            h(start - stride + i * stride)
        })))
    } else {
        None
    };
    for y in 0..16 {
        let p = r.offset(0, y);
        let diag = diagonal(taps);
        let hor = half(taps[2 + sy]);
        let vert = || v(p + sx);
        let mut row = match (r.dx, r.dy) {
            (2, 0) => {
                let up = above.replace(diag).unwrap();
                [
                    hor,
                    avg(hor, load(&data[p..])),
                    avg(hor, load(&data[p + 1..])),
                    avg(hor, up),
                    avg(hor, diag),
                ]
            }
            (0, 2) => {
                let left_taps = left_taps.as_mut().unwrap();
                let left = diagonal(*left_taps);
                if y != 15 {
                    left_taps.rotate_left(1);
                    left_taps[5] = h(start + (y + 6) * stride - 1);
                }
                let mid = vert();
                [
                    mid,
                    avg(mid, left),
                    avg(mid, diag),
                    avg(mid, load(&data[p..])),
                    avg(mid, load(&data[p + stride..])),
                ]
            }
            (2, 2) => [
                diag,
                avg(diag, vert()),
                avg(diag, v(p + 1)),
                avg(diag, hor),
                avg(diag, half(taps[3])),
            ],
            (2, _) => [
                avg(hor, diag),
                avg(hor, vert()),
                avg(hor, v(p + 1)),
                hor,
                diag,
            ],
            (_, 2) => {
                let mid = vert();
                [
                    avg(mid, diag),
                    mid,
                    diag,
                    avg(mid, hor),
                    avg(mid, half(taps[3])),
                ]
            }
            _ => {
                let f = load(&data[p + sx + sy * stride..]);
                let mid = vert();
                [
                    avg(hor, mid),
                    avg(f, mid),
                    avg(hor, diag),
                    avg(f, hor),
                    avg(mid, diag),
                ]
            }
        };
        if sx != 0 {
            row.swap(1, 2);
        }
        if sy != 0 {
            row.swap(3, 4);
        }
        put(y, row);
        if y != 15 {
            taps.rotate_left(1);
            taps[5] = h(start + (y + 6) * stride);
        }
    }
}

fn predict8(r: Window<'_>) -> Pixels8 {
    // Temporal direct prediction can have four distinct motion vectors.
    // Reuse the 16-wide filter's rolling taps, including its right-edge
    // scratch buffer when only the smaller footprint is addressable.
    let mut dst = [[0; 8]; 8];
    with_border(r, 8, |data, stride| {
        // SAFETY: AVX2 dispatch, with_border supplies 13 rows of 21 bytes.
        unsafe {
            rows(data, stride, [r.dx, r.dy], 8, 1, |j, v| {
                dst[j] = _mm_cvtsi128_si64(v).to_le_bytes();
                true
            })
        }
    });
    dst
}

fn predict_mb(r: Window<'_>, dst: &mut Luma16) {
    with_border(r, 16, |data, stride| {
        // SAFETY: TABLE is selected only on AVX2. Each line has 16 bytes.
        unsafe {
            rows(data, stride, [r.dx, r.dy], 16, 1, |j, v| {
                _mm_storeu_si128(dst[j].as_mut_ptr().cast(), v);
                true
            })
        }
    });
}

#[target_feature(enable = "avx2")]
fn horizontal_sads(
    samples: &[(usize, u8); 256],
    data: &[u8],
    first: usize,
    limit: u16,
) -> Option<[[u16; 2]; 16]> {
    let reach = first.checked_add(15)?;
    let bound = _mm256_set1_epi16(limit as i16);
    let mut pos = _mm256_setzero_si256();
    let mut neg = pos;
    for group in samples.as_chunks::<16>().0 {
        for &(at, sample) in group {
            let left = data.get(at.checked_sub(reach)?..)?.first_chunk::<16>()?;
            let right = data.get(at.checked_add(first)?..)?.first_chunk::<16>()?;
            let row = _mm256_set_m128i(load(left), load(right));
            let src = _mm256_set1_epi8(sample as i8);
            let delta = _mm256_or_si256(_mm256_subs_epu8(src, row), _mm256_subs_epu8(row, src));
            // Each lane sums at most 256 * 255, which fits in u16.
            pos = _mm256_add_epi16(pos, _mm256_cvtepu8_epi16(_mm256_castsi256_si128(delta)));
            neg = _mm256_add_epi16(
                neg,
                _mm256_cvtepu8_epi16(_mm256_extracti128_si256::<1>(delta)),
            );
        }
        let gap = _mm256_subs_epu16(bound, _mm256_min_epu16(pos, neg));
        if _mm256_testz_si256(gap, gap) == 1 {
            return Some([[limit; 2]; 16]);
        }
    }
    // Increasing distance runs backwards through the negative offsets.
    let cap = |v| {
        // SAFETY: a full vector is exactly 16 unsigned word sums.
        unsafe { std::mem::transmute::<__m256i, [u16; 16]>(_mm256_min_epu16(bound, v)) }
    };
    let (right, left) = (cap(pos), cap(neg));
    Some(std::array::from_fn(|i| [right[i], left[15 - i]]))
}

#[target_feature(enable = "avx2")]
fn tile_search(samples: [u8; 16], area: Window<'_>, mut limit: u8) -> [i32; 2] {
    let stride = area.plane.stride;
    let data = area.plane.data;
    let top = area.row.saturating_sub(16);
    let bottom = (area.row + 16).min(area.plane.height - 16);
    let mut best = [0, 0];
    let source = load(&samples);
    for y in top..=bottom {
        let offset = y * stride + area.col;
        let mut sums = _mm256_setzero_si256();
        let mut tail = _mm_setzero_si128();
        for j in 0..4 {
            let p = offset + (2 + 4 * j) * stride;
            let row = &data[p..][..48];
            // One byte per horizontal displacement. Saturation cannot hide
            // any improvement because even the initial bound fits in u8.
            for i in 0..4 {
                let v = _mm256_set1_epi8(samples[4 * j + i] as i8);
                // SAFETY: the last vector covers bytes 14..=45 in this row.
                let r = unsafe { _mm256_loadu_si256(row.as_ptr().add(2 + 4 * i).cast()) };
                let diff = _mm256_or_si256(_mm256_subs_epu8(v, r), _mm256_subs_epu8(r, v));
                sums = _mm256_adds_epu8(sums, diff);
            }
            // The rightmost (+16) candidate follows all 32 vector lanes.
            let last = _mm_shuffle_epi8(
                load(&row[32..]),
                _mm_setr_epi8(2, 6, 10, 14, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1),
            );
            tail = _mm_alignr_epi8::<4>(last, tail);
        }
        let dy = y.wrapping_sub(area.row) as i32;
        let gap = _mm256_subs_epu8(_mm256_set1_epi8(limit as i8), sums);
        if _mm256_testz_si256(gap, gap) == 0 {
            // SAFETY: a full register contains exactly 32 byte costs.
            let costs = unsafe { std::mem::transmute::<__m256i, [u8; 32]>(sums) };
            for (i, sad) in costs.into_iter().enumerate() {
                if sad < limit {
                    limit = sad;
                    best = [i as i32 - 16, dy];
                }
            }
        }
        let last = distance(source, tail);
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

// Load each source row once and keep independent accumulators for
// the four directions. Each partial sum is at most 16 * 8 * 255.
#[target_feature(enable = "avx2")]
fn diamond(src: Plane8<'_>, area: Window<'_>, step: usize) -> [u32; 4] {
    let stride = area.plane.stride;
    // The dispatch API provides the centre and verifies all four margins.
    let offset = area.offset(0, 0) - step * stride - step;
    let mut sums = [_mm_setzero_si128(); 4];
    let offsets = [
        step * stride,
        step * stride + step * 2,
        step,
        2 * step * stride + step,
    ];
    for y in 0..16 {
        // SAFETY: src is a validated 16×16 plane. All four 16×16 reads
        // fit the validated (16+2*step) square, even on a short last row.
        unsafe {
            let a = _mm_loadu_si128(src.data.as_ptr().add(y * src.stride).cast());
            let row = area.plane.data.as_ptr().add(offset + y * stride);
            for k in 0..4 {
                let b = _mm_loadu_si128(row.add(offsets[k]).cast());
                sums[k] = _mm_add_epi32(sums[k], _mm_sad_epu8(a, b));
            }
        }
    }
    let [l, r, u, d] = sums;
    let pair = |a, b| _mm_add_epi32(_mm_unpacklo_epi32(a, b), _mm_unpackhi_epi32(a, b));
    let result = _mm_unpacklo_epi64(pair(l, r), pair(u, d));
    // SAFETY: the register contains exactly four u32 totals.
    unsafe { std::mem::transmute::<__m128i, [u32; 4]>(result) }
}

// Keep the even columns of four even rows in one XMM register.
#[target_feature(enable = "avx2")]
unsafe fn sparse_tile(ptr: *const u8, stride: usize) -> __m128i {
    // SAFETY: callers provide an 8×8 tile with the indicated row stride.
    let row = |j: usize| unsafe { _mm_loadl_epi64(ptr.add(j * stride).cast()) };
    let pair = |a, b| _mm_and_si128(_mm_unpacklo_epi64(row(a), row(b)), _mm_set1_epi16(255));
    _mm_packus_epi16(pair(0, 2), pair(4, 6))
}

#[target_feature(enable = "avx2")]
fn quadrants(src: &Luma16, area: Window<'_>) -> [[i32; 2]; 4] {
    let stride = area.plane.stride;
    std::array::from_fn(|i| {
        let (x, y) = (i % 2 * 8, i / 2 * 8);
        // SAFETY: (x,y) is one of the four 8×8 tiles of the 16×16 input.
        let source = unsafe { sparse_tile(src.as_ptr().cast::<u8>().add(y * 16 + x), 16) };
        let base = area.offset(x, y);
        let sad = |[dx, dy]: [i32; 2]| {
            let index = base + (7 + dy) as usize * stride + (7 + dx) as usize;
            // SAFETY: the initial centre and three step lengths bound
            // |dx| and |dy| by 7. Last byte is within the checked 30×30
            // region even for the bottom-right tile and a short last row.
            let candidate = unsafe { sparse_tile(area.plane.data.as_ptr().add(index), stride) };
            distance(source, candidate)
        };
        let mut best = [0, 0];
        let mut score = sad(best);
        for step in [4, 2, 1] {
            if score == 0 {
                break;
            }
            let [a, b] = best;
            let positions = [[a - step, b], [a + step, b], [a, b - step], [a, b + step]];
            // Evaluate all four independent distances before selecting the
            // winner. Strict comparison preserves the scalar tie order.
            let scores = positions.map(sad);
            for (position, cost) in positions.into_iter().zip(scores) {
                if cost < score {
                    score = cost;
                    best = position;
                }
            }
        }
        best
    })
}

// Staggered rows contain eight samples. Pack opposite directions into
// separate 64-bit halves so PSADBW sums both at once. The quarter samples
// on these axes are averages of the centre and the same filtered halves.
#[target_feature(enable = "avx2")]
fn cross<const N: usize>(src: Plane8<'_>, r: Window<'_>) -> [u32; N] {
    let stride = r.plane.stride;
    let data = &r.plane.data[r.offset(0, 0) - 3 * stride - 3..];
    // The dispatch checks a full 16×16 source and a 22×22 reference.
    // Each load is exactly 16 bytes, including on an unpadded last row.
    let input = |y: usize| {
        debug_assert!(y <= 14);
        // SAFETY: the sampled source rows are 0, 2, ..., 14.
        unsafe { _mm_loadu_si128(src.data.as_ptr().add(y * src.stride).cast()) }
    };
    let row_pair = |y: usize, x: usize, shift: usize| {
        debug_assert!(y <= 18 && x <= 5 && shift <= 1);
        debug_assert!((y + 2) * stride + x + shift + 16 <= data.len());
        // SAFETY: y <= 18, x <= 5 and shift <= 1. The second load ends
        // at most at column 21 of row 20 within the validated footprint.
        unsafe {
            let row = data.as_ptr().add(y * stride + x);
            _mm256_set_m128i(
                _mm_loadu_si128(row.add(2 * stride + shift).cast()),
                _mm_loadu_si128(row.cast()),
            )
        }
    };
    let mut sums = [_mm256_setzero_si256(); 7];
    // Each iteration covers two sampled lines. Even columns are selected
    // on the first, odd columns on the second.
    let select = |v| {
        _mm256_shuffle_epi8(
            v,
            _mm256_setr_epi8(
                0, -1, 2, -1, 4, -1, 6, -1, 8, -1, 10, -1, 12, -1, 14, -1, 1, -1, 3, -1, 5, -1, 7,
                -1, 9, -1, 11, -1, 13, -1, 15, -1,
            ),
        )
    };
    for y in (0..16).step_by(4) {
        let a = select(_mm256_set_m128i(input(y + 2), input(y)));
        let a = _mm256_packus_epi16(a, a);
        let pair_load = |i| row_pair(y + 3, i, 1);
        let h = |x: usize| {
            let pair = |i: usize, a: i8, b: i8| {
                let w = i16::from_le_bytes([a as u8, b as u8]);
                _mm256_maddubs_epi16(pair_load(x + i), _mm256_set1_epi16(w))
            };
            _mm256_add_epi16(
                _mm256_add_epi16(pair(0, 1, -5), pair(2, 20, 20)),
                pair(4, -5, 1),
            )
        };
        let round = |v| _mm256_srai_epi16::<5>(_mm256_add_epi16(v, _mm256_set1_epi16(16)));
        let horizontal = _mm256_packus_epi16(round(h(0)), round(h(1)));
        let rows: [__m256i; 7] = std::array::from_fn(|i| select(row_pair(y + i, 3, 0)));
        let centre = _mm256_packus_epi16(rows[3], rows[3]);
        let vertical = _mm256_packus_epi16(
            round(six([rows[0], rows[1], rows[2], rows[3], rows[4], rows[5]])),
            round(six([rows[1], rows[2], rows[3], rows[4], rows[5], rows[6]])),
        );
        for (sum, v) in sums.iter_mut().zip([
            centre,
            horizontal,
            vertical,
            _mm256_avg_epu8(centre, horizontal),
            _mm256_avg_epu8(centre, vertical),
        ]) {
            *sum = _mm256_add_epi64(*sum, _mm256_sad_epu8(a, v));
        }
        if N == 13 {
            let side = |x| _mm256_and_si256(pair_load(x), _mm256_set1_epi16(255));
            let h = _mm256_avg_epu8(horizontal, _mm256_packus_epi16(side(2), side(4)));
            let v = _mm256_avg_epu8(vertical, _mm256_packus_epi16(rows[2], rows[4]));
            sums[5] = _mm256_add_epi64(sums[5], _mm256_sad_epu8(a, h));
            sums[6] = _mm256_add_epi64(sums[6], _mm256_sad_epu8(a, v));
        }
    }
    // Combine the two staggered rows only once, after all eight rows.
    let sums =
        sums.map(|v| _mm_add_epi64(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v)));
    let mut out = [0; N];
    out[0] = _mm_cvtsi128_si32(sums[0]) as u32;
    for (pair, v) in out[1..].as_chunks_mut::<2>().0.iter_mut().zip(&sums[1..]) {
        pair[0] = _mm_cvtsi128_si32(*v) as u32;
        pair[1] = _mm_extract_epi32::<2>(*v) as u32;
    }
    out
}

fn sad(src: Plane8<'_>, r: Window<'_>, sampling: Sampling, limit: u32) -> u32 {
    if src.width != 16 {
        return super::fractional_sad(src, r, sampling, limit);
    }
    // SAFETY: TABLE is selected only after AVX2 detection.
    unsafe { score(src, r, sampling, limit) }
}

#[target_feature(enable = "avx2")]
fn score(src: Plane8<'_>, r: Window<'_>, sampling: Sampling, limit: u32) -> u32 {
    let mut total = 0;
    let step = if sampling == Sampling::Full { 1 } else { 2 };
    let mut accumulate = |y: usize, b: __m128i| {
        let a = load(&src.data[y * src.stride..]);
        let b = if step == 1 {
            b
        } else {
            let mask = if y & 2 == 0 { 255 } else { -256 };
            _mm_blendv_epi8(a, b, _mm_set1_epi16(mask))
        };
        total += distance(a, b);
        total < limit
    };
    if r.integer() {
        // The staggered integer seed needs no halo, even at the edge.
        for y in (0..src.height).step_by(step) {
            if !accumulate(y, load(&r.plane.data[r.offset(0, y)..])) {
                break;
            }
        }
    } else {
        with_border(r, src.height, |data, stride| {
            rows(data, stride, [r.dx, r.dy], src.height, step, accumulate);
        });
    }
    total.min(limit)
}

//! Compare both function tables against direct pixel formulas, including
//! discontiguous rows and borders with no accessible byte after the last pixel.
#![cfg(not(target_arch = "wasm32"))]
use proptest::prelude::*;
use wmedia_core::Plane;
use wmedia_dsp::h264::{BlockFns, DspFns, Plane8, Sampling};

const SIDE: usize = 23;
const STRIDE: usize = 29;
const LEN: usize = STRIDE * (SIDE - 1) + SIDE;

fn view(data: &[u8], stride: usize, w: usize, h: usize) -> Plane8<'_> {
    Plane8::new(Plane { data, stride }, w, h).unwrap()
}

fn pixel(data: &[u8], x: i32, y: i32) -> i32 {
    let clamp = |i: i32| i.clamp(0, SIDE as i32 - 1) as usize;
    i32::from(data[clamp(y) * STRIDE + clamp(x)])
}

// Independent half-pel lattice. Compute diagonals as a 36-term dot product.
fn luma(data: &[u8], x: usize, y: usize) -> i32 {
    let (a, b) = ((x / 4) as i32, (y / 4) as i32);
    let taps = [1, -5, 20, 20, -5, 1];
    let half = |i: i32, j: i32| {
        let mut sum = 0;
        for (r, fy) in taps.iter().enumerate() {
            for (c, fx) in taps.iter().enumerate() {
                let weight = |phase, index, f| {
                    if phase == 2 {
                        f
                    } else if index == 2 + phase / 4 {
                        32
                    } else {
                        0
                    }
                };
                let w = weight(i, c as i32, *fx) * weight(j, r as i32, *fy);
                sum += w * pixel(data, a + c as i32 - 2, b + r as i32 - 2);
            }
        }
        ((sum + 512) >> 10).clamp(0, 255)
    };
    let (dx, dy) = ((x % 4) as i32, (y % 4) as i32);
    if dx % 2 == 0 && dy % 2 == 0 {
        return half(dx, dy);
    }
    let (first, second) = if dx % 2 != 0 && dy % 2 != 0 {
        (half(2, dy / 2 * 4), half(dx / 2 * 4, 2))
    } else {
        (half(dx & !1, dy & !1), half((dx + 1) & !1, (dy + 1) & !1))
    };
    (first + second + 1) / 2
}

fn chroma(data: &[u8], x: usize, y: usize) -> i32 {
    let (a, b) = ((x / 8) as i32, (y / 8) as i32);
    let (dx, dy) = ((x % 8) as i32, (y % 8) as i32);
    let p = pixel(data, a, b) * (8 - dx) * (8 - dy)
        + pixel(data, a + 1, b) * dx * (8 - dy)
        + pixel(data, a, b + 1) * (8 - dx) * dy
        + pixel(data, a + 1, b + 1) * dx * dy;
    (p + 32) / 64
}

#[test]
fn chroma_macroblock_matches_every_phase_including_short_last_row() {
    let data: Vec<_> = (0..LEN).map(|i| ((i * 31) ^ (i * i / 7)) as u8).collect();
    let reference = view(&data, STRIDE, SIDE, SIDE);
    for table in [DspFns::portable(), DspFns::detect()] {
        for (x, y) in [(0, 0), (14, 14), (15, 15), (15, 7), (3, 15)] {
            for phase in 0..64 {
                let (a, b) = (x * 8 + phase % 8, y * 8 + phase / 8);
                let expected = std::array::from_fn(|k| {
                    std::array::from_fn(|i| {
                        chroma(
                            &data,
                            a + 8 * (4 * (k % 2) + i % 4),
                            b + 8 * (4 * (k / 2) + i / 4),
                        )
                    })
                });
                assert_eq!(table.chroma_blocks(reference, [a, b]), Some(expected));
            }
        }
        assert_eq!(table.chroma_8x8(reference, [16 * 8, 0]), None);
        assert_eq!(table.chroma_8x8(reference, [0, 16 * 8]), None);
    }
}

#[test]
fn chroma_dc_is_separate_and_only_ac_tiles_are_written() {
    // Tile constants exercise signed DC. Add an asymmetric impulse to
    // each requested tile to cover all combinations of AC mask bits.
    let pred = [[128; 8]; 8];
    for mask in 0..16u8 {
        let mut src =
            std::array::from_fn(|y| std::array::from_fn(|x| [0, 100, 133, 255][y / 4 * 2 + x / 4]));
        for i in 0..4 {
            if mask & (1 << i) != 0 {
                src[i / 2 * 4 + 1][i % 2 * 4 + 2] ^= 255;
            }
        }
        let q = wmedia_dsp::h264::Quant4::new([13107, 8066, 5243], 15).unwrap();
        for table in [DspFns::portable(), DspFns::detect()] {
            let mut out = [[i32::MIN; 16]; 4];
            let (dc, bits) = table.chroma_levels(&src, &pred, q, &mut out);
            assert_eq!(bits, mask);
            let mut raw = [[i32::MIN; 16]; 4];
            assert_eq!(
                table.chroma_candidates(&src, &pred, q, &mut raw),
                (dc, bits)
            );
            for i in 0..4 {
                let block = std::array::from_fn::<_, 16, _>(|j| {
                    i32::from(src[i / 2 * 4 + j / 4][i % 2 * 4 + j % 4]) - 128
                });
                assert_eq!(dc[i], block.iter().sum::<i32>());
                if mask & (1 << i) == 0 {
                    assert_eq!(out[i], [i32::MIN; 16]);
                    assert_eq!(raw[i], [i32::MIN; 16]);
                } else {
                    let mut coeff = wmedia_dsp::h264::forward(block);
                    coeff[0] = 0;
                    assert_eq!(raw[i], coeff);
                    assert_eq!(out[i][0], 0);
                    assert!(out[i][1..].iter().any(|&v| v != 0));
                }
            }
        }
    }
}

#[test]
fn every_interpolation_phase_at_borders_and_interior() {
    let data: Vec<_> = (0..LEN).map(|i| ((i * 101) ^ (i * i / 11)) as u8).collect();
    let reference = view(&data, STRIDE, SIDE, SIDE);
    for table in [DspFns::portable(), DspFns::detect()] {
        for (x, y) in [(0, 0), (19, 19), (0, 19), (19, 0), (7, 6)] {
            for phase in 0..64 {
                let (a, b) = (x * 8 + phase % 8, y * 8 + phase / 8);
                let expected =
                    std::array::from_fn(|i| chroma(&data, a + 8 * (i % 4), b + 8 * (i / 4)));
                assert_eq!(table.chroma_4x4(reference, [a, b]), Some(expected));
                let (a8, b8) = (x.min(15) * 8 + phase % 8, y.min(15) * 8 + phase / 8);
                let plane = std::array::from_fn(|j| {
                    std::array::from_fn(|i| chroma(&data, a8 + 8 * i, b8 + 8 * j) as u8)
                });
                assert_eq!(table.chroma_8x8(reference, [a8, b8]), Some(plane));
                if phase < 16 {
                    let (a, b) = (x * 4 + phase % 4, y * 4 + phase / 4);
                    let expected =
                        std::array::from_fn(|i| luma(&data, a + 4 * (i % 4), b + 4 * (i / 4)));
                    assert_eq!(table.luma_4x4(reference, [a, b]), Some(expected));
                }
            }
        }
    }
}

#[test]
fn luma8_matches_six_tap_lattice_with_and_without_wide_padding() {
    let data: Vec<_> = (0..LEN).map(|i| ((i * 193) ^ (i * i / 3)) as u8).collect();
    let reference = view(&data, STRIDE, SIDE, SIDE);
    // At x=4 a full 21-byte filter row just fits. At x=12 only the
    // 13-byte footprint fits. Both touch the short final row at y=12.
    for (x, y) in [(0, 0), (2, 2), (4, 12), (5, 6), (12, 12), (15, 15)] {
        for phase in 0..16 {
            let a = 4 * x + phase % 4;
            let b = 4 * y + phase / 4;
            let expected = std::array::from_fn(|j| {
                std::array::from_fn(|i| luma(&data, a + 4 * i, b + 4 * j) as u8)
            });
            for dsp in [DspFns::portable(), DspFns::detect()] {
                assert_eq!(dsp.luma_8x8(reference, [a, b]), Some(expected));
            }
        }
    }
}

#[test]
fn chroma_dc_is_unrounded_and_only_ac_sets_the_mask() {
    let pred = [[128; 8]; 8];
    let q = wmedia_dsp::h264::Quant4::new([13107, 8066, 5243], 15).unwrap();
    for dsp in [DspFns::portable(), DspFns::detect()] {
        let mut src =
            std::array::from_fn(|y| std::array::from_fn(|x| [0, 127, 129, 255][y / 4 * 2 + x / 4]));
        let mut blocks = [[-1; 16]; 4];
        let (dc, mask) = dsp.chroma_levels(&src, &pred, q, &mut blocks);
        assert_eq!(dc, [-2048, -16, 16, 2032]);
        assert_eq!(mask, 0);
        assert_eq!(blocks, [[-1; 16]; 4]);
        src[5][1] = 0;
        let (dc, mask) = dsp.chroma_levels(&src, &pred, q, &mut blocks);
        assert_eq!(dc, [-2048, -16, -113, 2032]);
        assert_eq!(mask, 4);
        assert_eq!(blocks[2][0], 0);
        assert!(blocks[2][1..].iter().any(|&v| v != 0));
    }
}

#[test]
fn fractional_sad_uses_only_the_required_rows() {
    let dsp = DspFns::detect();
    let portable = DspFns::portable();
    for height in [1, 2, 3, 7, 14, 15, 16] {
        let input: Vec<_> = (0..(height - 1) * 19 + 16)
            .map(|i| (i * 29 + 67) as u8)
            .collect();
        let src = view(&input, 19, 16, height);
        // The interior case has exactly the 21 columns and height + 5
        // rows required by the filter. The corners need edge replication.
        for stride in [21, 27] {
            let pixels: Vec<_> = (0..(height + 4) * stride + 21)
                .map(|i| ((i * 97) ^ (i * i / 19)) as u8)
                .collect();
            let reference = view(&pixels, stride, 21, height + 5);
            for base in [0, 8, 20] {
                for phase in 1..16 {
                    let pos = [base + phase % 4, base + phase / 4];
                    for sampling in [Sampling::Full, Sampling::Staggered] {
                        let exact = portable
                            .luma_sad(src, reference, pos, sampling, u32::MAX)
                            .unwrap();
                        for cap in [exact / 2, exact + 1] {
                            assert_eq!(
                                dsp.luma_sad(src, reference, pos, sampling, cap),
                                Some(exact.min(cap)),
                                "height {height}, stride {stride}, position {pos:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn staggered_cross_requires_complete_blocks_and_halo() {
    let pixels = [255; 22 * 22];
    let source = view(&pixels, 16, 16, 16);
    let reference = view(&pixels, 22, 22, 22);
    let dsp = DspFns::detect();
    for position in [[2, 3], [3, 2], [3, 4], [4, 3], [usize::MAX, 3]] {
        assert_eq!(dsp.staggered_cross(source, reference, position), None);
    }
    assert_eq!(
        dsp.staggered_cross(view(&pixels, 16, 16, 15), reference, [3, 3]),
        None
    );
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        let black = [0; 256];
        assert_eq!(
            dsp.staggered_cross(view(&black, 16, 16, 16), reference, [3, 3]),
            Some([64 * 255; 9])
        );
    }
}

#[test]
fn weak_filter_mixed_lanes_on_tightly_packed_edges() {
    // Include opposite gradients, a disabled line and an asymmetric
    // neighbour test. Each line must be independent after transposition.
    let lines = [
        [0, 0, 1, 2, 20, 21, 22, 23],
        [255, 255, 254, 253, 235, 234, 233, 232],
        [0, 0, 0, 0, 255, 255, 255, 255],
        [1, 10, 96, 97, 103, 108, 105, 99],
    ];
    for vertical in [false, true] {
        let stride = if vertical { 8 } else { 4 };
        let original: [u8; 32] = std::array::from_fn(|i| {
            if vertical {
                lines[i / 8][i % 8]
            } else {
                lines[i % 4][i / 4]
            }
        });
        for qp in 16..=51 {
            for strength in 1..=3 {
                let mut expected = original;
                let mut actual = original;
                DspFns::portable()
                    .weak_luma(&mut expected, stride, vertical, qp, strength)
                    .unwrap();
                DspFns::detect()
                    .weak_luma(&mut actual, stride, vertical, qp, strength)
                    .unwrap();
                assert_eq!(actual, expected, "{vertical} {qp} {strength}");
            }
        }
    }
}

#[test]
fn selects_expected_motion_table() {
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    let neon = std::arch::is_aarch64_feature_detected!("neon");
    #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
    let neon = false;
    #[cfg(target_arch = "x86_64")]
    let avx2 = std::is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    let avx2 = false;
    assert_eq!(
        !std::ptr::eq(DspFns::detect(), DspFns::portable()),
        neon || avx2
    );
}

fn check_interior(data: &[u8], src: &[u8], height: usize, limit: u32) {
    let portable = DspFns::portable();
    let detected = DspFns::detect();
    // Exactly the required halo, with the last tap on the final byte.
    let reference = view(data, 21, 21, height + 5);
    let source = view(src, 16, 16, height);
    for phase in 0..16 {
        let pos = [8 + phase % 4, 8 + phase / 4];
        for sampling in [Sampling::Full, Sampling::Staggered] {
            let exact = portable
                .luma_sad(source, reference, pos, sampling, u32::MAX)
                .unwrap();
            for cap in [0, limit, exact.saturating_sub(1), exact, u32::MAX] {
                assert_eq!(
                    detected.luma_sad(source, reference, pos, sampling, cap),
                    Some(exact.min(cap)),
                    "phase {phase}, height {height}, {sampling:?}, limit {cap}"
                );
            }
        }
        if height == 16 {
            let mut predicted = [[0; 16]; 16];
            let mut expected = [[0; 16]; 16];
            detected.luma_16x16(reference, pos, &mut predicted).unwrap();
            portable.luma_16x16(reference, pos, &mut expected).unwrap();
            assert_eq!(predicted, expected, "phase {phase}");
        }
        // Move the 4×4 prediction to the last possible interior origin.
        if height >= 4 {
            let bottom = [pos[0] + 12 * 4, pos[1] + (height - 4) * 4];
            assert_eq!(
                detected.luma_4x4(reference, bottom),
                portable.luma_4x4(reference, bottom)
            );
        }
    }
}

#[test]
fn variance_uses_only_visible_pixels_and_rounds_once() {
    for dsp in [DspFns::portable(), DspFns::detect()] {
        let mut samples = [255; 15 * 19 + 16];
        assert_eq!(dsp.luma_variance(view(&samples, 19, 16, 16)), Some(0));
        for row in samples.chunks_mut(19) {
            row[..8].fill(0);
        }
        assert_eq!(dsp.luma_variance(view(&samples, 19, 16, 16)), Some(16256));
        assert_eq!(dsp.luma_variance(view(&samples, 19, 8, 7)), Some(0));
        assert_eq!(dsp.luma_variance(view(&samples, 19, 17, 1)), None);
        assert_eq!(dsp.luma_variance(view(&samples, 1, 1, 17)), None);
    }
}

#[test]
fn gradient_offset_recovers_quarter_steps_and_rejects_missing_information() {
    // Use linearly independent gradients divisible by eight to synthesize
    // exact samples of the model, with only the required one-pixel margin.
    let data: [u8; 18 * 18] = std::array::from_fn(|i| (80 + 8 * (i % 18 % 5 + i / 18 % 6)) as u8);
    let reference = view(&data, 18, 18, 18);
    for dsp in [DspFns::portable(), DspFns::detect()] {
        for dx in -4i32..=4 {
            for dy in -4i32..=4 {
                let src: [u8; 256] = std::array::from_fn(|i| {
                    let k = 19 + i % 16 + 18 * (i / 16);
                    let get = |index: usize| i32::from(data[index]);
                    let gx = get(k + 1) - get(k - 1);
                    let gy = get(k + 18) - get(k - 18);
                    (get(k) + (dx * gx + dy * gy) / 8) as u8
                });
                let tile = view(&src, 16, 16, 16);
                assert_eq!(
                    dsp.gradient_offset(tile, reference, [1, 1]),
                    Some([dx.clamp(-3, 3), dy.clamp(-3, 3)])
                );
            }
        }
        let src = view(&data, 18, 16, 16);
        for pos in [[0, 1], [1, 0], [2, 1], [1, 2], [usize::MAX, 1]] {
            assert_eq!(dsp.gradient_offset(src, reference, pos), None);
        }
        let ramp: [u8; 18 * 18] = std::array::from_fn(|i| (i % 18 + i / 18) as u8);
        assert_eq!(
            dsp.gradient_offset(src, view(&ramp, 18, 18, 18), [1, 1]),
            None
        );
        assert_eq!(
            dsp.gradient_offset(view(&data, 18, 16, 15), reference, [1, 1]),
            None
        );
    }
}

#[test]
fn satd_dc_combines_signed_quadrant_residuals_before_penalizing() {
    let a = [[128; 16]; 16];
    let mut b = a;
    for (y, row) in b.iter_mut().enumerate() {
        for (x, v) in row.iter_mut().enumerate() {
            *v = match (y / 8, x / 8) {
                (0, 0) => 0,
                (0, 1) => 255,
                (1, 0) if x < 4 => 64,
                (1, 0) => 192,
                _ => 128,
            };
        }
    }
    b[15][15] += 7;
    for dsp in [DspFns::portable(), DspFns::detect()] {
        let satd = dsp.satd_16x16(&a, &b);
        let cost = dsp.satd_dc_16x16(&a, &b);
        assert_eq!(cost, [satd[0] + 2048, satd[1] + 2032, satd[2], satd[3] + 1]);
        assert_eq!(cost, dsp.satd_dc_16x16(&b, &a));
        assert_eq!(
            dsp.satd_dc_16x16(&[[0; 16]; 16], &[[255; 16]; 16]),
            [12240; 4]
        );
    }
}

#[test]
fn extreme_filter_inputs() {
    let src: [u8; 256] = std::array::from_fn(|i| (i * 107) as u8);
    for value in [0, 255] {
        check_interior(&[value; 441], &src, 16, 32768);
        // Align an extreme pattern with the positive and negative products
        // of the diagonal filter to exercise the full intermediate range.
        let positive = |i: usize| !matches!(i % 6, 1 | 4);
        let data: [u8; 441] = std::array::from_fn(|i| {
            if positive(i % 21) == positive(i / 21) {
                value
            } else {
                255 - value
            }
        });
        check_interior(&data, &src, 16, 1071);
    }
}

#[test]
fn diagonal_rounds_once_at_every_output_transition() {
    // The first and third taps of the 6×6 kernel have weights +1 and +20.
    // Their changes contribute ±(12 + 20×25) before the final shift.
    for low in 0..255i32 {
        let sign = if low < 128 { 1 } else { -1 };
        let base = if sign == 1 { low } else { low + 1 };
        for delta in [-1, 0, 1] {
            let mut data = [base as u8; 441];
            data[0] = (base + 12 * sign + delta) as u8;
            data[2] = (base + 25 * sign) as u8;
            let plane = view(&data, 21, 21, 21);
            let mut out = [[0; 16]; 16];
            DspFns::detect()
                .luma_16x16(plane, [10, 10], &mut out)
                .unwrap();
            assert_eq!(out[0][0], (low + i32::from(delta >= 0)) as u8);
        }
    }
}

proptest! {
    #[test]
    fn chroma_batch_matches_portable(
        src in prop::array::uniform8(prop::array::uniform8(any::<u8>())),
        pred in prop::array::uniform8(prop::array::uniform8(any::<u8>())),
        mul in prop::array::uniform3(0..=i16::MAX), shift in 15..=23u32,
    ) {
        let q = wmedia_dsp::h264::Quant4::new(mul, shift).unwrap();
        let mut expected = [[i32::MIN; 16]; 4];
        let mut actual = expected;
        prop_assert_eq!(DspFns::portable().chroma_levels(&src, &pred, q, &mut expected),
            DspFns::detect().chroma_levels(&src, &pred, q, &mut actual));
        prop_assert_eq!(actual, expected);
        prop_assert_eq!(DspFns::portable().chroma_candidates(&src, &pred, q, &mut expected),
            DspFns::detect().chroma_candidates(&src, &pred, q, &mut actual));
        prop_assert_eq!(actual, expected);
    }

    #[test]
    fn macroblock_kernels_match_portable(
        data in prop::collection::vec(any::<u8>(), LEN),
        pixels in prop::collection::vec(any::<u8>(), 256),
        x in 0..32usize, y in 0..32usize,
        mul in prop::array::uniform3(0..=i16::MAX), shift in 15..=23u32,
    ) {
        let plane = view(&data, STRIDE, SIDE, SIDE);
        let src = std::array::from_fn(|j| std::array::from_fn(|i| pixels[j * 16 + i]));
        let portable = DspFns::portable();
        let detected = DspFns::detect();
        let tile = view(&data[x..], STRIDE, 16, 16);
        prop_assert_eq!(portable.luma_variance(tile), detected.luma_variance(tile));
        let mut a = [[0; 16]; 16];
        let mut b = [[255; 16]; 16];
        portable.luma_16x16(plane, [x, y], &mut a).unwrap();
        detected.luma_16x16(plane, [x, y], &mut b).unwrap();
        prop_assert_eq!(a, b);
        let source = view(&pixels,16,16,16);
        let pos = [1 + x%6, 1 + y%6];
        prop_assert_eq!(portable.gradient_offset(source,plane,pos),detected.gradient_offset(source,plane,pos));
        if let Some(costs) = detected.staggered_cross(source,plane,[3,3]) {
            let positions = [[12,12],[10,12],[14,12],[12,10],[12,14],[11,12],[13,12],[12,11],[12,13]];
            for (pos,sad) in positions.into_iter().zip(costs) {
                prop_assert_eq!(portable.luma_sad(source,plane,pos,Sampling::Staggered,u32::MAX),Some(sad));
            }
        }
        if let Some(costs) = detected.axial_costs(source,plane,[3,3]) {
            let positions = [[12,12],[11,12],[10,12],[9,12],[13,12],[14,12],[15,12],
                             [12,11],[12,10],[12,9],[12,13],[12,14],[12,15]];
            for (pos,sad) in positions.into_iter().zip(costs) {
                prop_assert_eq!(portable.luma_sad(source,plane,pos,Sampling::Staggered,u32::MAX),Some(u32::from(sad)));
            }
        }
        let left = data[..16].first_chunk().unwrap();
        let top = data[16..].first_chunk().unwrap();
        let full = portable.intra_satd_16x16(&src, left, top, u32::MAX);
        for cap in [0, full / 2, full, u32::MAX] {
            prop_assert_eq!(detected.intra_satd_16x16(&src, left, top, cap), full.min(cap));
        }
        prop_assert_eq!(portable.satd_16x16(&src, &a), detected.satd_16x16(&src, &b));
        prop_assert_eq!(portable.satd_dc_16x16(&src, &a), detected.satd_dc_16x16(&src, &b));
        prop_assert_eq!(portable.scaled_rms_16x16(&src, &a), detected.scaled_rms_16x16(&src, &b));
        let q = wmedia_dsp::h264::Quant4::new(mul, shift).unwrap();
        let mut expected = [[i32::MIN; 16]; 16];
        let mut actual = expected;
        let mask = portable.inter_levels(&src, &a, q, &mut expected);
        prop_assert_eq!(detected.inter_levels(&src, &b, q, &mut actual), mask);
        prop_assert_eq!(actual, expected);
        let chroma = |p: &[[u8;16];16]| std::array::from_fn(|j| std::array::from_fn(|i| p[j][i]));
        let mut expected = [[i32::MIN;16];4];
        let mut actual = expected;
        let dc_mask = portable.chroma_levels(&chroma(&src),&chroma(&a),q,&mut expected);
        prop_assert_eq!(detected.chroma_levels(&chroma(&src),&chroma(&b),q,&mut actual),dc_mask);
        prop_assert_eq!(actual, expected);
    }

    #[test]
    fn full_width_all_phases(
        data in prop::collection::vec(any::<u8>(), 441),
        src in prop::collection::vec(any::<u8>(), 256),
        height in 1..=16usize,
        limit in 0..=65280u32,
    ) {
        check_interior(&data, &src, height, limit);
    }

    #[test]
    fn cropped_motion_cost(
        data in prop::collection::vec(any::<u8>(), LEN),
        src in prop::collection::vec(any::<u8>(), 19 * 16),
        width in 1..=16usize, height in 1..=16usize,
        x in 0..32usize, y in 0..32usize,
        limit in 0..=65280u32,
    ) {
        let reference = view(&data, STRIDE, SIDE, SIDE);
        let source = view(&src[..(height - 1) * 19 + width], 19, width, height);
        for sampling in [Sampling::Staggered, Sampling::Full] {
            let mut sad = 0;
            for j in 0..height {
                for i in 0..width {
                    if sampling == Sampling::Staggered && (j % 2 != 0 || i % 2 != j / 2 % 2) {
                        continue;
                    }
                    sad += i32::from(src[j * 19 + i]).abs_diff(luma(&data, x + i * 4, y + j * 4));
                }
            }
            for table in [DspFns::portable(), DspFns::detect()] {
                for cap in [0, limit, sad.saturating_sub(1), sad, u32::MAX] {
                    prop_assert_eq!(
                        table.luma_sad(source, reference, [x, y], sampling, cap),
                        Some(sad.min(cap))
                    );
                }
            }
        }
    }

    #[test]
    fn random_prediction(
        data in prop::collection::vec(any::<u8>(), LEN),
        x in 0..160usize, y in 0..160usize,
    ) {
        let reference = view(&data, STRIDE, SIDE, SIDE);
        let y4 = std::array::from_fn(|i| luma(&data, x / 2 + 4 * (i % 4), y / 2 + 4 * (i / 4)));
        let uv4 = std::array::from_fn(|i| chroma(&data, x + 8 * (i % 4), y + 8 * (i / 4)));
        for table in [DspFns::portable(), DspFns::detect()] {
            prop_assert_eq!(table.luma_4x4(reference, [x / 2, y / 2]), Some(y4));
            prop_assert_eq!(table.chroma_4x4(reference, [x, y]), Some(uv4));
        }
    }
}

#[test]
fn rejects_bad_geometry_before_dispatch() {
    let data = [0; LEN];
    for (stride, w, h) in [
        (STRIDE, 0, 1),
        (STRIDE, 1, 0),
        (3, 4, 4),
        (usize::MAX, 4, 2),
        (STRIDE, SIDE + 1, SIDE),
    ] {
        assert!(
            Plane8::new(
                Plane {
                    data: &data,
                    stride
                },
                w,
                h
            )
            .is_none()
        );
    }
    let dsp = DspFns::detect();
    let plane = view(&data, STRIDE, SIDE, SIDE);
    let tiny = view(&data, 3, 3, 3);
    assert!(dsp.luma_4x4(tiny, [0, 0]).is_none());
    assert!(dsp.chroma_4x4(plane, [usize::MAX, 0]).is_none());
    assert!(dsp.luma_4x4(plane, [0, 80]).is_none());
    assert!(
        dsp.luma_sad(plane, plane, [0, 0], Sampling::Full, 1)
            .is_none()
    );
    assert!(
        dsp.luma_sad(tiny, plane, [84, 0], Sampling::Full, 1)
            .is_none()
    );
}

#[test]
fn chroma_minimum_footprint_without_padding() {
    let data: [u8; 25] = std::array::from_fn(|i| (i * 113) as u8);
    let reference = view(&data, 5, 5, 5);
    for phase in 0..64 {
        let pos = [phase % 8, phase / 8];
        assert_eq!(
            DspFns::detect().chroma_4x4(reference, pos),
            DspFns::portable().chroma_4x4(reference, pos)
        );
    }
}

#[test]
fn exact_edge_sad_on_short_rows_and_cropped_sources() {
    let pixels: [u8; LEN] = std::array::from_fn(|i| ((i * 77) ^ (i * i)) as u8);
    let portable = DspFns::portable();
    let detected = DspFns::detect();
    for height in 1..=16 {
        let source = view(&pixels[1..], STRIDE, 16, height);
        for (x, y, w, h) in [
            (0, 0, 16, height),
            (1, 1, 17, height + 1),
            (0, 7, 23, 23),
            (7, 0, 23, 23),
            (7, 7, 23, 23),
        ] {
            let reference = view(&pixels, STRIDE, w, h);
            for phase in 0..16 {
                let pos = [x * 4 + phase % 4, y * 4 + phase / 4];
                for sampling in [Sampling::Full, Sampling::Staggered] {
                    let cost = portable
                        .luma_sad(source, reference, pos, sampling, u32::MAX)
                        .unwrap();
                    for limit in [0, cost / 2, u32::MAX] {
                        assert_eq!(
                            detected.luma_sad(source, reference, pos, sampling, limit),
                            Some(cost.min(limit))
                        );
                    }
                }
                if height == 16 {
                    let mut expected = [[0; 16]; 16];
                    let mut actual = expected;
                    portable.luma_16x16(reference, pos, &mut expected).unwrap();
                    detected.luma_16x16(reference, pos, &mut actual).unwrap();
                    assert_eq!(actual, expected);
                }
            }
        }
    }
}

#[test]
fn integer_sad_clips_at_limit_without_reading_stride_padding() {
    let a = [0; 16 * 16];
    let b = [255; 17 * 16 + 17];
    for height in 1..=16 {
        let src = view(&a, 16, 16, height);
        let reference = view(&b, 17, 17, height + 1);
        let total = 255 * 16 * height as u32;
        for limit in [
            0,
            1,
            255 * 16 * 4 - 1,
            255 * 16 * 4,
            total - 1,
            total,
            u32::MAX,
        ] {
            assert_eq!(
                DspFns::detect().luma_sad(src, reference, [4, 4], Sampling::Full, limit),
                Some(total.min(limit))
            );
        }
    }
}

#[test]
fn whole_edges_match_line_filter_with_mixed_strengths() {
    let mut seed = 123u32;
    for vertical in [false, true] {
        for chroma in [false, true] {
            let lines = if chroma { 8 } else { 16 };
            let (w, h) = if vertical { (8, lines) } else { (lines, 8) };
            for stride in [w, w + 7] {
                let len = (h - 1) * stride + w;
                let mut src = vec![0; len];
                let dsp = DspFns::detect();
                assert_eq!(
                    dsp.weak_edge(&mut src[..len - 1], stride, vertical, 32, [1; 4], chroma),
                    None
                );
                assert_eq!(
                    dsp.weak_edge(&mut src, stride, vertical, 32, [1, 2, 4, 3], chroma),
                    None
                );
                for qp in 0..=51 {
                    for base in [0, 128, 255] {
                        for bs in [[0, 1, 2, 3], [3, 2, 1, 0], [2; 4], [0; 4]] {
                            for byte in &mut src {
                                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                                *byte = (base + (seed >> 27) as i32 - 16).clamp(0, 255) as u8;
                            }
                            let mut expected = src.clone();
                            DspFns::portable()
                                .weak_edge(&mut expected, stride, vertical, qp, bs, chroma)
                                .unwrap();
                            dsp.weak_edge(&mut src, stride, vertical, qp, bs, chroma)
                                .unwrap();
                            assert_eq!(
                                src, expected,
                                "vertical={vertical} chroma={chroma} qp={qp} bs={bs:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn horizontal_sads_match_both_directions_and_unsigned_limits() {
    let dsp = DspFns::detect();
    let mut data = vec![0u8; 97 * 256];
    let mut seed = 71u32;
    for uniform in [true, false] {
        if !uniform {
            for v in &mut data {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *v = (seed >> 24) as u8;
            }
        }
        let samples = std::array::from_fn(|i| {
            let at = 97 * i + 48;
            (at, if uniform { 255 } else { data[at - 17] })
        });
        for first in [1, 17, 33] {
            for limit in [0, 1, 192, 32768, u16::MAX] {
                let scores = dsp.horizontal_sads(&samples, &data, first, limit);
                #[cfg(target_arch = "x86_64")]
                assert_eq!(scores.is_some(), std::is_x86_feature_detected!("avx2"));
                let Some(scores) = scores else { continue };
                for (i, pair) in scores.into_iter().enumerate() {
                    let d = first + i;
                    let mut expected = [0u16; 2];
                    for &(at, v) in &samples {
                        expected[0] += u16::from(v.abs_diff(data[at + d]));
                        expected[1] += u16::from(v.abs_diff(data[at - d]));
                    }
                    assert_eq!(pair, expected.map(|sum| sum.min(limit)));
                }
            }
        }
        for (at, first) in [
            (15, 1),
            (data.len() - 16, 1),
            (usize::MAX, 1),
            (48, usize::MAX),
        ] {
            assert_eq!(
                dsp.horizontal_sads(&[(at, 0); 256], &data, first, 192),
                None
            );
        }
    }
}

#[test]
fn tile_search_matches_raster_order_and_strict_bound() {
    let dsp = DspFns::detect();
    let mut seed = 41u32;
    for stride in [48, 61] {
        let mut data = vec![0; 47 * stride + 48];
        for mask in [0, 7, 255] {
            for v in &mut data {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *v = (seed >> 24) as u8 & mask;
            }
            let r = view(&data, stride, 48, 48);
            #[cfg(target_arch = "x86_64")]
            assert_eq!(
                dsp.tile_search([0; 16], r, [16, 0], 192).is_some(),
                std::is_x86_feature_detected!("avx2")
            );
            for pos in [[15, 16], [17, 16], [16, 33], [usize::MAX, 0]] {
                assert_eq!(dsp.tile_search([0; 16], r, pos, 192), None);
            }
            let sample = |x: usize, y: usize, i: usize| {
                data[(y + 2 + i / 4 * 4) * stride + x + 2 + i % 4 * 4]
            };
            for y in [0usize, 16, 32] {
                let first = y.saturating_sub(16);
                let last = (y + 16).min(32);
                for (tx, ty) in [(0, first), (31, y), (32, last)] {
                    let mut src = std::array::from_fn(|i| sample(tx, ty, i));
                    for limit in [0, 1, 192, 255] {
                        let Some(mv) = dsp.tile_search(src, r, [16, y], limit) else {
                            continue;
                        };
                        let mut best = [0, 0];
                        let mut score = u32::from(limit);
                        for row in first..=last {
                            for col in 0..=32 {
                                let sad = src
                                    .iter()
                                    .enumerate()
                                    .map(|(i, &v)| u32::from(v.abs_diff(sample(col, row, i))))
                                    .sum::<u32>();
                                if sad < score {
                                    score = sad;
                                    best = [col as i32 - 16, row as i32 - y as i32];
                                }
                            }
                        }
                        assert_eq!(mv, best);
                    }
                    // The rightmost column must also reject an exact tie
                    // with the initial bound. Only the 193 limit admits it.
                    if mask == 255 && tx == 32 {
                        for v in &mut src {
                            *v = if *v >= 12 { *v - 12 } else { *v + 12 };
                        }
                        if let Some(mv) = dsp.tile_search(src, r, [16, y], 192) {
                            assert_eq!(mv, [0, 0]);
                            assert_eq!(
                                dsp.tile_search(src, r, [16, y], 193),
                                Some([16, ty as i32 - y as i32])
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn quadrant_search_matches_sparse_diamonds() {
    let dsp = DspFns::detect();
    let mut seed = 12345u32;
    let mut rand = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 24) as u8
    };
    for stride in [30, 43] {
        let mut data = vec![0; 29 * stride + 30];
        for mask in [0, 1, 3, 255] {
            for _ in 0..32 {
                data.fill_with(|| rand() & mask);
                let src = std::array::from_fn(|_| std::array::from_fn(|_| rand() & mask));
                let r = view(&data, stride, 30, 30);
                for pos in [[6, 7], [7, 8], [8, 7], [usize::MAX, 7]] {
                    assert_eq!(dsp.quadrant_search(&src, r, pos), None);
                }
                let Some(result) = dsp.quadrant_search(&src, r, [7, 7]) else {
                    continue;
                };
                for (i, offset) in result.into_iter().enumerate() {
                    let cost = |[dx, dy]: [i32; 2]| {
                        let mut sad = 0u32;
                        for y in (i / 2 * 8..i / 2 * 8 + 8).step_by(2) {
                            for x in (i % 2 * 8..i % 2 * 8 + 8).step_by(2) {
                                let p = (y + (7 + dy) as usize) * stride + x + (7 + dx) as usize;
                                sad += u32::from(src[y][x].abs_diff(data[p]));
                            }
                        }
                        sad
                    };
                    let mut best = [0, 0];
                    for step in [4, 2, 1] {
                        let [a, b] = best;
                        best = [
                            best,
                            [a - step, b],
                            [a + step, b],
                            [a, b - step],
                            [a, b + step],
                        ]
                        .into_iter()
                        .min_by_key(|&p| cost(p))
                        .unwrap();
                    }
                    assert_eq!(offset, best);
                }
            }
        }
    }
}

#[test]
fn integer_diamond_matches_four_full_sads() {
    let dsp = DspFns::detect();
    let src = [255; 16 * 16];
    let src = view(&src, 16, 16, 16);
    for step in [1, 2, 4] {
        let side = 16 + 2 * step;
        let mut pixels = vec![0; side * side];
        for pattern in [0, 1] {
            for (i, b) in pixels.iter_mut().enumerate() {
                *b = (i * i / 17 * pattern) as u8;
            }
            let r = view(&pixels, side, side, side);
            assert_eq!(dsp.integer_diamond(src, r, [step, step + 1], step), None);
            assert_eq!(dsp.integer_diamond(src, r, [step - 1, step], step), None);
            if let Some(sads) = dsp.integer_diamond(src, r, [step, step], step) {
                for (v, pos) in
                    sads.into_iter()
                        .zip([[0, step], [2 * step, step], [step, 0], [step, step * 2]])
                {
                    assert_eq!(
                        DspFns::portable().luma_sad(
                            src,
                            r,
                            pos.map(|x| x * 4),
                            Sampling::Full,
                            u32::MAX
                        ),
                        Some(v)
                    );
                }
            }
        }
    }
}

#[test]
fn high_transform_preserves_pass_order_and_signed_rounding() {
    let portable = DspFns::portable();
    let dsp = DspFns::detect();
    let mut seed = 199u32;
    for n in 0..1024 {
        let residual = std::array::from_fn(|i| {
            if n < 64 {
                return if n == i { -255 } else { 0 };
            }
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed % 511) as i32 - 255
        });
        let coeff = portable.forward_8x8(residual);
        assert_eq!(dsp.forward_8x8(residual), coeff);
        let scaled = coeff.map(|v| v * 7);
        assert_eq!(dsp.inverse_8x8(scaled), portable.inverse_8x8(scaled));
    }
}

#[test]
fn axial_batch_replicates_borders_without_reading_stride_padding() {
    let dsp = DspFns::detect();
    let portable = DspFns::portable();
    let pixels: Vec<u8> = (0..LEN).map(|i| (i * 173 + i * i / 7) as u8).collect();
    let source = view(&pixels, 16, 16, 16);
    let plane = view(&pixels, STRIDE, SIDE, SIDE);
    assert!(dsp.padded_axial_costs(source, plane, [8, 0]).is_none());
    assert!(
        dsp.padded_axial_costs(view(&pixels, 16, 15, 16), plane, [0, 0])
            .is_none()
    );
    // The portable sampler sees the same taps in an explicitly
    // extended frame, even for probes beyond the picture edge.
    let mut padded = [[0; SIDE + 6]; SIDE + 6];
    for (j, row) in padded.iter_mut().enumerate() {
        for (i, value) in row.iter_mut().enumerate() {
            *value = pixel(&pixels, i as i32 - 3, j as i32 - 3) as u8;
        }
    }
    let extended = view(padded.as_flattened(), SIDE + 6, SIDE + 6, SIDE + 6);
    for y in 0..=SIDE - 16 {
        for x in 0..=SIDE - 16 {
            let Some(scores) = dsp.padded_axial_costs(source, plane, [x, y]) else {
                assert!(dsp.axial_costs(source, plane, [3, 3]).is_none());
                return;
            };
            let (a, b) = (4 * (x + 3), 4 * (y + 3));
            let positions = [
                [a, b],
                [a - 1, b],
                [a - 2, b],
                [a - 3, b],
                [a + 1, b],
                [a + 2, b],
                [a + 3, b],
                [a, b - 1],
                [a, b - 2],
                [a, b - 3],
                [a, b + 1],
                [a, b + 2],
                [a, b + 3],
            ];
            for (pos, sad) in positions.into_iter().zip(scores) {
                assert_eq!(
                    portable.luma_sad(source, extended, pos, Sampling::Staggered, u32::MAX),
                    Some(u32::from(sad))
                );
            }
        }
    }
}

// Complete squares with independent, unpadded last rows. Only a full
// measurement at or below the limit promises a usable prediction.
fn check_error<const N: usize>(a: &[u8], b: &[u8], limit: u32) {
    let len = |stride| (N - 1) * stride + N;
    let src = Plane {
        data: &a[..len(25)],
        stride: 25,
    };
    let pred = Plane {
        data: &b[..len(19)],
        stride: 19,
    };
    let mut sum = 0;
    let mut expected = vec![0x5a; len(21)];
    for y in 0..N {
        for x in 0..N {
            let pixel = pred.data[y * 19 + x];
            expected[y * 21 + x] = pixel;
            sum += u32::from(src.data[y * 25 + x].abs_diff(pixel)).pow(2);
        }
    }
    for dsp in [DspFns::portable(), DspFns::detect()] {
        assert_eq!(dsp.block_error::<N>(src, pred, None, u32::MAX), Some(sum));
        for bound in [sum, sum.saturating_sub(1), limit] {
            let measured = dsp.block_error::<N>(src, pred, None, bound).unwrap();
            let mut dst = vec![0x5a; expected.len()];
            let error = dsp
                .block_error::<N>(src, pred, Some((&mut dst, 21)), bound)
                .unwrap();
            if sum <= bound {
                assert_eq!(measured, sum);
                assert_eq!(error, sum);
                assert_eq!(dst, expected);
            } else {
                assert!(measured > bound && measured <= sum);
                assert!(error > bound && error <= sum);
            }
        }
    }
}

#[test]
fn block_error_validates_all_three_footprints() {
    check_error::<16>(&[0; LEN], &[255; LEN], 0);
    check_error::<8>(&[255; LEN], &[0; LEN], u32::MAX);
    check_error::<8>(&[128; LEN], &[128; LEN], 0);
    let good = Plane {
        data: &[0; 256],
        stride: 16,
    };
    let short = Plane {
        data: &[0; 255],
        stride: 16,
    };
    let dsp = DspFns::detect();
    let mut dst = [9; 256];
    assert_eq!(dsp.block_error::<16>(short, good, None, 0), None);
    assert_eq!(dsp.block_error::<16>(good, short, None, 0), None);
    assert_eq!(dsp.block_error::<4>(good, good, None, 0), None);
    for stride in [15, 17, usize::MAX] {
        assert_eq!(
            dsp.block_error::<16>(good, good, Some((&mut dst, stride)), 0),
            None
        );
    }
    assert_eq!(
        dsp.block_error::<16>(good, good, Some((&mut dst[..255], 16)), 0),
        None
    );
    assert_eq!(dst, [9; 256]);
}

proptest! {
    #[test]
    fn squared_error_matches_pixels(
        a in prop::collection::vec(any::<u8>(), LEN),
        b in prop::collection::vec(any::<u8>(), LEN),
        limit in 0..2_000_000u32,
    ){
        check_error::<16>(&a,&b,limit);
        check_error::<8>(&a,&b,limit);
    }
}

proptest! {
    #[test]
    fn shared_quarter_predictions_match_portable(
        data in prop::collection::vec(any::<u8>(), LEN),
    ){
        let plane=view(&data,STRIDE,SIDE,SIDE);
        let portable=DspFns::portable();
        let table=DspFns::detect();
        let mut blocks=[[[0;16];16];5];
        for pos in [[0,0],[11,12],[12,11],[20,14],[12,20],[usize::MAX,0]]{
            prop_assert!(!table.luma_cross(plane,pos,&mut blocks));
        }
        for dy in 0..4{
            for dx in 0..4{
                let (x,y)=(16+dx,16+dy);
                prop_assert!(!portable.luma_cross(plane,[x,y],&mut blocks));
                let shared=table.luma_cross(plane,[x,y],&mut blocks);
                #[cfg(all(target_arch="aarch64",target_endian="little"))]
                if std::arch::is_aarch64_feature_detected!("neon"){
                    prop_assert_eq!(shared,!matches!((dx,dy),(0,2)|(2,0)));
                }
                #[cfg(target_arch="x86_64")]
                if std::arch::is_x86_feature_detected!("avx2"){
                    prop_assert!(shared);
                }
                if shared{
                    for (block,pos) in blocks.iter().zip([[x,y],[x-1,y],[x+1,y],[x,y-1],[x,y+1]]){
                        let mut expected=[[0;16];16];
                        portable.luma_16x16(plane,pos,&mut expected).unwrap();
                        prop_assert_eq!(block,&expected);
                    }
                }
            }
        }
    }
}

proptest! {
    #[test]
    fn luma_variance_matches_centered_error(
        data in prop::collection::vec(any::<u8>(), LEN),
        width in 1usize..=16, height in 1usize..=16,
    ){
        for (w,h) in [(16,16),(width,height),(1,1),(16,1),(1,16)]{
            let n=(w*h) as i64;
            // The last row has no accessible stride padding.
            let tail = &data[LEN - (h-1)*STRIDE - w ..];
            let samples=tail.chunks(STRIDE).flat_map(|r|r[..w].iter().map(|&v|i64::from(v)));
            let sum=samples.clone().sum::<i64>();
            let centered=samples.map(|v|(v*n-sum).pow(2)).sum::<i64>();
            let expected=(centered/n.pow(3)) as u32;
            let quadrants = std::array::from_fn(|i| {
                let (x, y) = (i % 2 * 8, i / 2 * 8);
                let samples = (y..h.min(y+8)).flat_map(|r| {
                    (x..w.min(x+8)).map(move |c| i64::from(tail[r*STRIDE+c]))
                });
                let n = samples.clone().count() as i64;
                if n == 0 { return 0 }
                let sum = samples.clone().sum::<i64>();
                let centered = samples.map(|v|(v*n-sum).pow(2)).sum::<i64>();
                ((centered << 12) / n.pow(3)) as u32
            });
            for dsp in [DspFns::portable(),DspFns::detect()] {
                prop_assert_eq!(dsp.variance_16x16(view(tail,STRIDE,w,h)),Some(expected));
                prop_assert_eq!(dsp.quadrant_variance_q12(view(tail,STRIDE,w,h)),Some(quadrants));
            }
        }
    }
}

#[test]
fn quadrant_variance_keeps_distinct_contrasts_in_raster_order() {
    let peaks = [0u8, 1, 128, 255];
    for stride in [16, 17, 31, 64, 127] {
        let mut data = vec![211; 3 + 15 * stride + 16];
        // Leave no padding after the last row. Alternate values around
        // a different mean in each quadrant, including full white.
        for (y, row) in data[3..].chunks_mut(stride).enumerate() {
            for (x, pixel) in row[..16].iter_mut().enumerate() {
                let peak = peaks[2 * (y / 8) + x / 8];
                *pixel = if (x + y) % 2 == 0 { 255 } else { 255 - peak };
            }
        }
        let block = view(&data[3..], stride, 16, 16);
        let expected = peaks.map(|p| 1024 * u32::from(p).pow(2));
        for dsp in [DspFns::portable(), DspFns::detect()] {
            assert_eq!(dsp.quadrant_variance_q12(block), Some(expected));
        }
    }
}

#[test]
fn variance_handles_maximum_sum_and_rejects_an_oversized_side() {
    let data = [255u8; LEN];
    for dsp in [DspFns::portable(), DspFns::detect()] {
        assert_eq!(dsp.variance_16x16(view(&data, 16, 16, 16)), Some(0));
        assert_eq!(
            dsp.quadrant_variance_q12(view(&data, 16, 16, 16)),
            Some([0; 4])
        );
        for (w, h) in [(17, 1), (1, 17)] {
            assert_eq!(dsp.variance_16x16(view(&data, STRIDE, w, h)), None);
            assert_eq!(dsp.quadrant_variance_q12(view(&data, STRIDE, w, h)), None);
        }
    }
}

proptest! {
    #[test]
    fn decoder_prediction_on_unpadded_rows(
        samples in prop::collection::vec(any::<u8>(), 40 * 21),
        gap in 0usize..19,
        extra in 0usize..17,
        phase in 0u8..64,
        index in 0usize..7,
    ) {
        let [w, h] = [[16, 16], [16, 8], [8, 16], [8, 8], [8, 4], [4, 8], [4, 4]][index];
        for chroma in [false, true] {
            let (w, h, cols, rows, dx, dy) = if chroma {
                (w / 2, h / 2, w / 2 + 1, h / 2 + 1, phase % 8, phase / 8)
            } else {
                (w, h, 21, h + 5, phase % 4, phase / 4 % 4)
            };
            let stride = cols + gap;
            let src = &samples[1..][..stride * (rows - 1) + cols];
            let out = w + extra;
            let run = |table: &BlockFns| {
                let mut dst = vec![173; 1 + out * (h - 1) + w];
                if chroma {
                    table.chroma(&mut dst[1..], out, src, stride, [w, h], [dx, dy]);
                } else {
                    table.luma(&mut dst[1..], out, src, stride, [w, h], [dx, dy]);
                }
                dst
            };
            prop_assert_eq!(run(BlockFns::portable()), run(BlockFns::detect()));
        }
    }

    #[test]
    fn decoder_edges_on_unpadded_rows(
        samples in prop::collection::vec(88u8..128, 36 * 16),
        gap in 0usize..19,
        strengths in prop_oneof![Just([4u8; 4]), prop::array::uniform4(0u8..=3)],
        offsets in prop::array::uniform2(16u8..=51),
    ) {
        for vertical in [true, false] {
            for chroma in [true, false] {
                let side = if chroma { 8 } else { 16 };
                let (w, h) = if vertical { (side / 2, side) } else { (side, side / 2) };
                let stride = w + gap;
                let run = |table: &DspFns| {
                    let mut data = samples[..1 + stride * (h - 1) + w].to_vec();
                    let dst = &mut data[1..];
                    if chroma {
                        table.chroma_edge_offset(dst, stride, vertical, offsets, strengths).unwrap();
                    } else {
                        table.luma_edge_offset(dst, stride, vertical, offsets, strengths).unwrap();
                    }
                    data
                };
                prop_assert_eq!(run(DspFns::portable()), run(DspFns::detect()));
            }
        }
    }
}

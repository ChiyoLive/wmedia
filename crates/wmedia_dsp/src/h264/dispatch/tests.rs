use super::*;
#[test]
fn gradient_products_match_the_portable_interior() {
    let dsp = DspFns::detect();
    let mut seed = 3u32;
    let mut sample = || {
        std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
        })
    };
    let a = std::array::from_fn(|_| std::array::from_fn(|x| x as u8));
    let b = a.map(|row| row.map(|x| x + 5));
    for sparse in [false, true] {
        let n = if sparse { 18 } else { 36 };
        assert_eq!(
            dsp.gradient_products(&a, &b, sparse),
            [[4 * n, 0, 0, -10 * n, 0]; 4]
        );
        for _ in 0..256 {
            let (a, b) = (sample(), sample());
            assert_eq!(
                dsp.gradient_products(&a, &b, sparse),
                gradient_products(&a, &b, sparse)
            );
        }
    }
}

// Each factor is bounded by a 16x16 block. Even 256^2 * 255^2
// fits in u32. Keep the products exact until the final division.
#[test]
fn paired_moments_match_unpadded_quadrants() {
    let a: [u8; 19 * 16] = std::array::from_fn(|i| (i * 137 + i / 5) as u8);
    let b: [u8; 23 * 16] = std::array::from_fn(|i| (i * 43 + i / 11) as u8);
    let dsp = DspFns::detect();
    for w in 1..=16 {
        for h in 1..=16 {
            let view = |data, stride| Plane8::new(Plane { data, stride }, w, h).unwrap();
            let (x, y) = (view(&a[1..], 19), view(&b[3..], 23));
            assert_eq!(dsp.quadrant_moments(x, y), Some(quadrant_moments(x, y)));
        }
    }
    let full = |data| Plane8::new(Plane { data, stride: 16 }, 16, 16).unwrap();
    let black = full(&[0; 256]);
    let white = full(&[255; 256]);
    assert_eq!(
        dsp.quadrant_moments(white, black),
        Some([[16320, 0, 4161600, 0, 4161600]; 4])
    );
    let short = Plane8::new(
        Plane {
            data: &a,
            stride: 16,
        },
        15,
        16,
    )
    .unwrap();
    assert_eq!(dsp.quadrant_moments(black, short), None);
}

#[test]
fn luma8_variance_matches_the_quadrant_batch() {
    let mut seed = 23u32;
    for mask in [0, 1, 15, 255] {
        for _ in 0..256 {
            let block: Luma16 = std::array::from_fn(|_| {
                std::array::from_fn(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    !((seed >> 24) as u8 & mask)
                })
            });
            let plane = Plane8 {
                data: block.as_flattened(),
                stride: 16,
                width: 16,
                height: 16,
            };
            let expected = quadrant_variance(plane).map(Some);
            for dsp in [DspFns::portable(), DspFns::detect()] {
                let actual: [_; 4] = std::array::from_fn(|q| dsp.luma8_variance_q12(&block, q));
                assert_eq!(actual, expected);
                assert_eq!(dsp.luma8_variance_q12(&block, 4), None);
            }
        }
    }
}

#[test]
fn full_hadamard_cost() {
    let zero = [[0; 8]; 8];
    let white = [[255; 8]; 8];
    let mut impulse = zero;
    impulse[1][7] = 255;
    for dsp in [DspFns::portable(), DspFns::detect()] {
        assert_eq!(dsp.satd_8x8(&white, &white), 0);
        assert_eq!(dsp.satd_8x8(&zero, &white), 4080);
        assert_eq!(dsp.satd_8x8(&impulse, &zero), 4080);
        // A 4×4 quadrant alone would have a tiled SATD of 2040.
        let quarter =
            std::array::from_fn(|y| std::array::from_fn(|x| if x < 4 && y < 4 { 255 } else { 0 }));
        assert_eq!(dsp.satd_8x8(&quarter, &zero), 4080);
    }
    let mut state = 2026_u32;
    let mut block = || {
        std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
        })
    };
    for _ in 0..256 {
        let (a, b) = (block(), block());
        assert_eq!(DspFns::detect().satd_8x8(&b, &a), satd8(&a, &b));
    }
}

#[test]
fn intra8_costs_match_independent_predictions() {
    let compare = |src: &Pixels8, top: [u8; 8], left: [u8; 8], dc| {
        let expected = intra8_satd(src, top, left, dc);
        assert_eq!(DspFns::detect().intra8_satd(src, top, left, dc), expected);
    };
    for fill in [0, 255] {
        for dc in [0, 1, 127, 128, 254, 255] {
            compare(&[[fill; 8]; 8], [255 - fill; 8], [fill; 8], dc);
        }
    }
    for i in 0..64 {
        let mut src = [[0; 8]; 8];
        src[i / 8][i % 8] = 255;
        compare(&src, src[i / 8], src.map(|row| row[i % 8]), 128);
    }
    let mut state = 314159u32;
    let mut byte = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state >> 24) as u8
    };
    for _ in 0..1024 {
        let src = std::array::from_fn(|_| std::array::from_fn(|_| byte()));
        let top = std::array::from_fn(|_| byte());
        let left = std::array::from_fn(|_| byte());
        compare(&src, top, left, byte());
    }
}

#[test]
fn quadrant_errors_match_integer_reference() {
    let dsp = DspFns::detect();
    let check = |a: &Luma16, b: &Luma16| {
        assert_eq!(dsp.sad_16x16(a, b), sad_mb(a, b));
        assert_eq!(dsp.scaled_rms_16x16(a, b), rms_mb(a, b));
        assert_eq!(dsp.satd_16x16(a, b), cost_mb(a, b));
    };
    for v in 0..=255u8 {
        let mut src = [[v; 16]; 16];
        check(&src, &[[0; 16]; 16]);
        src[0][8] = v.saturating_sub(1);
        src[8][0] = v.saturating_add(1);
        src[15][15] = 255 - v;
        check(&src, &[[0; 16]; 16]);
    }
    let mut state = 317u32;
    let mut block = || {
        std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
        })
    };
    for _ in 0..1024 {
        check(&block(), &block());
    }
}

#[test]
fn satd_preserves_row_and_quadrant_boundaries() {
    let dsp = DspFns::detect();
    let black = [[0; 16]; 16];
    for y in 0..16 {
        for x in 0..16 {
            let mut impulse = black;
            impulse[y][x] = 255;
            let mut expected = [0; 4];
            expected[y / 8 * 2 + x / 8] = 8 * 255;
            assert_eq!(dsp.satd_16x16(&black, &impulse), expected);
            assert_eq!(dsp.satd_16x16(&impulse, &black), expected);
        }
    }
    for mask in 0..16usize {
        let a: Luma16 = std::array::from_fn(|y| {
            std::array::from_fn(|x| {
                if ((4 * (y % 4) + x % 4) & mask).count_ones() % 2 == 0 {
                    255
                } else {
                    0
                }
            })
        });
        let b = a.map(|row| row.map(|v| 255 - v));
        assert_eq!(dsp.satd_16x16(&a, &b), cost_mb(&a, &b));
    }
}

#[test]
fn scaled_rms_has_independent_quadrants_and_floors_the_root() {
    let mut p = [[0; 16]; 16];
    p[0][8] = 255;
    p[8][0] = 1;
    p[8][1] = 1;
    for row in &mut p[8..] {
        row[8..].fill(255);
    }
    for dsp in [DspFns::portable(), DspFns::detect()] {
        assert_eq!(
            dsp.scaled_rms_16x16(&p, &[[0; 16]; 16]),
            [0, 2040, 11, 16320]
        );
    }
}

#[test]
fn spatial_satd_matches_independent_rounded_means() {
    let mut random = 13u32;
    for n in 0..513 {
        let mut src = [[0; 16]; 16];
        let mut sums = [0; 4];
        for (y, row) in src.iter_mut().enumerate() {
            for (x, v) in row.iter_mut().enumerate() {
                random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                *v = match n {
                    0 => 255,
                    1 => [0, 255, 31, 180][y / 8 * 2 + x / 8],
                    2..=65 => u8::from((y % 8 * 8 + x % 8) < n - 2),
                    _ => (random >> 24) as u8,
                };
                sums[y / 8 * 2 + x / 8] += u32::from(*v);
            }
        }
        let means = sums.map(|v| ((v + 32) / 64) as u8);
        let pred = std::array::from_fn(|y| std::array::from_fn(|x| means[y / 8 * 2 + x / 8]));
        let expected = cost_mb(&src, &pred).iter().sum::<u32>();
        for dsp in [DspFns::portable(), DspFns::detect()] {
            assert_eq!(dsp.spatial_satd_16x16(&src), expected);
        }
    }
}

#[test]
fn macroblocks_match_individual_predictions_and_costs() {
    let stride = 37;
    let mut seed = 7u32;
    let bytes: Vec<_> = (0..stride * 31 + 32)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as u8
        })
        .collect();
    let view = Plane8::new(
        Plane {
            data: &bytes,
            stride,
        },
        32,
        32,
    )
    .unwrap();
    let src = std::array::from_fn(|y| std::array::from_fn(|x| bytes[16 * y + x]));
    for dsp in [DspFns::portable(), DspFns::detect()] {
        let mut dst = [[77; 16]; 16];
        assert_eq!(dsp.luma_8x8(view, [100, 0]), None);
        assert_eq!(dsp.luma_8x8(view, [0, 100]), None);
        assert_eq!(dsp.luma_16x16(view, [68, 0], &mut dst), None);
        assert_eq!(dst, [[77; 16]; 16]);
        for (x, y) in [(0, 0), (1, 8), (2, 2), (13, 13), (14, 2), (16, 16), (7, 9)] {
            for phase in 0..16 {
                let (a, b) = (4 * x + phase % 4, 4 * y + phase / 4);
                dsp.luma_16x16(view, [a, b], &mut dst).unwrap();
                for q in 0..4 {
                    let (col, row) = (q % 2 * 8, q / 2 * 8);
                    let pixels = dsp.luma_8x8(view, [a + 4 * col, b + 4 * row]).unwrap();
                    for (j, line) in pixels.iter().enumerate() {
                        assert_eq!(*line, dst[row + j][col..col + 8]);
                    }
                }
                for i in 0..16 {
                    let (col, row) = (i % 4 * 4, i / 4 * 4);
                    let block = DspFns::portable()
                        .luma_4x4(view, [a + 4 * col, b + 4 * row])
                        .unwrap();
                    for k in 0..16 {
                        assert_eq!(i32::from(dst[row + k / 4][col + k % 4]), block[k]);
                    }
                }
                assert_eq!(dsp.satd_16x16(&src, &dst), cost_mb(&src, &dst));
            }
        }
        assert_eq!(dsp.satd_16x16(&[[0; 16]; 16], &[[255; 16]; 16]), [8160; 4]);
    }
}

#[test]
fn isolated_residual_preserves_block_and_frequency_order() {
    let pred = [[128; 16]; 16];
    let q = Quant4::new([13107, 8066, 5243], 15).unwrap();
    for i in 0..16 {
        let mut src = pred;
        // An asymmetric impulse distinguishes horizontal and vertical AC.
        let x = i / 4 % 2 * 8 + i % 2 * 4;
        let y = i / 8 * 8 + i / 2 % 2 * 4;
        src[y][x + 1] = 255;
        let mut expected = [[-1; 16]; 16];
        let mut actual = expected;
        assert_eq!(levels(&src, &pred, q, &mut expected), 1 << i);
        let dsp = DspFns::detect();
        assert_eq!(dsp.inter_levels(&src, &pred, q, &mut actual), 1 << i);
        assert_eq!(actual, expected);
        assert_eq!(dsp.satd_16x16(&src, &pred), cost_mb(&src, &pred));
    }
}

#[test]
fn fused_levels_match_separate_operations() {
    let mut seed = 11u32;
    let mut tile = || {
        std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
        })
    };
    let a = tile();
    let b = tile();
    let mut one = a;
    one[15][7] ^= 255;
    assert!(Quant4::new([-1, 0, 1], 15).is_none());
    assert!(Quant4::new([1; 3], 24).is_none());
    for shift in 15..=23 {
        for factors in [[13107, 8066, 5243], [i16::MAX; 3], [0, 1, 8]] {
            let q = Quant4::new(factors, shift).unwrap();
            for (a, b) in [
                (&a, &b),
                (&a, &a),
                (&one, &a),
                (&[[0; 16]; 16], &[[255; 16]; 16]),
            ] {
                let mut x = [[9; 16]; 16];
                let mut y = x;
                let mask = levels(a, b, q, &mut x);
                assert_eq!(mask, DspFns::detect().inter_levels(a, b, q, &mut y));
                assert_eq!(x, y);
                // A second quantizer needs the original transform only where
                // the ordinary portable pass would have written a block.
                let mut raw = [[9; 16]; 16];
                let mut actual = raw;
                assert_eq!(mask, DspFns::portable().inter_candidates(a, b, q, &mut raw));
                assert_eq!(
                    mask,
                    DspFns::detect().inter_candidates(a, b, q, &mut actual)
                );
                assert_eq!(raw, actual);
                for (i, coeff) in raw.into_iter().enumerate() {
                    if mask & (1 << i) == 0 {
                        assert_eq!(coeff, [9; 16]);
                    } else {
                        assert_eq!(q.apply(coeff), x[i]);
                    }
                }
                let mut x = [[9; 16]; 16];
                let mut y = x;
                assert_eq!(
                    intra16_levels(a, b, q, &mut x),
                    DspFns::detect().intra16_levels(a, b, q, &mut y)
                );
                assert_eq!(x, y);
            }
        }
    }
}

#[test]
fn intra16_raster_dc_and_coded_ac_are_separate() {
    let q = Quant4::new([13107, 8066, 5243], 15).unwrap();
    let pred = [[128; 16]; 16];
    let flat = std::array::from_fn(|y| std::array::from_fn(|x| 120 + (y / 4 * 4 + x / 4) as u8));
    let dc: Block = std::array::from_fn(|i| (i as i32 - 8) * 16);
    for dsp in [DspFns::portable(), DspFns::detect()] {
        let mut out = [[9; 16]; 16];
        assert_eq!(dsp.intra16_levels(&flat, &pred, q, &mut out), (dc, 0));
        assert_eq!(out, [[9; 16]; 16]);
        for i in 0..16 {
            let (x, y) = (i % 4 * 4, i / 4 * 4);
            let mut src = flat;
            src[y][x] += 64;
            src[y][x + 1] -= 64;
            let index = i / 8 * 8 + i % 4 / 2 * 4 + i / 4 % 2 * 2 + i % 2;
            let mut levels = [[0; 16]; 16];
            let (means, mask) = dsp.intra16_levels(&src, &pred, q, &mut levels);
            assert_eq!(means, dc);
            assert_eq!(mask, 1 << index);
            assert_eq!(levels[index][0], 0);
            assert_ne!(levels[index], [0; 16]);
        }
    }
}

#[test]
fn weak_filter_matches_individual_lines() {
    let mut seed = 93u32;
    for vertical in [false, true] {
        let len = if vertical { 3 * 11 + 8 } else { 7 * 11 + 4 };
        let dsp = DspFns::detect();
        let mut pixels = [0; 81];
        assert_eq!(
            dsp.weak_luma(&mut pixels[..len - 1], 11, vertical, 24, 2),
            None
        );
        assert_eq!(
            dsp.weak_luma(&mut pixels, usize::MAX, vertical, 24, 2),
            None
        );
        for qp in 0..=51 {
            for strength in 1..=3 {
                for base in [0, 32, 128, 255] {
                    for v in &mut pixels {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        *v = (base + (seed >> 27) as i32 - 16).clamp(0, 255) as u8;
                    }
                    let mut reference = pixels;
                    weak_luma(&mut reference, 11, vertical, qp, strength);
                    dsp.weak_luma(&mut pixels[..len], 11, vertical, qp, strength)
                        .unwrap();
                    assert_eq!(pixels, reference);
                }
            }
        }
    }
}

#[test]
fn sparse_search_validates_the_full_diamond_and_preserves_ties() {
    let data = [17; 21 * 27 + 22];
    let r = Plane8::new(
        Plane {
            data: &data,
            stride: 27,
        },
        22,
        22,
    )
    .unwrap();
    let samples = [[255; 4]; 4];
    let dsp = DspFns::detect();
    for pos in [[6, 7], [7, 6], [8, 7], [7, 8], [usize::MAX, 7]] {
        assert_eq!(dsp.sparse_search(samples, r, pos), None);
    }
    if dsp.sparse_search.is_some() {
        assert_eq!(dsp.sparse_search(samples, r, [7, 7]), Some([0, 0]));
        for (axis, expected) in [(0, [7, 0]), (1, [0, 7])] {
            let gradient: [u8; 21 * 27 + 22] =
                std::array::from_fn(|i| [i % 27, i / 27][axis] as u8);
            let r = Plane8::new(
                Plane {
                    data: &gradient,
                    stride: 27,
                },
                22,
                22,
            )
            .unwrap();
            assert_eq!(dsp.sparse_search(samples, r, [7, 7]), Some(expected));
            assert_eq!(
                dsp.sparse_search([[0; 4]; 4], r, [7, 7]),
                Some(expected.map(|x| -x))
            );
        }
    }
}

#[test]
fn integer_diamond_matches_full_sad_at_both_margins() {
    let bytes: Vec<_> = (0..29 * 23 + 24)
        .map(|i| ((i * i + i * 23) >> 3) as u8)
        .collect();
    let plane = Plane {
        data: &bytes,
        stride: 29,
    };
    let r = Plane8::new(plane, 24, 24).unwrap();
    let src = Plane8::new(plane, 16, 16).unwrap();
    let dsp = DspFns::detect();
    for pos in [[3, 4], [4, 3], [5, 4], [4, 5], [4, usize::MAX]] {
        assert!(dsp.diamond_costs(src, r, pos, 4).is_none());
    }
    for step in [0, 5, usize::MAX] {
        assert!(dsp.diamond_costs(src, r, [4, 4], step).is_none());
    }
    assert!(
        dsp.diamond_costs(Plane8::new(plane, 16, 15).unwrap(), r, [4, 4], 1)
            .is_none()
    );
    if dsp.diamond_costs.is_none() {
        return;
    }
    for d in [1, 2, 4] {
        for x in d..=8 - d {
            for y in d..=8 - d {
                let scores = dsp.diamond_costs(src, r, [x, y], d).unwrap();
                let points = [[x - d, y], [x + d, y], [x, y - d], [x, y + d]];
                let expected = points.map(|[a, b]| {
                    DspFns::portable()
                        .luma_sad(src, r, [a * 4, b * 4], Sampling::Full, u32::MAX)
                        .unwrap()
                });
                assert_eq!(scores.map(u32::from), expected);
            }
        }
    }
    let white = Plane8::new(
        Plane {
            data: &[255; 256],
            stride: 16,
        },
        16,
        16,
    )
    .unwrap();
    let black = Plane8::new(
        Plane {
            data: &[0; 576],
            stride: 24,
        },
        24,
        24,
    )
    .unwrap();
    assert_eq!(dsp.diamond_costs(white, black, [4, 4], 4), Some([65280; 4]));
}

#[test]
fn axial_batch_matches_staggered_search_at_both_margins() {
    let mut state = 1u32;
    let bytes: Vec<_> = (0..29 * 23 + 24)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        })
        .collect();
    let plane = Plane {
        data: &bytes,
        stride: 29,
    };
    let r = Plane8::new(plane, 24, 24).unwrap();
    let src = Plane8::new(plane, 16, 16).unwrap();
    let dsp = DspFns::detect();
    for pos in [[2, 3], [3, 2], [6, 5], [5, 6], [usize::MAX, 4]] {
        assert!(dsp.axial_costs(src, r, pos).is_none());
    }
    assert!(
        dsp.axial_costs(Plane8::new(plane, 15, 16).unwrap(), r, [3, 3])
            .is_none()
    );
    if dsp.axial_costs.is_none() {
        return;
    }
    for x in 3..=5 {
        for y in 3..=5 {
            let scores = dsp.axial_costs(src, r, [x, y]).unwrap();
            let portable = |dx: isize, dy: isize| {
                DspFns::portable()
                    .luma_sad(
                        src,
                        r,
                        [
                            (4 * x).wrapping_add_signed(dx),
                            (4 * y).wrapping_add_signed(dy),
                        ],
                        Sampling::Staggered,
                        u32::MAX,
                    )
                    .unwrap()
            };
            assert_eq!(u32::from(scores[0]), portable(0, 0));
            for (i, (dx, dy)) in [(-1, 0), (1, 0), (0, -1), (0, 1)].into_iter().enumerate() {
                for step in 1..=3 {
                    assert_eq!(
                        u32::from(scores[3 * i + step]),
                        portable(dx * step as isize, dy * step as isize)
                    );
                }
            }
        }
    }
}

#[test]
fn chroma_edge_matches_portable_for_every_strength_pattern() {
    let mut seed = 71u32;
    let dsp = DspFns::detect();
    for vertical in [false, true] {
        let len = if vertical { 7 * 11 + 4 } else { 3 * 11 + 8 };
        for qp in 0..=51 {
            for pattern in 0..=256u16 {
                let bs = if pattern == 256 {
                    [4; 4]
                } else {
                    std::array::from_fn(|i| ((pattern >> (2 * i)) & 3) as u8)
                };
                // Half of the patterns use slice offsets.
                let at = [qp, (qp + (pattern % 2 * pattern % 52) as u8) % 52];
                let base = [0, 128, 255][usize::from(pattern) % 3];
                let mut pixels = [0; 81];
                for v in &mut pixels {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *v = (base + (seed >> 28) as i32 - 8).clamp(0, 255) as u8;
                }
                let mut expected = pixels;
                chroma_edge(&mut expected, 11, vertical, at, bs);
                dsp.chroma_edge_offset(&mut pixels[..len], 11, vertical, at, bs)
                    .unwrap();
                assert_eq!(
                    pixels, expected,
                    "vertical={vertical}, at={at:?}, bs={bs:?}"
                );
            }
        }
    }
}

#[test]
fn chroma_edge_rejects_invalid_inputs_without_writes() {
    let dsp = DspFns::detect();
    for vertical in [false, true] {
        let len = if vertical { 7 * 11 + 4 } else { 3 * 11 + 8 };
        let original = std::array::from_fn::<_, 81, _>(|i| i as u8);
        let mut data = original;
        for (n, stride, qp, bs) in [
            (len - 1, 11, 51, [3; 4]),
            (len, 3, 51, [3; 4]),
            (len, usize::MAX, 51, [3; 4]),
            (len, 11, 52, [3; 4]),
            (len, 11, 51, [4, 3, 4, 4]),
            (len, 11, 51, [5; 4]),
        ] {
            assert_eq!(
                dsp.chroma_edge(&mut data[..n], stride, vertical, qp, bs),
                None
            );
            assert_eq!(data, original);
        }
    }
}

#[test]
fn luma_edge_matches_individual_lines() {
    let mut seed = 31u32;
    let dsp = DspFns::detect();
    for vertical in [false, true] {
        let len = if vertical { 15 * 19 + 8 } else { 7 * 19 + 16 };
        for qp in 0..=51 {
            for pattern in 0..=256u16 {
                let bs = if pattern == 256 {
                    [4; 4]
                } else {
                    std::array::from_fn(|i| ((pattern >> (2 * i)) & 3) as u8)
                };
                // Half of the patterns use slice offsets.
                let at = [qp, (qp + (pattern % 2 * pattern % 52) as u8) % 52];
                // Exercise asymmetric strong filtering, clipping near both
                // limits and mixed weak strengths including disabled segments.
                for base in [0, 128, 255] {
                    let mut pixels = [0; 293];
                    for v in &mut pixels {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        *v = (base + (seed >> 27) as i32 - 16).clamp(0, 255) as u8;
                    }
                    let mut expected = pixels;
                    luma_edge(&mut expected, 19, vertical, at, bs);
                    dsp.luma_edge_offset(&mut pixels[..len], 19, vertical, at, bs)
                        .unwrap();
                    assert_eq!(
                        pixels, expected,
                        "vertical={vertical}, at={at:?}, bs={bs:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn strong_edge_uses_independent_sides_and_strict_thresholds() {
    // At QP 32, alpha = 32, beta = 9 and the wide filter needs a
    // boundary difference below 10. Mix all paths in the same vector.
    let lines = [
        [92, 92, 99, 100, 109, 110, 117, 117],
        [92, 91, 99, 100, 109, 110, 117, 117],
        [92, 92, 99, 100, 109, 110, 118, 117],
        [92, 92, 99, 100, 110, 111, 117, 117],
        [92, 92, 99, 100, 132, 133, 138, 138],
        [92, 92, 91, 100, 109, 110, 117, 117],
        [92, 92, 99, 100, 109, 118, 117, 117],
        [255, 250, 247, 247, 248, 255, 255, 255],
    ];
    for vertical in [true, false] {
        let stride = if vertical { 8 } else { 16 };
        let mut input = [0; 128];
        let mut expected = input;
        for j in 0..16 {
            let mut line = lines[j % 8];
            if j >= 8 {
                line.reverse();
            }
            let index = |i| {
                if vertical {
                    j * stride + i
                } else {
                    i * stride + j
                }
            };
            for i in 0..8 {
                input[index(i)] = line[i];
            }
            crate::h264::deblock(&mut line, 32, 4, false);
            for i in 0..8 {
                expected[index(i)] = line[i];
            }
        }
        DspFns::detect()
            .luma_edge(&mut input, stride, vertical, 32, [4; 4])
            .unwrap();
        assert_eq!(input, expected);
    }
}

#[test]
fn luma_edge_rejects_invalid_inputs_without_writes() {
    let dsp = DspFns::detect();
    for vertical in [false, true] {
        let len = if vertical { 15 * 19 + 8 } else { 7 * 19 + 16 };
        let original = std::array::from_fn::<_, 293, _>(|i| i as u8);
        let mut data = original;
        for (n, stride, qp, bs) in [
            (len - 1, 19, 51, [3; 4]),
            (len, if vertical { 7 } else { 15 }, 51, [3; 4]),
            (len, usize::MAX, 51, [3; 4]),
            (len, 19, 52, [3; 4]),
            (len, 19, 51, [4, 3, 4, 4]),
            (len, 19, 51, [5; 4]),
        ] {
            assert_eq!(
                dsp.luma_edge(&mut data[..n], stride, vertical, qp, bs),
                None
            );
            assert_eq!(data, original);
        }
    }
}

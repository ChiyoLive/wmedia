//! Native microbenchmarks. Fixtures are prepared outside the timed loops.
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use criterion::Criterion;
    use std::hint::black_box;
    use wmedia_core::Plane;
    use wmedia_dsp::h264::{self, BlockFns, DspFns, Plane8, Sampling};

    fn motion(c: &mut Criterion) {
        let bytes: [u8; 32 * 32] = std::array::from_fn(|i| ((i * 101) ^ (i * i / 11)) as u8);
        let reference = Plane8::new(
            Plane {
                data: &bytes,
                stride: 32,
            },
            32,
            32,
        )
        .unwrap();
        let source = Plane8::new(
            Plane {
                data: &bytes[1..],
                stride: 32,
            },
            16,
            16,
        )
        .unwrap();
        let mut kernels = vec![("portable", DspFns::portable())];
        if !std::ptr::eq(DspFns::detect(), DspFns::portable()) {
            kernels.push(("detected", DspFns::detect()));
        }
        for (backend, table) in kernels {
            let mut group = c.benchmark_group(format!("motion/{backend}"));
            let strip: [u8; 96 * 64] = std::array::from_fn(|i| ((i * 101) ^ (i * i / 11)) as u8);
            let area = Plane8::new(
                Plane {
                    data: &strip,
                    stride: 96,
                },
                96,
                64,
            )
            .unwrap();
            let grid = std::array::from_fn(|i| strip[(34 + 4 * (i / 4)) * 96 + 26 + 4 * (i % 4)]);
            if table.tile_search(grid, area, [32, 16], 192).is_some() {
                group.bench_function("tile_search", |b| {
                    b.iter(|| black_box(table).tile_search(black_box(grid), area, [32, 16], 192))
                });
            }
            let samples = std::array::from_fn(|i| {
                let at = (i / 4) * 96 + 32 + i % 4 * 8;
                (at, strip[at - 23])
            });
            if table.horizontal_sads(&samples, &strip, 17, 10000).is_some() {
                group.bench_function("horizontal_sads", |b| {
                    b.iter(|| {
                        black_box(table).horizontal_sads(black_box(&samples), &strip, 17, 10000)
                    })
                });
            }
            let input = std::array::from_fn(|i| i32::from(bytes[i]) - 128);
            let coeff = table.forward_8x8(input);
            group.bench_function("forward_8x8", |b| {
                b.iter(|| black_box(table).forward_8x8(black_box(input)))
            });
            group.bench_function("inverse_8x8", |b| {
                b.iter(|| black_box(table).inverse_8x8(black_box(coeff)))
            });
            for (dir, vertical) in [("v", true), ("h", false)] {
                let line = [92, 93, 94, 96, 103, 105, 107, 108];
                let stride = if vertical { 8 } else { 16 };
                let pixels: [u8; 128] =
                    std::array::from_fn(|i| line[if vertical { i % 8 } else { i / 16 }]);
                let bs = [1, 2, 3, 2];
                for batch in [false, true] {
                    let name = if batch { "batch" } else { "separate" };
                    group.bench_function(format!("edge16_{dir}_{name}"), |b| {
                        b.iter(|| {
                            let mut block = black_box(pixels);
                            let dsp = black_box(table);
                            if batch {
                                dsp.weak_edge(&mut block, stride, vertical, 36, bs, false)
                                    .unwrap();
                            } else {
                                for (i, strength) in bs.into_iter().enumerate() {
                                    let start = 4 * i * if vertical { stride } else { 1 };
                                    dsp.weak_luma(
                                        &mut block[start..],
                                        stride,
                                        vertical,
                                        36,
                                        strength,
                                    )
                                    .unwrap();
                                }
                            }
                            black_box(block)
                        })
                    });
                }
                let stride = 8;
                let pixels: [u8; 64] =
                    std::array::from_fn(|i| line[if vertical { i % 8 } else { i / 8 }]);
                group.bench_function(format!("edge8_{dir}"), |b| {
                    b.iter(|| {
                        let mut block = black_box(pixels);
                        black_box(table)
                            .weak_edge(&mut block, stride, vertical, 36, bs, true)
                            .unwrap();
                        black_box(block)
                    })
                });
            }
            if table
                .integer_diamond(source, reference, [8, 8], 2)
                .is_some()
            {
                group.bench_function("diamond_batch", |b| {
                    b.iter(|| {
                        black_box(table)
                            .integer_diamond(black_box(source), black_box(reference), [8, 8], 2)
                            .unwrap()
                    })
                });
                group.bench_function("diamond_separate", |b| {
                    b.iter(|| {
                        let dsp = black_box(table);
                        let src = black_box(source);
                        let r = black_box(reference);
                        [[24, 32], [40, 32], [32, 24], [32, 40]]
                            .map(|pos| dsp.luma_sad(src, r, pos, Sampling::Full, u32::MAX).unwrap())
                    })
                });
            }
            for (name, vertical) in [("weak_vertical", true), ("weak_horizontal", false)] {
                let edge = [92, 93, 94, 96, 103, 105, 107, 108];
                let pixels: [u8; 32] =
                    std::array::from_fn(|i| edge[if vertical { i % 8 } else { i / 4 }]);
                group.bench_function(name, |b| {
                    b.iter(|| {
                        let mut block = black_box(pixels);
                        let stride = if vertical { 8 } else { 4 };
                        black_box(table)
                            .weak_luma(&mut block, stride, vertical, 36, 2)
                            .unwrap();
                        black_box(block)
                    })
                });
            }
            group.bench_function("variance16", |b| {
                b.iter(|| black_box(table).luma_variance(black_box(source)).unwrap())
            });
            group.bench_function("gradient_offset", |b| {
                b.iter(|| {
                    black_box(table).gradient_offset(
                        black_box(source),
                        black_box(reference),
                        black_box([8, 8]),
                    )
                })
            });
            group.bench_function("variance_16x16", |b| {
                b.iter(|| black_box(table).variance_16x16(black_box(source)).unwrap())
            });
            group.bench_function("quadrant_variance_q12", |b| {
                b.iter(|| {
                    black_box(table)
                        .quadrant_variance_q12(black_box(source))
                        .unwrap()
                })
            });
            for (name, position, sampling, limit) in [
                ("integer_sad", [32, 32], Sampling::Full, u32::MAX),
                ("integer_reject", [32, 32], Sampling::Full, 500),
                ("half_sad", [34, 32], Sampling::Full, u32::MAX),
                ("quarter_sad", [33, 34], Sampling::Full, u32::MAX),
                ("quarter_staggered", [33, 34], Sampling::Staggered, u32::MAX),
                ("quarter_edge", [1, 2], Sampling::Staggered, u32::MAX),
            ] {
                group.bench_function(name, |b| {
                    b.iter(|| {
                        black_box(table)
                            .luma_sad(
                                black_box(source),
                                black_box(reference),
                                black_box(position),
                                sampling,
                                limit,
                            )
                            .unwrap()
                    })
                });
            }
            for (name, position) in [
                ("luma_integer", [32, 32]),
                ("luma_horizontal", [34, 32]),
                ("luma_diagonal", [34, 34]),
                ("luma_quarter", [33, 34]),
                ("luma_edge", [1, 2]),
            ] {
                group.bench_function(name, |b| {
                    b.iter(|| {
                        black_box(table)
                            .luma_4x4(black_box(reference), black_box(position))
                            .unwrap()
                    })
                });
            }
            group.bench_function("chroma_eighth", |b| {
                b.iter(|| {
                    black_box(table)
                        .chroma_4x4(black_box(reference), black_box([67, 69]))
                        .unwrap()
                })
            });
            group.bench_function("chroma_8x8", |b| {
                b.iter(|| {
                    black_box(table)
                        .chroma_8x8(black_box(reference), black_box([67, 69]))
                        .unwrap()
                })
            });
            let axial = table.axial_costs(source, reference, [8, 8]).is_some();
            if axial {
                group.bench_function("axial_batch", |b| {
                    b.iter(|| {
                        black_box(table)
                            .axial_costs(black_box(source), black_box(reference), black_box([8, 8]))
                            .unwrap()
                    })
                });
            }
            if table.staggered_cross(source, reference, [8, 8]).is_some() {
                if axial {
                    // Previous projected search on x86: a nine-point batch
                    // and four separate three-quarter-pixel interpolations.
                    group.bench_function("axial_cross_plus_four", |b| {
                        b.iter(|| {
                            let dsp = black_box(table);
                            let src = black_box(source);
                            let plane = black_box(reference);
                            let cross = dsp.staggered_cross(src, plane, black_box([8, 8])).unwrap();
                            let outer =
                                black_box([[29, 32], [35, 32], [32, 29], [32, 35]]).map(|pos| {
                                    dsp.luma_sad(src, plane, pos, Sampling::Staggered, u32::MAX)
                                        .unwrap()
                                });
                            (cross, outer)
                        })
                    });
                }
                group.bench_function("cross_batch", |b| {
                    b.iter(|| {
                        black_box(table)
                            .staggered_cross(
                                black_box(source),
                                black_box(reference),
                                black_box([8, 8]),
                            )
                            .unwrap()
                    })
                });
                group.bench_function("cross_separate", |b| {
                    let positions = [
                        [32, 32],
                        [30, 32],
                        [34, 32],
                        [32, 30],
                        [32, 34],
                        [31, 32],
                        [33, 32],
                        [32, 31],
                        [32, 33],
                    ];
                    b.iter(|| {
                        black_box(positions).map(|pos| {
                            black_box(table)
                                .luma_sad(source, reference, pos, Sampling::Staggered, u32::MAX)
                                .unwrap()
                        })
                    })
                });
            }
            let src = std::array::from_fn(|y| std::array::from_fn(|x| bytes[y * 32 + x]));
            let mut dst = [[0; 16]; 16];
            let shifted = std::array::from_fn(|y| std::array::from_fn(|x| bytes[y * 32 + x + 1]));
            group.bench_function("luma8_variance", |b| {
                b.iter(|| {
                    black_box(table)
                        .luma8_variance_q12(black_box(&src), black_box(1))
                        .unwrap()
                })
            });
            let other = Plane8::new(
                Plane {
                    data: &bytes,
                    stride: 32,
                },
                16,
                16,
            )
            .unwrap();
            group.bench_function("quadrant_moments", |b| {
                b.iter(|| {
                    black_box(table)
                        .quadrant_moments(black_box(source), black_box(other))
                        .unwrap()
                })
            });
            for (name, sparse) in [("gradient_full", false), ("gradient_sparse", true)] {
                group.bench_function(name, |b| {
                    b.iter(|| {
                        black_box(table).gradient_products(
                            black_box(&src),
                            black_box(&shifted),
                            black_box(sparse),
                        )
                    })
                });
            }
            for (name, pos) in [
                ("luma8_horizontal", [34, 32]),
                ("luma8_diagonal", [34, 34]),
                ("luma8_quarter", [33, 35]),
            ] {
                group.bench_function(name, |b| {
                    b.iter(|| {
                        black_box(table)
                            .luma_8x8(black_box(reference), black_box(pos))
                            .unwrap()
                    })
                });
            }
            group.bench_function("forward_quadrant_8x8", |b| {
                b.iter(|| {
                    black_box(table)
                        .forward_quadrant_8x8(black_box(&src), black_box(&dst), black_box(2))
                        .unwrap()
                })
            });
            let scaled = table.forward_quadrant_8x8(&src, &dst, 2).unwrap();
            group.bench_function("inverse_8x8_add", |b| {
                b.iter(|| {
                    black_box(table)
                        .add_inverse_8x8(black_box(&mut dst), black_box(2), black_box(&scaled))
                        .unwrap()
                })
            });
            group.bench_function("mb_diagonal", |b| {
                b.iter(|| {
                    black_box(table)
                        .luma_16x16(
                            black_box(reference),
                            black_box([34, 34]),
                            black_box(&mut dst),
                        )
                        .unwrap()
                })
            });
            group.bench_function("intra_satd", |b| {
                b.iter(|| {
                    black_box(table).intra_satd_16x16(black_box(&src), &src[0], &src[1], u32::MAX)
                })
            });
            group.bench_function("mb_satd_dc", |b| {
                b.iter(|| black_box(table).satd_dc_16x16(black_box(&src), black_box(&dst)))
            });
            let mut cross = [[[0u8; 16]; 16]; 5];
            for (name, pos) in [
                ("cross_integer", [32, 32]),
                ("cross_quarter", [33, 34]),
                ("cross_diagonal", [34, 34]),
                ("cross_horizontal", [34, 32]),
                ("cross_vertical", [32, 34]),
            ] {
                if table.luma_cross(reference, pos, &mut cross) {
                    let [x, y] = pos;
                    group.bench_function(format!("{name}_separate"), |b| {
                        b.iter(|| {
                            for (out, p) in cross.iter_mut().zip([
                                [x, y],
                                [x - 1, y],
                                [x + 1, y],
                                [x, y - 1],
                                [x, y + 1],
                            ]) {
                                black_box(table)
                                    .luma_16x16(black_box(reference), black_box(p), black_box(out))
                                    .unwrap();
                            }
                        })
                    });
                    group.bench_function(name, |b| {
                        b.iter(|| {
                            black_box(table).luma_cross(
                                black_box(reference),
                                black_box(pos),
                                black_box(&mut cross),
                            )
                        })
                    });
                }
            }
            group.bench_function("mb_satd", |b| {
                b.iter(|| black_box(table).satd_16x16(black_box(&src), black_box(&dst)))
            });
            let tile: [[u8; 8]; 8] = std::array::from_fn(|i| src[i][..8].try_into().unwrap());
            let top = tile[0];
            let left = tile.map(|line| line[0]);
            let block = std::array::from_fn(|i| tile[i / 4][i % 4]);
            let edge = left[..4].try_into().unwrap();
            for (name, search) in ["intra4_sad", "intra4_satd"]
                .into_iter()
                .zip([DspFns::intra4_sad, DspFns::intra4_satd])
            {
                if search(table, &block, top, edge, 127, 2, 12).is_some() {
                    group.bench_function(name, |b| {
                        b.iter(|| {
                            search(
                                black_box(table),
                                black_box(&block),
                                black_box(top),
                                black_box(edge),
                                black_box(127),
                                black_box(2),
                                black_box(12),
                            )
                        })
                    });
                }
            }
            if table
                .intra8_angles(&tile, src[0], left, 127, 2, 12)
                .is_some()
            {
                group.bench_function("intra8_angles", |b| {
                    b.iter(|| {
                        black_box(table).intra8_angles(
                            black_box(&tile),
                            black_box(src[0]),
                            black_box(left),
                            black_box(127),
                            black_box(2),
                            black_box(12),
                        )
                    });
                });
            }
            group.bench_function("intra8_separate", |b| {
                b.iter(|| {
                    let dsp = black_box(table);
                    let src = black_box(&tile);
                    [
                        dsp.satd_8x8(src, &[black_box(top); 8]),
                        dsp.satd_8x8(src, &black_box(left).map(|p| [p; 8])),
                        dsp.satd_8x8(src, &[[black_box(127); 8]; 8]),
                    ]
                })
            });
            group.bench_function("intra8_satd", |b| {
                b.iter(|| {
                    black_box(table).intra8_satd(
                        black_box(&tile),
                        black_box(top),
                        black_box(left),
                        black_box(127),
                    )
                })
            });
            group.bench_function("mb_scaled_rms", |b| {
                b.iter(|| black_box(table).scaled_rms_16x16(black_box(&src), black_box(&dst)))
            });
            let a = Plane {
                data: &bytes[1..],
                stride: 32,
            };
            let p = Plane {
                data: &bytes,
                stride: 32,
            };
            let mut pixels = [0; 256];
            for (name, limit) in [("copy_ssd", u32::MAX), ("copy_ssd_reject", 500)] {
                group.bench_function(name, |b| {
                    b.iter(|| {
                        black_box(table)
                            .block_error::<16>(
                                black_box(a),
                                black_box(p),
                                Some((black_box(&mut pixels), 16)),
                                black_box(limit),
                            )
                            .unwrap()
                    })
                });
            }
            let q = h264::Quant4::new([13107, 8066, 5243], 20).unwrap();
            let uv = std::array::from_fn(|y| std::array::from_fn(|x| bytes[y * 32 + x]));
            let prediction = table.chroma_8x8(reference, [67, 69]).unwrap();
            let mut ac = [[0; 16]; 4];
            group.bench_function("chroma_levels", |b| {
                b.iter(|| {
                    black_box(table).chroma_levels(
                        black_box(&uv),
                        black_box(&prediction),
                        black_box(q),
                        black_box(&mut ac),
                    )
                })
            });
            let mut levels = [[0; 16]; 16];
            group.bench_function("inter_levels", |b| {
                b.iter(|| {
                    black_box(table).inter_levels(
                        black_box(&src),
                        black_box(&dst),
                        black_box(q),
                        black_box(&mut levels),
                    )
                })
            });
            group.bench_function("inter_levels_empty", |b| {
                b.iter(|| {
                    black_box(table).inter_levels(
                        black_box(&src),
                        black_box(&src),
                        black_box(q),
                        black_box(&mut levels),
                    )
                })
            });
            group.bench_function("intra16_levels", |b| {
                b.iter(|| {
                    black_box(table).intra16_levels(
                        black_box(&src),
                        black_box(&dst),
                        black_box(q),
                        black_box(&mut levels),
                    )
                })
            });
            group.finish();
        }
    }

    fn coefficients(c: &mut Criterion) {
        let mut group = c.benchmark_group("coefficients");
        let block = std::array::from_fn(|i| i as i32 * 47 - 255);
        let coeff = std::array::from_fn::<_, 64, _>(|i| i as i32 * 29 - 1000);
        let factors = std::array::from_fn::<_, 64, _>(|i| if i % 2 == 0 { 5243 } else { 13107 });
        let src = std::array::from_fn(|y| std::array::from_fn(|x| (x * 23 + y * 37) as u8));
        let pred = [[119; 16]; 16];
        let top = std::array::from_fn(|i| i as u8 * 7);
        group.bench_function("hadamard4", |b| {
            b.iter(|| h264::hadamard4(black_box(block)))
        });
        group.bench_function("quantize_chroma_dc", |b| {
            b.iter(|| {
                h264::quantize(
                    black_box(&[19, -420, -31, 707]),
                    &[black_box(8192); 4],
                    (1 << 19) / 3,
                    19,
                )
            })
        });
        group.bench_function("inverse_chroma_dc", |b| {
            b.iter(|| h264::inverse_chroma_dc(black_box([7, 0, -5, 3]), black_box(192), 1))
        });
        group.bench_function("quantize4", |b| {
            b.iter(|| h264::quantize(black_box(&block), black_box(&[8192; 16]), (1 << 19) / 3, 19))
        });
        group.bench_function("quantize8", |b| {
            b.iter(|| h264::quantize(black_box(&coeff), black_box(&factors), (1 << 20) / 3, 20))
        });
        group.bench_function("nearest8", |b| {
            b.iter(|| h264::nearest_levels(black_box(&coeff), black_box(&factors), 20))
        });
        group.bench_function("rescale8", |b| {
            b.iter(|| h264::rescale(black_box(&coeff), black_box(&[25; 64]), black_box(4), 2))
        });
        group.bench_function("inverse_step", |b| {
            b.iter(|| h264::inverse_step(black_box(&block), black_box(&[2; 16]), black_box(-50)))
        });
        group.bench_function("intra_sad8", |b| {
            b.iter(|| {
                h264::intra_sad(
                    black_box(&[[129; 8]; 8]),
                    black_box([31; 8]),
                    black_box([203; 8]),
                    black_box(127),
                )
            })
        });
        group.bench_function("intra_sad16", |b| {
            b.iter(|| {
                h264::intra_sad(
                    black_box(&src),
                    black_box(top),
                    black_box(top),
                    black_box(127),
                )
            })
        });
        group.bench_function("intra_plane", |b| {
            b.iter(|| h264::intra_plane(black_box(&src), black_box([4032, -101, 413])))
        });
        group.bench_function("residual_pairs", |b| {
            b.iter(|| h264::residual_pairs(black_box(&src), black_box(&pred)))
        });
        group.bench_function("edge_strength", |b| {
            b.iter(|| h264::edge_strength(black_box(&src)))
        });
        group.bench_function("reconstructed_error", |b| {
            b.iter(|| {
                h264::reconstructed_error(
                    black_box(&[120; 16]),
                    black_box(&[96; 16]),
                    black_box(&block),
                )
            })
        });
        let mut dst = src;
        group.bench_function("add_dc8", |b| {
            b.iter(|| h264::add_dc8(black_box(&mut dst), black_box(3), black_box(-5)))
        });
        group.finish();
    }

    fn preview(c: &mut Criterion) {
        let mut group = c.benchmark_group("preview");
        let a: [u8; 1920] = std::array::from_fn(|i| ((i * 101) ^ (i * i / 11)) as u8);
        let b = a.map(|pixel| pixel.rotate_left(3));
        let mut row = [0u8; 480];
        group.bench_function("row", |ben| {
            ben.iter(|| h264::preview_row(black_box(&mut row), black_box(&a), black_box(&b)))
        });
        // Keep the lengths known, as they are at the call sites.
        fn sad<const N: usize>(a: &[u8], b: &[u8]) -> u32 {
            let x = black_box(a.first_chunk::<N>().unwrap());
            let y = black_box(b.first_chunk::<N>().unwrap());
            h264::packed_sad(x, y)
        }
        group.bench_function("sad16", |ben| ben.iter(|| sad::<16>(&a, &b)));
        group.bench_function("sad28", |ben| ben.iter(|| sad::<28>(&a, &b)));
        group.bench_function("sad64", |ben| ben.iter(|| sad::<64>(&a, &b)));
        group.bench_function("sad576", |ben| ben.iter(|| sad::<576>(&a, &b)));
        let hist: [u16; 16] = std::array::from_fn(|i| i as u16 * 4 + 6);
        let mut reverse = hist;
        reverse.reverse();
        group.bench_function("histogram", |ben| {
            ben.iter(|| h264::histogram_sad(black_box(&hist), black_box(&reverse)))
        });
        group.bench_function("moments", |ben| {
            ben.iter(|| h264::preview_moments(black_box(&a[..576]), black_box(&b[..576])))
        });
        group.finish();
    }

    fn blocks(c: &mut Criterion) {
        let mut group = c.benchmark_group("blocks");
        let input = std::array::from_fn(|i| (i as i32 * 47) % 511 - 255);
        let scaled = h264::forward(input);
        group.bench_function("forward", |b| b.iter(|| h264::forward(black_box(input))));
        group.bench_function("inverse", |b| b.iter(|| h264::inverse(black_box(scaled))));
        group.bench_function("satd", |b| b.iter(|| h264::satd(black_box(input))));
        group.bench_function("hadamard_dc", |b| {
            b.iter(|| h264::hadamard(black_box([17, 29, -41, 13])))
        });
        for (name, bs, chroma) in [
            ("weak_luma", 2, false),
            ("strong_luma", 4, false),
            ("weak_chroma", 2, true),
            ("strong_chroma", 4, true),
        ] {
            group.bench_function(name, |b| {
                b.iter(|| {
                    let mut line = black_box([92, 93, 94, 96, 103, 105, 107, 108]);
                    h264::deblock(&mut line, black_box(36), black_box(bs), black_box(chroma));
                    line
                })
            });
        }
        group.finish();
    }

    // What decoders do with whole blocks in place.
    fn decoding(c: &mut Criterion) {
        let source: [u8; 32 * 21] = std::array::from_fn(|i| ((i * 101) ^ (i * i / 11)) as u8);
        let mut kernels = vec![("portable", BlockFns::portable())];
        if !std::ptr::eq(BlockFns::detect(), BlockFns::portable()) {
            kernels.push(("detected", BlockFns::detect()));
        }
        for (backend, table) in kernels {
            let mut group = c.benchmark_group(format!("decoding/{backend}"));
            let mut picture = [128u8; 32 * 16];
            for (name, phase) in [
                ("luma_copy", [0, 0]),
                ("luma_vertical", [0, 2]),
                ("luma_diagonal", [1, 1]),
                ("luma_centre", [2, 2]),
            ] {
                group.bench_function(name, |b| {
                    let src = black_box(&source);
                    b.iter(|| table.luma(&mut picture, 32, src, 32, [16, 16], black_box(phase)))
                });
            }
            group.bench_function("chroma", |b| {
                let src = black_box(&source);
                b.iter(|| table.chroma(&mut picture, 32, src, 32, [8, 8], black_box([3, 5])))
            });
            group.bench_function("average", |b| {
                let src = black_box(&source);
                b.iter(|| table.average(&mut picture, 32, src, 32, [16, 16]))
            });
            group.bench_function("combine", |b| {
                let src = black_box(&source);
                let weights = black_box([40, 24]);
                b.iter(|| table.combine(&mut picture, 32, src, 32, [16, 16], weights, 0, 6))
            });
            for width in [8, 16] {
                let size = [width, width];
                group.bench_function(format!("scale_{width}"), |b| {
                    b.iter(|| table.scale(&mut picture, 32, size, black_box(41), 1, 6))
                });
                group.bench_function(format!("explicit_combine_{width}"), |b| {
                    let src = black_box(&source);
                    let weights = black_box([14, -70]);
                    b.iter(|| table.combine(&mut picture, 32, src, 32, size, weights, 2, 7))
                });
            }
            let block: [i16; 64] = std::array::from_fn(|i| ((i * 47) % 511) as i16 - 255);
            group.bench_function("add_4x4", |b| {
                let block = black_box(block.first_chunk().expect("64 values"));
                b.iter(|| table.add_4x4(&mut picture, 32, block))
            });
            group.bench_function("add_8x8", |b| {
                b.iter(|| table.add_8x8(&mut picture, 32, black_box(&block)))
            });
            group.finish();
        }
    }

    pub(super) fn run() {
        let mut criterion = Criterion::default().configure_from_args();
        motion(&mut criterion);
        coefficients(&mut criterion);
        preview(&mut criterion);
        blocks(&mut criterion);
        decoding(&mut criterion);
        criterion.final_summary();
    }
}

fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    native::run();
}

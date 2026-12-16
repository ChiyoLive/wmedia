//! Native microbenchmarks. Fixtures are prepared outside the timed loops.
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use criterion::Criterion;
    use std::hint::black_box;
    use wmedia_core::Plane;
    use wmedia_dsp::h264::{self, DspFns, Plane8, Sampling};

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
        let mut kernels = vec![("scalar", DspFns::scalar())];
        if !std::ptr::eq(DspFns::detect(), DspFns::scalar()) {
            kernels.push(("detected", DspFns::detect()));
        }
        for (backend, table) in kernels {
            let mut group = c.benchmark_group(format!("motion/{backend}"));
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
            group.bench_function("mb_satd", |b| {
                b.iter(|| black_box(table).satd_16x16(black_box(&src), black_box(&dst)))
            });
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
            group.finish();
        }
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

    pub(super) fn run() {
        let mut criterion = Criterion::default().configure_from_args();
        motion(&mut criterion);
        blocks(&mut criterion);
        criterion.final_summary();
    }
}

fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    native::run();
}

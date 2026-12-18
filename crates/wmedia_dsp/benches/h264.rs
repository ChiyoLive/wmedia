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
            group.bench_function("variance_16x16", |b| {
                b.iter(|| black_box(table).variance_16x16(black_box(source)).unwrap())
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
            let src = std::array::from_fn(|y| std::array::from_fn(|x| bytes[y * 32 + x]));
            let mut dst = [[0; 16]; 16];
            group.bench_function("forward_8x8", |b| {
                b.iter(|| {
                    black_box(table)
                        .forward_8x8(black_box(&src), black_box(&dst), black_box(2))
                        .unwrap()
                })
            });
            let scaled = table.forward_8x8(&src, &dst, 2).unwrap();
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
            let mut cross = [[[0u8; 16]; 16]; 5];
            for (name, pos) in [
                ("cross_integer", [32, 32]),
                ("cross_quarter", [33, 34]),
                ("cross_diagonal", [34, 34]),
            ] {
                if table.luma_cross(reference, pos, &mut cross) {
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

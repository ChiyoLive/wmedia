//! Native microbenchmarks of the VP8 and VP9 kernels.
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use criterion::Criterion;
    use std::hint::black_box;
    use wmedia_dsp::{
        vp8::{self, Vp8Fns},
        vp9::{self, AROUND, Coefficient, FILTERS, Intra, Sample, Vp9Fns},
    };

    const STRIDE: usize = 96;

    // Smooth enough for every filter of the loop.
    fn samples<S: Sample>() -> Vec<S> {
        let half = (S::MOST + 1) / 2;
        let sample = |i| S::from_i32(half + (i * i / 7) as i32 % 3);
        (0..STRIDE * (64 + AROUND)).map(sample).collect()
    }

    fn vp8(c: &mut Criterion) {
        let mut tables = vec![("portable", Vp8Fns::portable())];
        if !std::ptr::eq(Vp8Fns::detect(), Vp8Fns::portable()) {
            tables.push(("detected", Vp8Fns::detect()));
        }
        let (src, mut dst) = (samples::<u8>(), samples::<u8>());
        let blocks: [i16; 32] = std::array::from_fn(|i| (i * 47 % 511) as i16 - 255);
        let limits = vp8::Limits {
            edge: 60,
            interior: 20,
            variance: 2,
        };
        for (backend, fns) in tables {
            let mut group = c.benchmark_group(format!("vp8/{backend}"));
            for (name, size, phase) in [
                ("six_tap_16x16_x", [16, 16], [2, 0]),
                ("six_tap_16x16_y", [16, 16], [0, 2]),
                ("six_tap_16x16_xy", [16, 16], [2, 2]),
                ("six_tap_4x4_xy", [4, 4], [2, 2]),
            ] {
                group.bench_function(name, |b| {
                    b.iter(|| {
                        let phase = black_box(phase);
                        fns.six_tap(&mut dst, STRIDE, black_box(&src), STRIDE, size, phase);
                    })
                });
            }
            group.bench_function("add_pair", |b| {
                b.iter(|| fns.add_pair(&mut dst, STRIDE, black_box(&blocks)))
            });
            for (name, edge) in [
                ("luma_vertical", vp8::Edge::Vertical),
                ("luma_horizontal", vp8::Edge::Horizontal),
            ] {
                group.bench_function(name, |b| {
                    b.iter(|| {
                        dst.copy_from_slice(&src);
                        fns.luma(&mut dst, STRIDE, edge, true, black_box(limits));
                    })
                });
            }
            group.finish();
        }
    }

    fn vp9<S: Sample>(c: &mut Criterion, bits: usize) {
        let mut tables = vec![("portable", Vp9Fns::<S>::portable())];
        if !std::ptr::eq(S::kernels(), Vp9Fns::portable()) {
            tables.push(("detected", S::kernels()));
        }
        let (src, mut dst) = (samples::<S>(), samples::<S>());
        let limits = [vp9::Limits {
            edge: 60,
            interior: 20,
            variance: 32,
        }; 8];
        for (backend, fns) in tables {
            let mut group = c.benchmark_group(format!("vp9_{bits}bit/{backend}"));
            for (name, size, phase, average) in [
                ("predict_64x64_x", 64, [4, 0], false),
                ("predict_64x64_y", 64, [0, 4], false),
                ("predict_64x64_xy", 64, [4, 4], false),
                ("predict_8x8_xy_average", 8, [4, 4], true),
            ] {
                group.bench_function(name, |b| {
                    b.iter(|| {
                        let (src, phase) = (black_box(&src), black_box(phase));
                        let (size, taps) = ([size; 2], &FILTERS[0]);
                        fns.predict(&mut dst, STRIDE, src, STRIDE, size, taps, phase, average);
                    })
                });
            }
            for size in 0..4 {
                let n = 4 << size;
                // The kernel clears what it used.
                let block: Vec<_> = (0..n * n)
                    .map(|i| S::Coefficient::from_i32((i * 47 % 255) as i32 - 127))
                    .collect();
                let mut used = block.clone();
                group.bench_function(format!("inverse_{n}x{n}"), |b| {
                    b.iter(|| {
                        used.copy_from_slice(&block);
                        fns.inverse(size, 0, black_box(&mut used), n, &mut dst, STRIDE);
                    })
                });
            }
            group.bench_function("intra_16x16_true_motion", |b| {
                b.iter(|| {
                    let (above, left) = (black_box(&src[STRIDE..]), &src[7..]);
                    fns.intra(2, Intra::TrueMotion, &mut dst, STRIDE, above, left);
                })
            });
            for (name, edge) in [
                ("filter_16_vertical", vp9::Edge::Vertical),
                ("filter_16_horizontal", vp9::Edge::Horizontal),
            ] {
                group.bench_function(name, |b| {
                    b.iter(|| {
                        dst.copy_from_slice(&src);
                        fns.filter(&mut dst, STRIDE, edge, 16, black_box(&limits));
                    })
                });
            }
            group.finish();
        }
    }

    pub(super) fn run() {
        let mut criterion = Criterion::default().configure_from_args();
        vp8(&mut criterion);
        vp9::<u8>(&mut criterion, 8);
        vp9::<u16>(&mut criterion, 10);
        criterion.final_summary();
    }
}

fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    native::run();
}

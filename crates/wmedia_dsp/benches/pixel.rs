//! Measure row packing, color conversion and filtering independently of frame handling.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use criterion::{Criterion, Throughput};
    use fearless_simd::{SimdBase, dispatch, f32x4 as F};
    use std::hint::black_box;
    use wmedia_dsp::pixel::{Cubic, Layout, Matrix, Tap, cubic, half_row, sample, swap_rb};

    let mut c = Criterion::default().configure_from_args();
    // An HD chroma row, then the same vector length with a one-pair remainder.
    for n in [960, 961] {
        let mut u: Vec<_> = (0..n).map(|i| i as u8).collect();
        let mut v: Vec<_> = u.iter().rev().copied().collect();
        let mut uv = vec![0; 2 * n];
        assert!(Layout::portable().pack(&u, &v, &mut uv));
        for (name, layout) in [
            ("portable", Layout::portable()),
            ("detected", Layout::detect()),
        ] {
            let mut rows = c.benchmark_group(format!("pixel/{n}/{name}"));
            rows.throughput(Throughput::Elements(n as u64));
            rows.bench_function("pack", |b| {
                b.iter(|| layout.pack(black_box(&u), black_box(&v), black_box(&mut uv)))
            });
            rows.bench_function("split", |b| {
                b.iter(|| layout.split(black_box(&uv), black_box(&mut u), black_box(&mut v)))
            });
            rows.finish();
        }
    }

    let level = fearless_simd::Level::baseline();
    let top = std::array::from_fn::<_, 1920, _>(|i| i as u8);
    let bottom = top.map(|v| v.wrapping_mul(23));
    let mut row = [0; 960];
    c.bench_function("pixel/half_row", |b| b.iter(|| {
        dispatch!(fearless_simd::Level::new(), s => half_row(s, black_box(&top), black_box(&bottom), black_box(&mut row)));
    }));
    let rgba = std::array::from_fn::<_, { 1920 * 4 }, _>(|i| i as u8);
    let mut bgra = [0; 1920 * 4];
    c.bench_function("pixel/swap_rb", |b| {
        b.iter(|| {
            dispatch!(fearless_simd::Level::new(), s => swap_rb(s, black_box(&rgba), black_box(&mut bgra)));
        })
    });
    let matrix = Matrix::new(1, false).unwrap();
    let mut color = c.benchmark_group("pixel/bt709_limited");
    color.bench_function("yuv", |b| {
        let data = [
            [182., 0., 21., 255.],
            [51., 127., 6., 155.],
            [92., 13., 32., 9.],
        ];
        b.iter(|| {
            dispatch!(level, s => {
                let input = black_box(data).map(|v| F::from_slice(s, &v));
                matrix.yuv(input).map(<[f32; 4]>::from)
            })
        })
    });
    color.bench_function("rgb", |b| {
        let data = [
            [91., 16., 120., 235.],
            [113., 135., 161., 90.],
            [145., 245., 45., 63.],
        ];
        b.iter(|| {
            dispatch!(level, s => {
                let input = black_box(data).map(|v| F::from_slice(s, &v));
                matrix.rgb(input).map(<[f32; 4]>::from)
            })
        })
    });
    color.finish();

    let pixels = std::array::from_fn::<_, 16, _>(|p| [p as f32 * 11., 128., 64., 255.]);

    let mut filter = c.benchmark_group("pixel/rgba");
    let positions = [0., 0.75, 1.25, 2.5];
    let (x, y) = (positions.map(|v| Tap::linear(v, 4)), Tap::linear(1.75, 4));
    filter.bench_function("bilinear", |b| {
        b.iter(|| {
            dispatch!(level, s => sample(s, black_box(x), black_box(y), |xs, row| {
                std::array::from_fn::<_,4,_>(|k| F::from_fn(s, |i| pixels[4 * row + xs[i]][k]))
            }).map(<[f32;4]>::from))
        })
    });
    let (x, y) = (positions.map(|v| Cubic::new(v, 4)), Cubic::new(1.75, 4));
    filter.bench_function("bicubic", |b| {
        b.iter(|| {
            dispatch!(level, s => cubic(s, black_box(x), black_box(y), |xs, row| {
                std::array::from_fn::<_,4,_>(|k| F::from_fn(s, |i| pixels[4 * row + xs[i]][k]))
            }).map(<[f32;4]>::from))
        })
    });
    filter.finish();
    c.final_summary();
}

#[cfg(target_arch = "wasm32")]
fn main() {}

//! Measure row packing, color conversion and filtering independently of frame handling.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use criterion::{Criterion, Throughput};
    use std::hint::black_box;
    use wmedia_dsp::pixel::{Cubic, Layout, Matrix, Tap, cubic, quantize, sample};

    let mut c = Criterion::default().configure_from_args();
    // An HD chroma row, then the same vector length with a one-pair remainder.
    for n in [960, 961] {
        let mut u: Vec<_> = (0..n).map(|i| i as u8).collect();
        let mut v: Vec<_> = u.iter().rev().copied().collect();
        let mut uv = vec![0; 2 * n];
        assert!(Layout::scalar().pack(&u, &v, &mut uv));
        for (name, layout) in [("scalar", Layout::scalar()), ("detected", Layout::detect())] {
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

    let matrix = Matrix::new(1, false).unwrap();
    let mut color = c.benchmark_group("pixel/bt709_limited");
    color.bench_function("yuv", |b| {
        b.iter(|| matrix.yuv(black_box([182., 51., 92.])).map(quantize))
    });
    color.bench_function("rgb", |b| {
        b.iter(|| matrix.rgb(black_box([91., 113., 145.])).map(quantize))
    });
    color.finish();

    let pixels = std::array::from_fn::<_, 16, _>(|p| [p as f32 * 11., 128., 64., 255.]);
    let read = |x: usize, y: usize| pixels[4 * y + x];
    let mut filter = c.benchmark_group("pixel/rgba");
    let (x, y) = (Tap::linear(1.25, 4), Tap::linear(1.75, 4));
    filter.bench_function("bilinear", |b| {
        b.iter(|| sample(black_box(x), black_box(y), black_box(read)))
    });
    let (x, y) = (Cubic::new(1.25, 4), Cubic::new(1.75, 4));
    filter.bench_function("bicubic", |b| {
        b.iter(|| cubic(black_box(x), black_box(y), black_box(read)))
    });
    filter.finish();
    c.final_summary();
}

#[cfg(target_arch = "wasm32")]
fn main() {}

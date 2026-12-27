//! Compare both phases of short and long DCT-IV rotations.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use criterion::Criterion;
    use std::hint::black_box;
    use wmedia_dsp::dct4::Rotations;

    let mut c = Criterion::default().configure_from_args();
    for n in [64, 512] {
        let mut x: Vec<_> = (0..2 * n).map(|i| (i as f32).sin()).collect();
        let w: Vec<_> = (0..n)
            .map(|i| {
                let (s, c) = (i as f32 * 0.01).sin_cos();
                [c, s]
            })
            .collect();
        let mut re = vec![0.; n];
        let mut im = vec![0.; n];
        for (name, backend) in [
            ("scalar", Rotations::scalar()),
            ("detected", Rotations::detect()),
        ] {
            let mut group = c.benchmark_group(format!("dct4/{}/{name}", 2 * n));
            group.bench_function("pre", |b| {
                b.iter(|| backend.pre(black_box(&x), &w, black_box(&mut re), black_box(&mut im)))
            });
            group.bench_function("post", |b| {
                b.iter(|| backend.post(black_box(&re), &im, &w, black_box(&mut x)))
            });
            group.finish();
        }
    }
    c.final_summary();
}

#[cfg(target_arch = "wasm32")]
fn main() {}

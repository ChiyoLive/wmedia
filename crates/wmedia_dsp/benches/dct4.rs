//! Compare both phases of short and long DCT-IV rotations.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use criterion::Criterion;
    use std::hint::black_box;
    use wmedia_dsp::dct4::{Dct4, Rotations};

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
            ("portable", Rotations::portable()),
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
        // A normalized DCT-IV is its own inverse. Reuse the buffers across iterations.
        let len = 2 * n;
        let mut plan = Dct4::new(len, (2.0 / len as f64).sqrt());
        c.bench_function(&format!("dct4/{len}/plan"), |b| {
            b.iter(|| plan.run(black_box(&mut x)))
        });
    }
    for len in [32, 64] {
        let mut plan = Dct4::side_by_side(len, (2.0 / len as f64).sqrt(), 8);
        let mut x: Vec<[f32; 8]> = (0..len)
            .map(|i| std::array::from_fn(|j| ((8 * i + j) as f32).sin()))
            .collect();
        c.bench_function(&format!("dct4/{len}/lanes"), |b| {
            b.iter(|| plan.run_lanes(black_box(&mut x)))
        });
    }
    c.final_summary();
}

#[cfg(target_arch = "wasm32")]
fn main() {}

//! Compare Opus pitch search and autocorrelation with the scalar definition.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use criterion::Criterion;
    use std::hint::black_box;
    use wmedia_dsp::opus::{pitch_xcorr, pitch_xcorr_scalar};

    let mut c = Criterion::default().configure_from_args();
    // SILK pitch search, CELT pitch search and linear prediction, then PLC.
    for (samples, lags) in [
        (40, 65),
        (80, 22),
        (120, 244),
        (240, 244),
        (988, 5),
        (332, 155),
        (1000, 25),
    ] {
        let y: Vec<_> = (0..samples + lags - 1).map(|i| (i as f32).sin()).collect();
        let x = &y[lags - 1..];
        let mut out = vec![0.0; lags];
        let mut group = c.benchmark_group(format!("pitch_xcorr/{samples}x{lags}"));
        group.bench_function("scalar", |b| {
            b.iter(|| pitch_xcorr_scalar(black_box(x), black_box(&y), black_box(&mut out)))
        });
        group.bench_function("detected", |b| {
            b.iter(|| pitch_xcorr(black_box(x), black_box(&y), black_box(&mut out)))
        });
        group.finish();
    }
    c.final_summary();
}

#[cfg(target_arch = "wasm32")]
fn main() {}

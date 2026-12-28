//! Opus pitch search, fixed-point prediction and the CELT transform.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use criterion::Criterion;
    use std::hint::black_box;
    use wmedia_dsp::opus::{
        Complex, FftRotations, analysis_filter, fft, pitch_xcorr, stereo_moments,
    };

    let mut c = Criterion::default().configure_from_args();
    // SILK pitch search, CELT pitch search and linear prediction, then PLC.
    for (samples, lags) in [
        (40, 3),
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
        group.bench_function("detected", |b| {
            b.iter(|| pitch_xcorr(black_box(x), black_box(&y), black_box(&mut out)))
        });
        group.finish();
    }
    let stereo: [f32; 1920] = std::array::from_fn(|i| (i as f32 * 0.0625).sin());
    c.bench_function("stereo_moments/960", |b| {
        b.iter(|| stereo_moments(black_box(&stereo)))
    });
    let mut group = c.benchmark_group("tonality");
    let mut mixed = [0.; 960];
    for channels in [1, 2] {
        group.bench_function(format!("mix/{channels}"), |b| {
            b.iter(|| {
                wmedia_dsp::opus::analysis_mix(
                    black_box(&mut mixed),
                    black_box(&stereo),
                    channels,
                    0,
                    1..channels,
                    32768.,
                )
            })
        });
    }
    let mut windowed = [Complex::default(); 480];
    let pcm: [f32; 720] = std::array::from_fn(|i| stereo[i]);
    let slope = std::array::from_fn(|i| i as f32 / 240.);
    group.bench_function("window", |b| {
        b.iter(|| {
            wmedia_dsp::opus::analysis_window(
                black_box(&mut windowed),
                black_box(&pcm),
                black_box(&slope),
            )
        })
    });
    let basis = wmedia_dsp::opus::AnalysisDct::new(&std::array::from_fn(|i| stereo[i]));
    group.bench_function("dct", |b| {
        b.iter(|| {
            black_box(&basis).project(
                black_box(&stereo[..18]),
                black_box(&stereo[18..36]),
                black_box(&stereo[36..54]),
            )
        })
    });
    for (n, stride, inputs) in [(32, 32, 25), (24, 72, 32), (24, 72, 24), (2, 2, 24)] {
        let weights: Vec<i8> = (0..stride * inputs).map(|j| (j * 19) as i8).collect();
        let mut out = [0.; 32];
        group.bench_function(format!("gemm/{n}x{inputs}"), |b| {
            b.iter(|| {
                wmedia_dsp::opus::gemm_accum(
                    black_box(&mut out[..n]),
                    black_box(&weights),
                    stride,
                    black_box(&stereo[..inputs]),
                )
            })
        });
    }
    group.finish();

    let mut group = c.benchmark_group("silk/analysis_filter");
    let x: [i16; 320] = std::array::from_fn(|i| (i * 433) as i16);
    let mut out = [0; 320];
    let taps: [i16; 16] = std::array::from_fn(|i| 1300 / (i + 1) as i16);
    for order in [10, 16] {
        group.bench_function(order.to_string(), |b| {
            b.iter(|| {
                analysis_filter(
                    black_box(&mut out),
                    black_box(&x),
                    black_box(&taps[..order]),
                );
            })
        });
    }
    group.finish();

    let mut group = c.benchmark_group("celt/fft");
    let rotations = FftRotations::new(&std::array::from_fn(|i| {
        let phase = -std::f64::consts::TAU * i as f64 / 480.;
        [phase.cos() as f32, phase.sin() as f32]
    }));
    for n in [60, 120, 240, 480] {
        let input: Vec<_> = (0..n)
            .map(|i| Complex {
                r: (i as f32).cos(),
                i: (i as f32).sin(),
            })
            .collect();
        group.bench_function(n.to_string(), |b| {
            b.iter_batched_ref(
                || input.clone(),
                |buf| fft(black_box(buf), black_box(&rotations)),
                criterion::BatchSize::SmallInput,
            )
        });
    }
    group.finish();
    c.final_summary();
}

#[cfg(target_arch = "wasm32")]
fn main() {}

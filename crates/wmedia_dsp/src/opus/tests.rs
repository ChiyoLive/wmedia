use super::{dispatch::run, pitch_xcorr};
use fearless_simd::Level;

#[test]
fn fallback_matches_detection_including_partial_vectors() {
    let y: Vec<_> = (0..320).map(|i| (i as f32 * 1.37).sin()).collect();
    for n in 1..=128 {
        for lags in 1..=96 {
            let x = &y[..n];
            let y = &y[..n + lags - 1];
            let mut base = [0.; 96];
            let mut fallback = [0.; 96];
            pitch_xcorr(x, y, &mut base[..lags]);
            run(Level::fallback(), x, y, &mut fallback[..lags]);
            assert_eq!(base.map(f32::to_bits), fallback.map(f32::to_bits));
        }
    }
}

#[test]
fn clipped_samples_round_ties_to_even_including_the_tail() {
    use super::{float_to_short, short_to_float};
    let input = [
        -32769.,
        -32766.5,
        -3.5,
        -0.5,
        0.5,
        2.5,
        32766.5,
        f32::NAN,
        32768.,
        -7.5,
        0.5,
    ];
    let mut out = [9; 12];
    float_to_short(&mut out, &input);
    assert_eq!(
        out,
        [-32768, -32766, -4, 0, 0, 2, 32766, 0, 32767, -8, 0, 9]
    );
    let mut inverse = [0.; 11];
    short_to_float(&mut inverse, &out);
    assert_eq!(
        inverse,
        [
            -32768., -32766., -4., 0., 0., 2., 32766., 0., 32767., -8., 0.
        ]
    );
}

#[test]
fn filters_keep_the_first_tap_and_the_last_partial_group_in_order() {
    use super::{fir5, lpc_residual, pitch_downsample};
    let mut impulse = [0.; 13];
    impulse[1] = 1.;
    fir5(&mut impulse, &[1., 2., 3., 4., 5.]);
    assert_eq!(
        impulse,
        [0., 1., 1., 2., 3., 4., 5., 0., 0., 0., 0., 0., 0.]
    );
    let mut out = [0.; 13];
    lpc_residual(&mut out, &[1., 0., 0., 0., 0., 0.], &impulse);
    assert_eq!(out, [0., 0., 0., 0., 0., 0., 1., -5., 0., 0., 0., 0., 0.]);
    let mut low = [0.; 6];
    pitch_downsample(&[&impulse], &mut low);
    assert_eq!(low, [0.25, 1.25, 3., 3.5, 0., 0.]);
}

#[test]
fn double_precision_subtotals_and_distinct_lags() {
    use super::{accumulate_four, inner_product};
    let a = [1e20, 1., -1e20, 2., 3., 4., 5., 6., 7.];
    assert_eq!(inner_product(&a, &[1.; 9]), 27.);
    let mut state = [1., 2., 3., 4.];
    accumulate_four(&[1., -2.], &[1., 2., 3., 4., 5.], &mut state);
    assert_eq!(state, [-2., -2., -2., -2.]);
}

#[test]
fn impulses_at_both_ends_have_the_expected_phase_at_every_fft_length() {
    use super::{Complex, fft};
    let table = std::array::from_fn(|i| {
        let a = -std::f64::consts::TAU * i as f64 / 480.;
        [a.cos() as f32, a.sin() as f32]
    });
    for n in [60, 120, 240, 480] {
        let mut buf = vec![Complex::default(); n];
        buf[0].r = 1.;
        fft(&mut buf, &super::FftRotations::new(&table));
        assert!(buf.iter().all(|v| v.r == 1. && v.i == 0.));
        // The last sample stays last in digit-reversed order. An
        // impulse there advances the phase by one bin at every step.
        buf.fill(Complex::default());
        buf[n - 1].r = 1.;
        fft(&mut buf, &super::FftRotations::new(&table));
        for (k, v) in buf.iter().enumerate() {
            let phase = std::f64::consts::TAU * k as f64 / n as f64;
            assert!(
                (v.r - phase.cos() as f32).abs() < 1e-6 && (v.i - phase.sin() as f32).abs() < 1e-6
            );
        }
    }
}

#[test]
fn comb_feedback_observes_earlier_groups_and_the_tail() {
    use super::comb;
    let mut buf = [0.; 21];
    buf[2] = 1.;
    let mut dst = [0.; 13];
    let gains = [[0.; 3], [0.5, 0., 0.]];
    comb(&mut buf, 8, Some(&mut dst), 13, [6, 6], gains, &[1.; 4]);
    assert_eq!(dst[0], 0.5);
    assert_eq!(dst[1..], [0.; 12]);
    assert_eq!(buf[8..], [0.; 13]);
    comb(&mut buf, 8, None, 13, [6, 6], gains, &[1.; 4]);
    assert_eq!(
        buf[8..],
        [0.5, 0., 0., 0., 0., 0., 0.25, 0., 0., 0., 0., 0., 0.125]
    );
}

#[test]
fn haar_pairs_use_a_bin_stride_and_leave_odd_bins_alone() {
    use super::haar;
    let norm = std::f32::consts::FRAC_1_SQRT_2;
    for stride in [1, 2, 4, 8] {
        let mut impulse = vec![0.; 9 * stride];
        impulse[stride] = 1.;
        impulse[8 * stride] = 3.;
        haar(&mut impulse, 9, stride);
        assert_eq!(
            (impulse[0], impulse[stride], impulse[8 * stride]),
            (norm, -norm, 3.)
        );
        assert_eq!(impulse.iter().filter(|&&x| x != 0.).count(), 3);
    }
}

#[test]
fn fixed_point_prediction_wraps_before_rounding_and_clipping() {
    use super::{analysis_filter, gain_from_short, rescale};
    let mut v = [i32::MAX, i32::MIN, 1, -1, i32::MAX, -3];
    rescale(&mut v, 131072);
    assert_eq!(v, [-2, 0, 2, -2, -2, -6]);
    let mut out = [91; 10];
    gain_from_short(&mut out, &[-3, 3, -1, 0, 1, -32768, 32767, -2, -5], 32768);
    assert_eq!(out, [-2, 1, -1, 0, 0, -16384, 16383, -1, -3, 91]);

    let mut residual = [9; 17];
    // Eight products of 2^30 sum to zero in the wrapping accumulator.
    analysis_filter(&mut residual, &[i16::MIN; 17], &[i16::MIN; 8]);
    assert_eq!(residual[..8], [0; 8]);
    assert_eq!(residual[8..], [i16::MIN; 9]);
    // Predictor is half the preceding sample. Half ties round upwards.
    let input = [
        0, 0, 0, 0, 0, 1, 1, -1, -1, 32767, -32768, 0, 7, -7, -1, 2, 9,
    ];
    analysis_filter(&mut residual, &input, &[2048, 0, 0, 0, 0, 0]);
    assert_eq!(
        residual,
        [
            0, 0, 0, 0, 0, 0, 1, -1, 0, 32767, -32768, 16384, 7, -10, 3, 3, 8
        ]
    );
}

#[test]
fn preemphasis_handles_rate_changes_and_carries_the_last_prediction() {
    use super::{Preemphasis, max_abs};
    let filter = Preemphasis {
        scale: 2.,
        coefficient: 0.5,
        clip: true,
    };
    let mut out = [0.; 6];
    let mut memory = 3.;
    filter.apply(
        &[1., 0., 2., 0., 3., 0., 4., 0., 5., 0., 6.],
        &mut out,
        2,
        1,
        &mut memory,
    );
    assert_eq!(out, [-1., 3., 4., 5., 6., 7.]);
    assert_eq!(memory, 6.);
    filter.apply(&[1e6, -2., 4.], &mut out, 1, 2, &mut memory);
    assert_eq!(out, [65530., -32768., -4., 2., 8., -4.]);
    assert_eq!(memory, 0.);
    assert_eq!(max_abs(&out), 65530.);
    assert_eq!(max_abs(&[9., -10., 0., f32::NAN, 5., -1., 3., 4., -2.]), 5.);
    assert_eq!(max_abs(&[0.; 4]).to_bits(), (-0f32).to_bits());
}

#[test]
fn transitions_keep_channels_together_at_a_partial_window_boundary() {
    use super::Fade;
    let window = [0.5; 120];
    let fade = Fade::new(&window, 8);
    let mut input = [4.; 32];
    fade.gain(&mut input, 2, 0., 1.);
    assert_eq!(input[..30], [1.; 30]);
    assert_eq!(input[30..], [4.; 2]);
    fade.blend(&mut input, &[5.; 30], 2, true);
    assert_eq!(input[..30], [2.; 30]);
    fade.blend(&mut input, &[6.; 30], 2, false);
    assert_eq!(input[..30], [5.; 30]);

    let mut stereo = [4., -4.].repeat(17);
    fade.stereo(&mut stereo, 1., 0.);
    assert_eq!(stereo[..30], [3., -3.].repeat(15));
    assert_eq!(stereo[30..], [0.; 4]);
}

#[test]
fn stereo_width_products_preserve_grouping_and_discard_partial_frames() {
    use super::stereo_moments;
    let samples = [1., -3., -2., 2., 3., -1., 4., 4.].repeat(3);
    for n in 0..=12 {
        let groups = (n / 4) as f32;
        assert_eq!(
            stereo_moments(&samples[..n * 2]),
            [30. * groups, 6. * groups, 30. * groups]
        );
    }
    let distinct = [1., -2., 0., 0., 0., 0., 0., 0.];
    assert_eq!(stereo_moments(&distinct), [1., -2., 4.]);
    // The first unit rounds away before the large terms cancel.
    let cancel = [4096., 4096., 1., 1., -4096., 4096., 1., 1.];
    assert_eq!(stereo_moments(&cancel)[1], 1.);
}

#[test]
fn analysis_mix_clips_before_halving_and_selects_channels() {
    use super::analysis_mix;
    let mono = [
        1.,
        -3.,
        f32::NAN,
        -0.,
        f32::INFINITY,
        0.5,
        -1.,
        f32::NEG_INFINITY,
        f32::NAN,
    ];
    let expected: [f32; 9] = [
        32768., -65536., 0., -0., 65536., 16384., -32768., -65536., 0.,
    ];
    let stereo = [
        2.,
        1.,
        1.,
        -1.,
        -1.,
        0.,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.25,
        -0.75,
    ];
    for len in 0..=mono.len() {
        let mut y = [12.; 10];
        analysis_mix(&mut y[..len], &mono[..len], 1, 0, 1..1, 32768.);
        assert_eq!(
            y[..len].iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            expected.map(f32::to_bits)[..len]
        );
        assert_eq!(y[len], 12.);
    }
    for len in 0..=5 {
        let mut y = [11.; 6];
        analysis_mix(&mut y[..len], &stereo[..2 * len], 2, 0, 1..2, 32768.);
        assert_eq!(y[..len], [32768., 0., -16384., 0., -8192.][..len]);
        assert_eq!(y[len], 11.);
    }
    let mut y = [0.; 5];
    let data = std::array::from_fn::<_, 15, _>(|i| i as f32);
    analysis_mix(&mut y, &data, 3, 2, 0..0, 1.);
    assert_eq!(y, [2., 5., 8., 11., 14.]);
    analysis_mix(&mut y, &data, 3, 0, 1..3, 1.);
    assert_eq!(y, [3., 12., 21., 30., 39.]);
    analysis_mix(&mut y, &data, 3, 0, 2..3, 1.);
    assert_eq!(y, [1., 4., 7., 10., 13.]);
}

#[test]
fn tonality_windows_reverse_the_slope_at_the_midpoint() {
    use super::{Complex, analysis_window};
    let pcm: [f32; 720] = std::array::from_fn(|i| i as f32 + 1.);
    let slope = std::array::from_fn(|i| i as f32 + 1.);
    let mut out = [Complex::default(); 480];
    analysis_window(&mut out, &pcm, &slope);
    assert_eq!(out[0], Complex { r: 1., i: 241. });
    assert_eq!(
        out[239],
        Complex {
            r: 240. * 240.,
            i: 480. * 240.
        }
    );
    assert_eq!(
        out[240],
        Complex {
            r: 241. * 240.,
            i: 481. * 240.
        }
    );
    assert_eq!(out[479], Complex { r: 480., i: 720. });
    for (j, p) in out.iter().enumerate() {
        assert_eq!(p.i - p.r, 240. * (j + 1).min(480 - j) as f32);
    }
}

#[test]
fn analysis_basis_and_accumulation_order() {
    use super::{AnalysisDct, gemm_accum};
    let basis = std::array::from_fn(|i| if i % 16 == i / 16 + 8 { 1. } else { 0. });
    let x = std::array::from_fn::<_, 16, _>(|i| i as f32);
    let (y, z) = AnalysisDct::new(&basis).project(&x, &x, &[2.; 16]);
    assert_eq!(y, [8., 9., 10., 11., 12., 13., 14., 15.]);
    assert_eq!(z, [5., 5.5, 6., 6.5, 7., 7.5, 8., 8.5]);
    let mut x = [0.; 16];
    x[..4].copy_from_slice(&[1e12, 1., -1e12, 1.]);
    assert_eq!(
        AnalysisDct::new(&[1.; 128]).project(&x, &x, &x),
        ([1.; 8], [1.; 8])
    );
    for n in 0..=32 {
        let mut y = [0.; 33];
        y[n] = 17.;
        let stride = n + 5;
        let mut weights = vec![1i8; stride * 3 + n];
        weights[..n].fill(-128);
        weights[2 * stride..2 * stride + n].fill(-128);
        gemm_accum(&mut y[..n], &weights, stride, &x[..4]);
        assert!(y[..n].iter().all(|&v| v == 1.));
        assert_eq!(y[n], 17.);
    }
}

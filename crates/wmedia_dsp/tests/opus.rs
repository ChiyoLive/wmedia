//! Check Opus lag ordering, sample rounding and the exact buffer footprint.
#![cfg(all(feature = "opus", not(target_arch = "wasm32")))]
use proptest::prelude::*;
use wmedia_dsp::opus::{pitch_xcorr, pitch_xcorr_scalar};

fn check(x: &[f32], y: &[f32], lags: usize) {
    let mut reference = vec![0.0f32; lags];
    for (k, sum) in reference.iter_mut().enumerate() {
        for (i, &a) in x.iter().enumerate() {
            *sum += a * y[i + k];
        }
    }
    for kernel in [pitch_xcorr_scalar, pitch_xcorr] {
        let mut actual = vec![f32::NAN; lags + 2];
        kernel(x, y, &mut actual[1..1 + lags]);
        assert!(actual[0].is_nan() && actual[lags + 1].is_nan());
        for (k, (a, b)) in actual[1..].iter().zip(&reference).enumerate() {
            assert_eq!(a.to_bits(), b.to_bits(), "lag {k} of {lags}, n={}", x.len());
        }
    }
}

proptest! {
    #[test]
    fn unaligned_correlations_match_in_sample_order(
        seed in any::<u32>(), n in 1usize..=1024, lags in 1usize..=256,
        left in 0usize..16, right in 0usize..16,
    ) {
        let mut state = seed;
        let mut sample = |_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            state as i32 as f32 / 65536.
        };
        let x: Vec<_> = (0..n + left).map(&mut sample).collect();
        let y: Vec<_> = (0..n + lags - 1 + right).map(sample).collect();
        check(&x[left..], &y[right..], lags);
    }
}

#[test]
fn short_inputs_and_all_tails() {
    let x = [1.0000001, -1., -0., 0., 1e-20, -1e-20, 0.375];
    let y: Vec<_> = x.into_iter().rev().cycle().take(x.len() + 64).collect();
    for lags in 0..=65 {
        check(&x, &y[..x.len() + lags - 1], lags);
        check(&[], &[], lags);
    }
    check(&x, &[], 0);
}

#[test]
fn pitch_search_and_linear_prediction() {
    for (n, lags) in [(40, 65), (240, 244), (988, 5), (332, 155), (1000, 25)] {
        let y: Vec<_> = [1., -0., 1.0000001, -1., 1e-19, -2.5, f32::MIN_POSITIVE]
            .into_iter()
            .cycle()
            .take(n + lags - 1)
            .collect();
        // Linear prediction reads both inputs from the same buffer.
        check(&y[..n], &y, lags);
    }
}

#[test]
#[should_panic]
fn one_sample_short() {
    pitch_xcorr(&[1.; 40], &[1.; 103], &mut [0.; 65]);
}

#[test]
#[should_panic]
fn scalar_one_sample_short() {
    pitch_xcorr_scalar(&[1.; 40], &[1.; 103], &mut [0.; 65]);
}

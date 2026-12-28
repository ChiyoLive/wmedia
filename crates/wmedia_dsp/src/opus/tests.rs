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

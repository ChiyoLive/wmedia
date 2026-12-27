// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
use super::*;
use crate::codec::math::noise;

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|v| v.to_bits()).collect()
}

/// Batched lags correlate bit for bit as one inner product each does, at lag counts that leave
/// each block size a remainder.
#[test]
fn pitch_xcorr_matches_inner_prod() {
    for (len, lags) in [
        (1, 1),
        (7, 3),
        (24, 13),
        (11, 16),
        (29, 31),
        (240, 244),
        (240, 97),
        (480, 256),
    ] {
        let x = noise(len, len as u32);
        let y = noise(len + lags, lags as u32);
        let expected: Vec<f32> = (0..lags).map(|lag| inner_prod(&x, &y[lag..])).collect();
        let mut got = vec![0.0f32; lags];
        pitch_xcorr(&x, &y, &mut got);
        assert_eq!(bits(&got), bits(&expected), "len {len} lags {lags}");
    }
}

/// The FIR filters as libopus's loop does, carrying the last inputs forward, bit for bit,
/// zeros' signs included.
#[test]
fn fir5_matches_reference() {
    let num = [0.7, -0.3, 0.2, -0.1, 0.05];
    for len in [0, 1, 4, 5, 6, 13, 992] {
        let mut x = noise(len, len as u32 + 1);
        // Negative zeros, which a skipped zero term would turn positive.
        for v in x.iter_mut().step_by(7) {
            *v = -0.0;
        }
        let mut expected = x.clone();
        let mut mem = [0.0f32; 5];
        for v in &mut expected {
            let mut sum = *v;
            for (&n, &m) in num.iter().zip(&mem) {
                sum += n * m;
            }
            mem.copy_within(..4, 1);
            mem[0] = *v;
            *v = sum;
        }
        fir5(&mut x, &num);
        assert_eq!(bits(&x), bits(&expected), "len {len}");
    }
}

/// Batched delays correlate bit for bit as one inner product each does, at counts that leave
/// spare lanes.
#[test]
fn correlate_delays_matches_inner_prod() {
    let (base, n) = (512, 480);
    let x = noise(base + n, 3);
    for count in [1, 3, 6, 7, 30] {
        let delays: Vec<usize> = (0..count).map(|i| (i * 37 + 5) % base).collect();
        let expected: Vec<f32> = delays
            .iter()
            .map(|&d| inner_prod(&x[base..base + n], &x[base - d..]))
            .collect();
        let mut got = vec![0.0f32; count];
        correlate_delays(&x, base, n, &delays, &mut got);
        assert_eq!(bits(&got), bits(&expected), "count {count}");
    }
}

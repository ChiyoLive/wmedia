// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
use super::*;
use crate::codec::math::noise;

/// The loop over inputs sums each output as libopus's loop over outputs does, bit for bit.
#[test]
fn gemm_accum_matches_reference() {
    let (rows, stride, cols) = (24, 72, 25);
    let weights: Vec<i8> = noise(stride * cols, 5)
        .iter()
        .map(|v| (v * 127.0) as i8)
        .collect();
    let x = noise(cols, 6);
    let mut expected = noise(rows, 7);
    let mut got = expected.clone();
    for (i, out) in expected.iter_mut().enumerate() {
        for (j, &x) in x.iter().enumerate() {
            *out += f32::from(weights[j * stride + i]) * x;
        }
    }
    gemm_accum(&mut got, &weights, rows, stride, &x);
    let bits = |v: &[f32]| v.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&got), bits(&expected));
}

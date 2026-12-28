// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
use super::*;
use crate::codec::math::noise;

/// An input impulse selects only one row of a strided gate matrix.
#[test]
fn recurrent_gates_have_disjoint_weights() {
    let (rows, stride) = (24, 72);
    let weights: Vec<i8> = noise(stride * rows, 5)
        .iter()
        .map(|v| (v * 127.) as i8)
        .collect();
    for offset in [0, rows, 2 * rows] {
        for i in [0, 1, rows - 1] {
            let mut x = [0.; 24];
            x[i] = -1.;
            let mut out = [2.; 24];
            gemm_accum(&mut out, &weights[offset..], stride, &x);
            let start = i * stride + offset;
            for (&got, &w) in out.iter().zip(&weights[start..]) {
                assert_eq!(got, 2. - f32::from(w));
            }
        }
    }
}

// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
use super::*;
use crate::codec::math::noise;

/// The unrolled filter subtracts each sample's prediction, summed from the latest sample back
/// as libopus does, bit for bit at every order.
#[test]
fn lpc_analysis_filter_matches_reference() {
    let s: Vec<f32> = noise(333, 3).iter().map(|x| x * 30000.0).collect();
    let coef = noise(16, 4);
    for order in [6, 8, 10, 12, 16] {
        let coef = &coef[..order];
        let expected: Vec<u32> = (0..s.len())
            .map(|ix| {
                if ix < order {
                    return 0;
                }
                let pred = coef.iter().enumerate().map(|(j, c)| s[ix - 1 - j] * c);
                (s[ix] - pred.reduce(|sum, term| sum + term).unwrap()).to_bits()
            })
            .collect();
        let mut r = vec![1.0f32; s.len()];
        lpc_analysis_filter(&mut r, coef, &s);
        let got: Vec<u32> = r.iter().map(|r| r.to_bits()).collect();
        assert_eq!(got, expected, "order {order}");
    }
}

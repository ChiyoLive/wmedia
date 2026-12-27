// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
use super::*;
use crate::codec::math::noise;

/// Testing positions in blocks places pulses bit for bit as libopus's scan in order does, ties
/// included.
#[test]
fn place_pulses_matches_scan_in_order() {
    for (n, k, seed) in [
        (2, 1, 1),
        (5, 4, 2),
        (8, 8, 3),
        (9, 20, 4),
        (16, 3, 5),
        (64, 5, 6),
        (176, 40, 7),
    ] {
        let noisy: Vec<f32> = noise(n, seed).iter().map(|x| x.abs()).collect();
        for x in [noisy, vec![0.25; n]] {
            let bits = |yy: f32, y: &[f32]| {
                (
                    yy.to_bits(),
                    y.iter().map(|y| y.to_bits()).collect::<Vec<_>>(),
                )
            };
            let (mut y, mut iy) = (vec![0.0f32; n], vec![0i32; n]);
            let (mut xy, mut yy) = (0.0f32, 0.0f32);
            for _ in 0..k {
                yy += 1.0;
                let score = |j: usize| {
                    let rxy = xy + x[j];
                    (rxy * rxy, yy + y[j])
                };
                let best = (1..n).fold(0, |best, j| {
                    let ((num, den), (best_num, best_den)) = (score(j), score(best));
                    if best_den * num > den * best_num {
                        j
                    } else {
                        best
                    }
                });
                xy += x[best];
                yy += y[best];
                y[best] += 2.0;
                iy[best] += 1;
            }

            let (mut got_y, mut got_iy) = (vec![0.0f32; n], vec![0i32; n]);
            let got_yy = place_pulses(&x, &mut got_y, &mut got_iy, 0.0, 0.0, k);
            assert_eq!(bits(got_yy, &got_y), bits(yy, &y), "n {n} k {k}");
            assert_eq!(got_iy, iy, "n {n} k {k}");
        }
    }
}

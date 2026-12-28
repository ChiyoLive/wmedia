use super::{Dct4, Rotations};
use fearless_simd::Level;

fn fallback(mut plan: Dct4) -> Dct4 {
    plan.rotations = Rotations::portable();
    plan.rotations.level = Level::fallback();
    plan
}

#[test]
fn full_plan_matches_forced_fallback_including_reuse() {
    for n in (5..=12).map(|k| 1 << k) {
        let mut detected = Dct4::new(n, -0.125);
        let mut base = detected.clone();
        base.rotations = Rotations::portable();
        let mut fallback = fallback(detected.clone());
        for pass in 0..3 {
            let mut a: Vec<_> = (0..n).map(|i| ((i + pass) as f32 * 0.59).sin()).collect();
            let mut b = a.clone();
            let mut c = a.clone();
            detected.run(&mut a);
            base.run(&mut b);
            fallback.run(&mut c);
            for i in 0..n {
                assert_eq!(a[i].to_bits(), b[i].to_bits());
                assert_eq!(b[i].to_bits(), c[i].to_bits());
            }
        }
    }
}

#[test]
fn eight_parallel_transforms_preserve_lane_order() {
    for n in [32, 64] {
        let mut plan = Dct4::side_by_side(n, 0.5, 8);
        let mut fallback = fallback(plan.clone());
        let mut a = vec![[0.0; 8]; n];
        for i in 0..8 {
            a[i * 3][i] = 1.;
        }
        let mut b = a.clone();
        plan.run_lanes(&mut a);
        fallback.run_lanes(&mut b);
        for (k, (a, b)) in a.into_iter().zip(b).enumerate() {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
            for (lane, value) in a.into_iter().enumerate() {
                let angle =
                    std::f64::consts::PI * (3. * lane as f64 + 0.5) * (k as f64 + 0.5) / n as f64;
                assert!((value - 0.5 * angle.cos() as f32).abs() < 1e-6);
            }
        }
    }
}

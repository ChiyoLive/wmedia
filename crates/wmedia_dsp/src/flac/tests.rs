use super::*;

#[test]
fn reverse_channel_assignments_include_the_extra_bit() {
    let hi = i64::from(i32::MAX);
    let lo = i64::from(i32::MIN);
    for (mode, mut x, mut y) in [
        (
            Stereo::LeftSide,
            [hi, lo, 5, -3, 6],
            [hi - lo, lo - hi, 12, -11, 3],
        ),
        (
            Stereo::SideRight,
            [hi - lo, lo - hi, 12, -11, 3],
            [lo, hi, -7, 8, 3],
        ),
        (
            Stereo::MidSide,
            [-1, -1, -1, 2, 4],
            [hi - lo, lo - hi, 12, -11, 3],
        ),
    ] {
        decode_stereo(&mut x, &mut y, mode);
        assert_eq!(x, [hi, lo, 5, -3, 6]);
        assert_eq!(y, [lo, hi, -7, 8, 3]);
    }
}

#[test]
fn bounds_precede_conversion() {
    let mut samples = [-16, -8, 0, 8, 15];
    restore_bits(&mut samples, 3);
    assert_eq!(
        normalize(&samples, 8).unwrap(),
        [-1., -0.5, 0., 0.5, 0.9375]
    );
    for i in 0..samples.len() {
        for bad in [i32::MIN as i64 - 1, i32::MAX as i64 + 1, 1 << 32] {
            let mut input = samples;
            input[i] = bad;
            assert!(normalize(&input, 32).is_none());
        }
    }
    assert!(normalize(&samples, 3).is_none());
    assert!(normalize(&samples, 33).is_none());
}

#[test]
fn predictions_preserve_order_and_precision() {
    let mut ramp = [2, 5, 10, 0, 0, 0];
    assert!(reconstruct(&mut ramp, &[3, -3, 1], 8, 0));
    assert_eq!(ramp, [2, 5, 10, 17, 26, 37]);
    // For each order, predict the oldest sample, then repeat twice.
    for n in 1..=32 {
        let mut samples = vec![0i64; 3 * n];
        for (i, v) in samples[..n].iter_mut().enumerate() {
            *v = i as i64 - 16;
        }
        let mut c = vec![0; n];
        c[n - 1] = 2;
        assert!(reconstruct(&mut samples, &c, 6, 1));
        assert_eq!(samples[n..], samples[..n].repeat(2));
    }
    let mut side = [0xffff_ffff, 0, 0, 0, 0, 0, 0, 0];
    assert!(reconstruct(&mut side, &[0, 0, 0, 1], 33, 0));
    assert_eq!(side[4], 0xffff_ffff);
    assert!(!reconstruct(&mut side, &[0, 0, 0, 1], 32, 0));
    assert!(!reconstruct(&mut [7; 5], &[1; 4], 4, 0));
}

#[test]
fn prediction_of_a_ramp_includes_every_tap_and_rounds_down() {
    // The weights sum to 32. Put one unit on every lag and the rest
    // on the newest sample. On a ramp of slope 5, the prediction falls
    // short by ceil(5 * weighted_lag / 32), independent of the offset.
    for order in 1..=32 {
        let mut taps = vec![1; order];
        taps[0] += 32 - order as i64;
        let lag = 32 + (order - 1) * order / 2;
        let residual = (5 * lag).div_ceil(32) as i64;
        for (depth, origin) in [(16, -200), (32, -1_500_000_000), (33, 3_000_000_000i64)] {
            let ramp: [i64; 97] = std::array::from_fn(|i| origin + 5 * i as i64);
            let mut samples = ramp;
            samples[order..].fill(residual);
            assert!(reconstruct(&mut samples, &taps, depth, 5));
            assert_eq!(samples, ramp, "depth {depth}, order {order}");
        }
    }
}

#[test]
fn narrow_accumulator_is_selected_from_the_worst_case_sum() {
    // The residual cancels the shifted prediction. At a coefficient
    // sum of 65536 the other taps can reach +2^31 on a 16-bit input.
    for c in [16383, 16384] {
        let mut samples = [-32768, -32768, -32768, -32768, -32768, -32768, 0];
        let coeff = [0, 0, -c, -c, -c, -c];
        samples[6] = -(c * 4);
        assert!(reconstruct(&mut samples, &coeff, 16, 15));
        assert_eq!(samples[6], 0);
    }
}

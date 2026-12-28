use super::*;

#[test]
fn analysis_impulse_and_rotation_leave_guards() {
    let mut x = [0.; 320];
    x[0] = 1.;
    x[63] = 3.;
    let mut re = [[0.; 8]; 32];
    let mut im = re;
    analysis_lane(&x, &[[1.; 64]; 5], 3, &mut re, &mut im);
    assert_eq!(re[0], [0., 0., 0., 2., 0., 0., 0., 0.]);
    assert_eq!(im[31][3], 4.);
    let mut out = [Slot::ZERO; 5];
    out[3].im[32] = 19.;
    analysis_rotate(&mut out, &re, &im, &[(0., 1.); 32]);
    assert_eq!((out[3].im[0], out[3].re[31], out[3].im[32]), (2., 4., 19.));
}

#[test]
fn synthesis_has_nine_history_slots_and_paired_taps() {
    let mut early = [0.; 41];
    let mut late = early;
    early[9] = 2.;
    late[8] = 3.;
    late[31] = 4.;
    let mut window = [[0.; 2]; 5];
    window[0] = [1., 2.];
    window[4] = [3., 4.];
    let out = synthesis_window(&early, &late, &window, 0.5);
    assert_eq!(out[0], 4.);
    assert_eq!(out[8], 9.);
    assert_eq!(out[23], 4.);
    assert_eq!(out[31], 8.);
}

#[test]
fn predictors_reject_silence_and_apply_complex_products() {
    let mut x = Slot::ZERO;
    for predictor in prediction(&[x; 40], 27) {
        assert_eq!(predictor.re, [0.; 64]);
        assert_eq!(predictor.im, [0.; 64]);
    }
    x.re.fill(3.);
    x.im.fill(4.);
    let slot = predict_slot(&Slot::ZERO, &x, &x, &x, &x);
    assert_eq!(slot.re, [-14.; 64]);
    assert_eq!(slot.im, [48.; 64]);
    let p = present(&[x, Slot::ZERO], 1..63);
    assert_eq!(p[0], 0.);
    assert_eq!(p[1..63], [12.5; 62]);
    assert_eq!(p[63], 0.);
}

#[test]
fn lowest_band_uses_the_matching_complex_tap_for_each_part() {
    let mut slots = [[(0., 0.); 3]; 13];
    let mut filters = [Bands::<8>::ZERO; 13];
    for (i, tap) in filters.iter_mut().enumerate() {
        tap.re = std::array::from_fn(|q| (i * 8 + q) as f32);
        tap.im = std::array::from_fn(|q| (i + 3 * q) as f32);
    }
    for i in 0..13 {
        slots[i] = [(2., -1.), (12., 23.), (45., 67.)];
        let parts = split_lowest(&slots, &filters);
        for (q, (re, im)) in parts.into_iter().enumerate() {
            assert_eq!(re, (17 * i + 5 * q) as f32);
            assert_eq!(im, (5 * q) as f32 - (6 * i) as f32);
        }
        slots[i] = [(0., 0.); 3];
    }
}

#[test]
fn stereo_delay_updates_only_filtered_bands() {
    let mut slot = Bands::<71>::ZERO;
    slot.re.fill(2.);
    slot.im.fill(3.);
    let (mut re, im) = turn(&slot, &([0.; 30], [1.; 30]));
    assert_eq!(re, [-3.; 30]);
    assert_eq!(im, [2.; 30]);
    all_pass(&mut slot.re, &mut re, &im, &[0.5; 30]);
    assert_eq!(re, [-4.; 30]);
    assert_eq!(slot.re[..30], [0.; 30]);
    assert_eq!(slot.re[30..], [2.; 41]);
    let result = mix_bands(&[2.; 71], &[-1.; 71], &slot, &slot);
    assert_eq!(result.im, slot.im);
    assert_eq!(result.re, slot.re);
}

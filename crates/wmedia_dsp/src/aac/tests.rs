use super::*;

#[test]
fn fold_and_synthesis_preserve_the_mirror_and_sign() {
    let input: [f32; 16] = std::array::from_fn(|i| i as f32);
    let mut folded = [0.; 8];
    fold(&input, &mut folded);
    assert_eq!(folded, [-23., -23., -23., -23., -7., -5., -3., -1.]);
    let x = [1., 2., 3., 4., 5., 6., 7., 8.];
    let mut prev = [1.; 8];
    let mut out = [0.; 8];
    overlap(&x, &[1.; 8], &x, &mut prev, &mut out);
    assert_eq!(out, [6., 7., 8., 9., -7., -6., -5., -4.]);
    assert_eq!(prev, [-32., -21., -12., -5., -4., -6., -6., -4.]);
    let mut short = [1.; 16];
    add_window(&x, &[1.; 8], &x, &mut short);
    assert_eq!(short[..8], out);
    assert_eq!(short[8..], [-31., -20., -11., -4., -3., -5., -5., -3.]);
}

#[test]
fn powers_and_signed_rounding() {
    let spectrum = [-16., 1., 0., 81.];
    let mut root = [0.; 4];
    let mut q = [0; 4];
    assert_eq!(magnitudes(&mut root, &spectrum), 27.);
    assert_eq!(root, [8., 1., 0., 27.]);
    quantize_band(&mut q, &root, &spectrum, 1., 0.38);
    assert_eq!(q, [-8, 1, 0, 27]);
    let mut table = [0.; 8192];
    (table[1], table[8], table[27]) = (1., 16., 81.);
    assert_eq!(
        quantize_noise(&mut q, &root, &spectrum, 1., 0.38, &table, 1.),
        0.
    );
    assert_eq!(q, [8, 1, 0, 27]);
}

#[test]
fn input_clips_nan_and_infinity_in_groups_and_tails() {
    let mut out = vec![1.];
    append_pcm(
        &mut out,
        &[f32::NAN, 1., -9., f32::INFINITY, f32::NAN, -1., 9.],
    );
    assert_eq!(
        out,
        [1., 0., 32768., -262144., 262144., 0., -32768., 262144.]
    );
}

#[test]
fn long_overlap_reads_both_ends_before_updating_the_history() {
    let ramp = std::array::from_fn::<_, 16, _>(|i| (i + 1) as f32);
    let mut prev = ramp;
    let mut out = [0.; 16];
    overlap(&ramp, &[1.; 16], &ramp, &mut prev, &mut out);
    assert_eq!(
        out,
        [
            10., 12., 14., 16., 18., 20., 22., 24., -7., -5., -3., -1., 1., 3., 5., 7.
        ]
    );
    assert_eq!(
        prev,
        [
            -128., -105., -84., -65., -48., -33., -20., -9., -8., -14., -18., -20., -20., -18.,
            -14., -8.
        ]
    );
}

#[test]
fn silence_accepts_both_zero_signs_and_checks_every_group() {
    let mut signal = [-0.; 32];
    assert!(silent(&signal));
    for i in 0..signal.len() {
        for v in [f32::from_bits(1), -1., f32::NAN, f32::INFINITY] {
            signal[i] = v;
            assert!(!silent(&signal));
        }
        signal[i] = 0.;
    }
}

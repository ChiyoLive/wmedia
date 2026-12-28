use super::*;

#[test]
fn windows_stop_at_the_middle_and_keep_unaligned_guards() {
    let mut v = [2.; 13];
    window(&mut v[1..12], &[0., 0.125, 0.25, 0.5, 0.75]);
    assert_eq!(
        v,
        [2., 0., 0.25, 0.5, 1., 1.5, 2., 1.5, 1., 0.5, 0.25, 0., 2.]
    );
}

#[test]
fn gain_and_mixing_at_each_vector_boundary() {
    for n in 0..=13 {
        let mut v = [7.; 15];
        let src = [6.; 13];
        scale_to(&mut v[1..=n], &src[..n], -0.5);
        mix(&mut v[1..=n], &src[..n], 0.25);
        scale(&mut v[1..=n], 2.);
        assert_eq!(v[0], 7.);
        assert!(v[1..=n].iter().all(|&x| x == -3.));
        assert!(v[n + 1..].iter().all(|&x| x == 7.));
    }
}

#[test]
fn dot_retains_the_sum_order_across_vectors() {
    assert_eq!(
        dot(&[1e30, 1., -1e30, 2., 3., 4., 5., 6., 7.], &[1.; 10]),
        27.
    );
    assert_eq!(dot(&[0., 0., 9.], &[1., 1.]), 0.);
}

#[test]
fn mid_side_round_trip_and_energy() {
    let mut left = [1., -1., 2., -2.];
    let mut right = [1., 1., 2., 2.];
    let original = (left, right);
    assert_eq!(stereo_energy(&left, &right, 0.5), (5., 5.));
    mid_side(&mut left, &mut right, 0.5);
    assert_eq!(left, [1., 0., 2., 0.]);
    assert_eq!(right, [0., -1., 0., -2.]);
    mid_side(&mut left, &mut right, 1.);
    assert_eq!((left, right), original);
}

#[test]
fn finite_and_stereo_check_tails() {
    let mut x = [1.; 7];
    let mut y = [-1.; 7];
    assert_eq!(stereo_energy(&x, &y, 1.), (0., 28.));
    mid_side(&mut x, &mut y, 1.);
    assert_eq!((x, y), ([0.; 7], [2.; 7]));
    assert!(finite(&[f32::MAX, 0., -0., -f32::MAX, f32::from_bits(1)]));
    for i in 0..7 {
        for n in [f32::INFINITY, f32::NAN, f32::NEG_INFINITY] {
            x[i] = n;
            assert!(!finite(&x));
        }
        x[i] = 0.;
    }
}

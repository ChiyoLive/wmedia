use super::*;

#[test]
fn inverse_coupling_quadrants_and_zero_sign() {
    let mut mag = [3., -3., 3., -3., 0., -0., 7., -7.];
    let mut angle = [2., 2., -2., -2., 2., -2., 0., -0.];
    decouple(&mut mag, &mut angle);
    assert_eq!(mag, [3., -3., 1., -1., 0., 2., 7., -7.]);
    assert_eq!(angle, [1., -1., 3., -3., 2., -0., 7., -7.]);
    assert_eq!(angle[5].to_bits(), (-0f32).to_bits());
}

#[test]
fn inverse_symmetry_and_unequal_windows() {
    let block = unfold(&[1., 2., 3., 4., 5., 6., 7., 8.]);
    assert_eq!(
        block,
        [
            5., 6., 7., 8., -8., -7., -6., -5., -4., -3., -2., -1., -1., -2., -3., -4.
        ]
    );
    let slope = [0., 0.25, 0.75, 1.];
    assert_eq!(lap(&[4.; 16], &[8.; 8], &slope), [4., 4., 4., 5., 7., 8.]);
    assert_eq!(lap(&[4.; 8], &[8.; 16], &slope), [4., 5., 7., 8., 8., 8.]);
}

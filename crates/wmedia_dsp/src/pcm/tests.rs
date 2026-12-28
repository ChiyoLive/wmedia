use super::Format::*;

#[test]
fn little_endian_full_scale_and_short_packets() {
    let expected = [-1., -0.5, 0., 0.5, 0.5, 0., -0.5];
    for (format, bytes) in [
        (Unsigned8, vec![0, 64, 128, 192, 192, 128, 64]),
        (
            Signed16,
            vec![0, 128, 0, 192, 0, 0, 0, 64, 0, 64, 0, 0, 0, 192],
        ),
        (
            Signed24,
            vec![
                0, 0, 128, 0, 0, 192, 0, 0, 0, 0, 0, 64, 0, 0, 64, 0, 0, 0, 0, 0, 192,
            ],
        ),
        (
            Signed32,
            vec![
                0, 0, 0, 128, 0, 0, 0, 192, 0, 0, 0, 0, 0, 0, 0, 64, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0,
                0, 192,
            ],
        ),
    ] {
        for i in 0..=bytes.len() {
            let mut unaligned = vec![19];
            unaligned.extend_from_slice(&bytes[..i]);
            let converted = format.decode(&unaligned[1..]);
            let want = i
                .is_multiple_of(format.bytes())
                .then_some(&expected[..i / format.bytes()]);
            assert_eq!(converted.as_deref(), want);
        }
    }
    assert_eq!(
        Signed24
            .decode(&[255, 255, 255, 1, 0, 0, 255, 255, 127, 0, 0, 128])
            .unwrap(),
        [-1. / 8388608., 1. / 8388608., 1. - 1. / 8388608., -1.]
    );
}

#[test]
fn float_preserves_sign_and_checks_every_sample() {
    let mut samples = [-0., f32::MAX, 1., -2., 0.25, 1.5, f32::from_bits(1)];
    let bytes = samples.map(f32::to_le_bytes).concat();
    let got = Float32.decode(&bytes).unwrap();
    assert_eq!(
        got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
        samples.map(f32::to_bits)
    );
    for i in 0..samples.len() {
        for v in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
            samples[i] = v;
            assert!(
                Float32
                    .decode(&samples.map(f32::to_le_bytes).concat())
                    .is_none()
            );
        }
        samples[i] = 1.;
    }
}

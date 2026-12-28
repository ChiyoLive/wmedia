//! Check the split and interleaved rotations against their definitions.
#![cfg(not(target_arch = "wasm32"))]
use proptest::prelude::*;
use wmedia_dsp::dct4::Rotations;

fn check(x: &[f32], w: &[[f32; 2]]) {
    let n = w.len();
    for backend in [Rotations::portable(), Rotations::detect()] {
        // Leave one guard sample on each side and vary the input alignment.
        let mut re = vec![123.; n + 2];
        let mut im = re.clone();
        let mut out = vec![123.; 2 * n + 2];
        backend.pre(x, w, &mut re[1..=n], &mut im[1..=n]);
        backend.post(&re[1..=n], &im[1..=n], w, &mut out[1..=2 * n]);
        for (i, &[c, s]) in w.iter().enumerate() {
            let (a, b) = (x[2 * i], x[2 * n - 1 - 2 * i]);
            let (r, j) = (a * c - b * s, a * s + b * c);
            assert_eq!(re[i + 1].to_bits(), r.to_bits());
            assert_eq!(im[i + 1].to_bits(), j.to_bits());
            assert_eq!(out[1 + 2 * i].to_bits(), (r * c - j * s).to_bits());
            assert_eq!(out[2 * n - 2 * i].to_bits(), (-(r * s + j * c)).to_bits());
        }
        for buf in [re, im, out] {
            assert_eq!((buf[0], buf[buf.len() - 1]), (123., 123.));
        }
    }
}

proptest! {
    #[test]
    fn both_rotations_match_the_scalar_formula(
        seed in any::<u32>(), offset in 0usize..8, groups in 1usize..66,
    ) {
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            state as i32 as f32 / 2147483648.
        };
        let x: Vec<_> = (0..16*groups+offset).map(|_| next()*65536.).collect();
        let w: Vec<_> = (0..8*groups).map(|_| [next(),next()]).collect();
        check(&x[offset..], &w);
    }
}

#[test]
fn signed_zero_and_extreme_samples() {
    for n in [0, 8, 64, 512] {
        let x: Vec<_> = [
            0.,
            -0.,
            f32::MIN_POSITIVE,
            f32::from_bits(1),
            1e20,
            -1e20,
            1.,
            -1.,
        ]
        .into_iter()
        .cycle()
        .take(2 * n)
        .collect();
        check(&x, &vec![[0.5, -0.5]; n]);
    }
}

#[test]
#[should_panic]
fn incomplete_vector_is_rejected() {
    Rotations::detect().pre(&[0.; 14], &[[0.; 2]; 7], &mut [0.; 7], &mut [0.; 7]);
}

#[test]
#[should_panic]
fn short_output_is_rejected() {
    Rotations::detect().post(&[0.; 8], &[0.; 8], &[[0.; 2]; 8], &mut [0.; 15]);
}

#[test]
fn planned_cosine_sum_at_every_supported_length() {
    use wmedia_dsp::dct4::Dct4;
    for n in (5..=12).map(|i| 1usize << i) {
        let mut dct = Dct4::new(n, 0.5);
        for impulse in [0, n / 2, n - 1] {
            let mut x = vec![0.; n];
            x[impulse] = 1.;
            dct.run(&mut x);
            for (k, &value) in x.iter().enumerate() {
                let angle =
                    std::f64::consts::PI * (impulse as f64 + 0.5) * (k as f64 + 0.5) / n as f64;
                assert!((value - 0.5 * angle.cos() as f32).abs() < 1e-6);
            }
        }
    }
}

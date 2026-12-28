use super::Layout;

#[cfg(target_arch = "x86_64")]
#[test]
fn explicit_library_levels_bypass_native_packing() {
    use fearless_simd::Level;

    assert!(Layout::portable().native_pack.is_none());
    assert!(Layout::new(Level::new()).native_pack.is_none());
    assert!(Layout::new(Level::fallback()).native_pack.is_none());
    assert_eq!(
        Layout::detect().native_pack.is_some(),
        std::is_x86_feature_detected!("avx2")
    );
}

#[test]
fn unaligned_chroma_and_short_rows() {
    let mut seed = 479u32;
    let mut next = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 20) as u8
    };
    for n in (0..131).chain([319, 959, 960, 1921]) {
        let u: Vec<_> = (0..n + 3).map(|_| next()).collect();
        let v: Vec<_> = (0..n + 1).map(|_| next()).collect();
        let mut reference = vec![201; 2 * n + 2];
        let mut out = reference.clone();
        let fast = Layout::detect();
        assert!(Layout::portable().pack(&u[3..], &v[1..], &mut reference[1..1 + 2 * n]));
        assert!(fast.pack(&u[3..], &v[1..], &mut out[1..1 + 2 * n]));
        assert_eq!(out, reference);
        let (mut a, mut b) = (vec![27; n + 3], vec![131; n + 2]);
        assert!(fast.split(&out[1..1 + 2 * n], &mut a[3..], &mut b[1..1 + n]));
        assert_eq!(a[3..], u[3..]);
        assert_eq!(b[1..1 + n], v[1..]);
        assert_eq!((a[2], b[0], b[n + 1]), (27, 131, 131));
        assert!(!fast.pack(&u, &v, &mut out));
        assert!(!fast.split(&out, &mut a, &mut b));
        assert_eq!(a[3..], u[3..]);
        assert_eq!(b[1..1 + n], v[1..]);
        assert_eq!(out, reference);
    }
}

#[test]
fn half_i420_shares_one_level_across_all_three_planes() {
    use crate::pixel::Conversion;
    use fearless_simd::Level;
    use wmedia_core::{Plane, PlaneMut};

    // A full vector plus a short tail in luma, shorter rows in chroma.
    let width = Layout::portable().width() + 2;
    let bytes: Vec<_> = (0..8 * width).map(|i| (i * 31 + i / 7) as u8).collect();
    let src = [
        Plane {
            data: &bytes,
            stride: 2 * width,
        },
        Plane {
            data: &bytes[..2 * width],
            stride: width,
        },
        Plane {
            data: &bytes[1..=2 * width],
            stride: width,
        },
    ];
    let run = |layout: Layout| {
        let mut planes = [vec![0; 2 * width], vec![0; width / 2], vec![0; width / 2]];
        let [y, u, v] = &mut planes;
        layout.convert(
            Conversion::HalfI420,
            [width, 2],
            &src,
            &mut [
                PlaneMut {
                    data: y,
                    stride: width,
                },
                PlaneMut {
                    data: u,
                    stride: width / 2,
                },
                PlaneMut {
                    data: v,
                    stride: width / 2,
                },
            ],
        );
        planes
    };
    let fallback = run(Layout::new(Level::fallback()));
    assert_eq!(run(Layout::portable()), fallback);
    assert_eq!(run(Layout::detect()), fallback);
}

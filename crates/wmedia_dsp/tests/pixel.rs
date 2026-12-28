//! Test arbitrary chroma rows with independent alignment for all three planes.
#![cfg(all(feature = "pixel", not(target_arch = "wasm32")))]

use proptest::prelude::*;
use wmedia_dsp::pixel::Layout;

proptest! {
    #[test]
    fn interleave_and_split_preserve_every_pair_and_guard(
        pairs in prop::collection::vec(any::<[u8; 2]>(), 0..=2049),
        a in 0usize..64, b in 0usize..64, c in 0usize..64,
    ) {
        let n = pairs.len();
        let mut u = vec![0xa1; a + n + 1];
        let mut v = vec![0xb2; b + n + 1];
        let mut uv = vec![0xc3; c + 2 * n + 1];
        for (i, &[x, y]) in pairs.iter().enumerate() {
            u[a + i] = x;
            v[b + i] = y;
            uv[c + 2 * i] = x;
            uv[c + 2 * i + 1] = y;
        }

        for layout in [Layout::new(fearless_simd::Level::fallback()), Layout::portable(), Layout::detect()] {
            let mut out = vec![0xc3; uv.len()];
            let mut left = vec![0xa1; u.len()];
            let mut right = vec![0xb2; v.len()];
            let cb = &u[a..a+n];
            let cr = &v[b..b+n];
            let both = &uv[c..c+2*n];

            // An extra byte on a single plane must reject the whole row before the first store.
            prop_assert!(!layout.pack(cb, cr, &mut out[c..]));
            prop_assert!(out.iter().all(|&x| x == 0xc3));
            prop_assert!(!layout.split(both, &mut left[a..a+n], &mut right[b..]));
            prop_assert!(left.iter().all(|&x| x == 0xa1));
            prop_assert!(right.iter().all(|&x| x == 0xb2));

            prop_assert!(layout.pack(cb, cr, &mut out[c..c+2*n]));
            prop_assert_eq!(&out, &uv);
            prop_assert!(layout.split(both, &mut left[a..a+n], &mut right[b..b+n]));
            prop_assert_eq!(&left, &u);
            prop_assert_eq!(&right, &v);
        }
    }
}

proptest! {
    #[test]
    fn half_row_is_the_rounded_mean_of_each_cell(
        cells in prop::collection::vec(any::<[u8; 4]>(), 0..=257),
    ) {
        let top: Vec<_> = cells.iter().flat_map(|p| [p[0],p[1]]).collect();
        let bottom: Vec<_> = cells.iter().flat_map(|p| [p[2],p[3]]).collect();
        let expected: Vec<_> = cells.iter().map(|p| {
            (p.iter().map(|&v| f64::from(v)).sum::<f64>() / 4.).round() as u8
        }).collect();
        for level in [fearless_simd::Level::fallback(), fearless_simd::Level::baseline(), fearless_simd::Level::new()] {
            let mut out = vec![0xcc; cells.len()+2];
            fearless_simd::dispatch!(level, s => wmedia_dsp::pixel::half_row(
                s, &top, &bottom, &mut out[1..=cells.len()]
            ));
            prop_assert_eq!(&out[1..=cells.len()], expected.as_slice());
            prop_assert_eq!((out[0],out[cells.len()+1]),(0xcc,0xcc));
        }
    }
}

#[test]
fn red_blue_swap_preserves_hidden_colors_and_partial_rows() {
    for n in 0..=67 {
        let rgba: Vec<u8> = (0..n).flat_map(|i| [i, 255 - i, 77, i % 2]).collect();
        let expected: Vec<u8> = (0..n).flat_map(|i| [77, 255 - i, i, i % 2]).collect();
        for level in [
            fearless_simd::Level::fallback(),
            fearless_simd::Level::new(),
        ] {
            let mut output = vec![0; rgba.len()];
            fearless_simd::dispatch!(level, s => wmedia_dsp::pixel::swap_rb(s,&rgba,&mut output));
            assert_eq!(output, expected);
        }
    }
}

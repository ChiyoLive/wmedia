//! Test arbitrary chroma rows with independent alignment for all three planes.
#![cfg(not(target_arch = "wasm32"))]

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

        for layout in [Layout::scalar(), Layout::detect()] {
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

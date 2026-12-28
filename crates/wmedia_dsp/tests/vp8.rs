//! The vector kernels against the portable ones.
#![cfg(not(target_arch = "wasm32"))]

use proptest::{collection::vec, prelude::*};
use wmedia_dsp::vp8::{AROUND, Edge, Limits, Vp8Fns};

const STRIDE: usize = 24;

fn samples() -> impl Strategy<Value = Vec<u8>> {
    let len = STRIDE * (16 + AROUND);
    prop_oneof![
        vec(any::<u8>(), len),
        // Smooth enough for the loop filter.
        (0..=235u8, vec(0..20u8, len)).prop_map(|(base, v)| v.iter().map(|v| base + v).collect()),
        vec(prop_oneof![Just(0), Just(255u8)], len),
    ]
}

fn limits() -> impl Strategy<Value = Limits> {
    (0..=193u8, 0..=63u8, 0..=40u8).prop_map(|(edge, interior, variance)| Limits {
        edge,
        interior,
        variance,
    })
}

fn same(before: &[u8], run: impl Fn(&Vp8Fns, &mut [u8])) -> Result<(), TestCaseError> {
    let [mut a, mut b] = [before.to_vec(), before.to_vec()];
    run(Vp8Fns::portable(), &mut a);
    run(Vp8Fns::detect(), &mut b);
    prop_assert_eq!(a, b);
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn prediction(src in samples(), size in 0..5usize, phase in any::<[u8; 2]>(), bilinear: bool) {
        let size = [[4, 4], [8, 8], [8, 4], [16, 8], [16, 16]][size];
        same(&[7; 16 * 16], |fns, dst| {
            let phase = phase.map(|p| p & 7);
            if bilinear {
                fns.bilinear(dst, 16, &src, STRIDE, size, phase);
            } else {
                fns.six_tap(dst, 16, &src, STRIDE, size, phase);
            }
        })?;
    }

    #[test]
    fn transform(dst in samples(), blocks: [i16; 32], small: bool) {
        let blocks = blocks.map(|v| if small { v >> 6 } else { v });
        same(&dst, |fns, dst| fns.add_pair(dst, STRIDE, &blocks))?;
        same(&dst, |fns, dst| fns.add(dst, STRIDE, blocks.first_chunk().unwrap()))?;
        let first = blocks.first_chunk().unwrap();
        prop_assert_eq!(Vp8Fns::portable().walsh(first), Vp8Fns::detect().walsh(first));
    }

    #[test]
    fn loop_filter(s in samples(), limits in limits(), wide: bool, vertical: bool) {
        let edge = if vertical { Edge::Vertical } else { Edge::Horizontal };
        same(&s, |fns, s| fns.luma(s, STRIDE, edge, wide, limits))?;
        same(&s, |fns, s| fns.simple(s, STRIDE, edge, limits))?;
        same(&s, |fns, s| {
            let (cb, cr) = s.split_at_mut(9 * STRIDE);
            fns.chroma([cb, cr], STRIDE, edge, wide, limits);
        })?;
    }
}

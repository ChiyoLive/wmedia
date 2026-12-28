//! The vector kernels against the portable ones.
#![cfg(not(target_arch = "wasm32"))]

use proptest::{collection::vec, prelude::*};
use std::fmt::Debug;
use wmedia_dsp::vp9::{AROUND, Coefficient, Edge, FILTERS, Intra, Limits, Sample, Vp9Fns};

const STRIDE: usize = 80;

fn samples<S: Sample + Debug>(rows: usize) -> impl Strategy<Value = Vec<S>> {
    let len = STRIDE * rows;
    let most = S::MOST;
    // One seed is much faster than a number for each sample.
    (any::<u64>(), 0..5usize).prop_map(move |(seed, kind)| {
        let mut state = seed | 1;
        let base = (seed >> 32) as i32 & most;
        let mut next = || {
            state = state
                .wrapping_mul(0x5851_f42d_4c95_7f2d)
                .wrapping_add(0x1405_7b7e_f767_814f);
            (state >> 40) as i32
        };
        let sample = |_| {
            let v = next();
            let v = match kind {
                0 => v & most,
                1 => (v & 1) * most,
                // Smooth enough for the filters of the loop.
                2 => (base + v % 3 - 1).clamp(0, most),
                3 => (base + v % 9 - 4).clamp(0, most),
                _ => (base + v % 40 - 20).clamp(0, most),
            };
            S::from_i32(v)
        };
        (0..len).map(sample).collect()
    })
}

fn limits() -> impl Strategy<Value = Vec<Limits>> {
    let limits = (0..=193u8, 0..=63u8, 0..=4u8).prop_map(|(edge, interior, variance)| Limits {
        edge,
        interior,
        variance: variance * 16,
    });
    vec(limits, 1..=8)
}

fn same<S: Sample + PartialEq + Debug>(
    before: &[S],
    run: impl Fn(&Vp9Fns<S>, &mut [S]),
) -> Result<(), TestCaseError> {
    let [mut a, mut b] = [before.to_vec(), before.to_vec()];
    run(Vp9Fns::portable(), &mut a);
    run(S::kernels(), &mut b);
    prop_assert!(a == b);
    Ok(())
}

fn prediction<S: Sample + PartialEq + Debug>(
    [src, dst]: &[Vec<S>; 2],
    size: [usize; 2],
    filter: usize,
    phase: [u8; 2],
    average: bool,
) -> Result<(), TestCaseError> {
    let size = size.map(|v| 4 << v);
    let taps = &FILTERS[filter];
    same(dst, |fns, dst| {
        fns.predict(dst, STRIDE, src, STRIDE, size, taps, phase, average);
    })
}

fn inverse<S: Sample + PartialEq + Debug>(
    dst: &[S],
    size: usize,
    kind: usize,
    extent: usize,
    coefficients: &[i16],
) -> Result<(), TestCaseError> {
    let n = 4 << size;
    let extent = extent.min(n);
    let kind = if size == 3 { 0 } else { kind };
    let mut block = vec![S::Coefficient::default(); n * n];
    for y in 0..extent {
        for x in 0..extent {
            block[y * n + x] = S::Coefficient::from_i32(coefficients[y * n + x].into());
        }
    }
    same(dst, |fns, dst| {
        let mut block = block.clone();
        fns.inverse(size, kind, &mut block, extent, dst, STRIDE);
        assert!(block.iter().all(|v| v.to_i32() == 0));
    })
}

const INTRA: [Intra; 13] = [
    Intra::Dc,
    Intra::Vertical,
    Intra::Horizontal,
    Intra::D45,
    Intra::D135,
    Intra::D117,
    Intra::D153,
    Intra::D207,
    Intra::D63,
    Intra::TrueMotion,
    Intra::DcLeft,
    Intra::DcAbove,
    Intra::Gray,
];

fn intra<S: Sample + PartialEq + Debug>(edges: &[S]) -> Result<(), TestCaseError> {
    for size in 0..4 {
        for kind in INTRA {
            same(edges, |fns, dst| {
                fns.intra(size, kind, dst, STRIDE, &edges[100..], &edges[7..]);
            })?;
        }
    }
    Ok(())
}

fn filter<S: Sample + PartialEq + Debug>(
    s: &[S],
    limits: &[Limits],
    edge: Edge,
) -> Result<(), TestCaseError> {
    for width in [4, 8, 16] {
        same(s, |fns, s| fns.filter(s, STRIDE, edge, width, limits))?;
    }
    Ok(())
}

#[test]
fn finds_the_vector_kernels() {
    #[cfg(target_arch = "aarch64")]
    assert!(!std::ptr::eq(Vp9Fns::portable(), u8::kernels()));
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        assert!(!std::ptr::eq(Vp9Fns::portable(), u8::kernels()));
        assert!(!std::ptr::eq(Vp9Fns::portable(), u16::kernels()));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn predictions(
        eight in [samples(64 + AROUND), samples(64 + AROUND)],
        ten in [samples(64 + AROUND), samples(64 + AROUND)],
        size in [0..5usize, 0..5usize],
        filter in 0..4usize,
        phase in [0..16u8, 0..16u8],
        average: bool,
    ) {
        prediction::<u8>(&eight, size, filter, phase, average)?;
        prediction::<u16>(&ten, size, filter, phase, average)?;
    }

    #[test]
    fn transforms(
        eight in samples::<u8>(32),
        ten in samples::<u16>(32),
        size in 0..4usize,
        kind in 0..4usize,
        extent in prop_oneof![1..=4usize, 1..=32usize],
        coefficients in vec(any::<i16>(), 1024),
        shift in 0..16,
    ) {
        let coefficients: Vec<_> = coefficients.iter().map(|v| v >> shift).collect();
        inverse(&eight, size, kind, extent, &coefficients)?;
        inverse(&ten, size, kind, extent, &coefficients)?;
    }

    #[test]
    fn intra_prediction(eight in samples::<u8>(32), ten in samples::<u16>(32)) {
        intra(&eight)?;
        intra(&ten)?;
    }

    #[test]
    fn loop_filter(
        eight in samples::<u8>(64),
        ten in samples::<u16>(64),
        limits in limits(),
        vertical: bool,
    ) {
        let edge = if vertical { Edge::Vertical } else { Edge::Horizontal };
        filter(&eight, &limits, edge)?;
        filter(&ten, &limits, edge)?;
    }
}

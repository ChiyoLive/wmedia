// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! CELT stereo bands and the Haar transform, from celt/bands.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2009 Xiph.Org Foundation, and 2008-2009 Gregory Maxwell.
use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, i32x4 as I, prelude::*};
use std::f32::consts::FRAC_1_SQRT_2 as NORM;

/// Combine two bands with separate gains.
#[inline]
pub fn intensity(x: &mut [f32], y: &[f32], a: f32, b: f32) {
    assert_eq!(x.len(), y.len());
    let s = baseline();
    let (x, xt) = x.as_chunks_mut::<4>();
    let (y, yt) = y.as_chunks::<4>();
    for (l, r) in x.iter_mut().zip(y) {
        (V::from_slice(s, l) * a + V::from_slice(s, r) * b).store_slice(l);
    }
    for (l, r) in xt.iter_mut().zip(yt) {
        *l = a * *l + b * *r;
    }
}

/// Rotate two equal-length bands to mid and side. CELT uses right minus left.
#[inline]
pub fn split(x: &mut [f32], y: &mut [f32]) {
    assert_eq!(x.len(), y.len());
    let s = baseline();
    let (x, xt) = x.as_chunks_mut::<4>();
    let (y, yt) = y.as_chunks_mut::<4>();
    for (x, y) in x.iter_mut().zip(y) {
        let (l, r) = (V::from_slice(s, x) * NORM, V::from_slice(s, y) * NORM);
        (l + r).store_slice(x);
        (r - l).store_slice(y);
    }
    for (x, y) in xt.iter_mut().zip(yt) {
        let (l, r) = (NORM * *x, NORM * *y);
        (*x, *y) = (l + r, r - l);
    }
}

/// Reconstruct left and right after applying the mid gain to the first band.
#[inline]
pub fn merge(x: &mut [f32], y: &mut [f32], mid: f32, left: f32, right: f32) {
    assert_eq!(x.len(), y.len());
    let s = baseline();
    let (x, xt) = x.as_chunks_mut::<4>();
    let (y, yt) = y.as_chunks_mut::<4>();
    for (x, y) in x.iter_mut().zip(y) {
        let (l, r) = (V::from_slice(s, x) * mid, V::from_slice(s, y));
        ((l - r) * left).store_slice(x);
        ((l + r) * right).store_slice(y);
    }
    for (x, y) in xt.iter_mut().zip(yt) {
        let (l, r) = (mid * *x, *y);
        (*x, *y) = (left * (l - r), right * (l + r));
    }
}

/// One Haar step over `n` bins per interleaved block. Skip the unpaired bin.
pub fn haar(x: &mut [f32], n: usize, stride: usize) {
    let s = baseline();
    let x = &mut x[..n * stride];
    if stride == 1 {
        let (blocks, tail) = x.as_chunks_mut::<8>();
        for group in blocks {
            let (a, b) = V::from_slice(s, &group[..4]).deinterleave(V::from_slice(s, &group[4..]));
            let (a, b) = (a * NORM, b * NORM);
            let (low, high) = (a + b).interleave(a - b);
            low.store_slice(&mut group[..4]);
            high.store_slice(&mut group[4..]);
        }
        for [a, b] in tail.as_chunks_mut::<2>().0 {
            let (l, r) = (*a * NORM, *b * NORM);
            (*a, *b) = (l + r, l - r);
        }
    } else if stride > 0 {
        for pair in x.chunks_exact_mut(2 * stride) {
            let (l, r) = pair.split_at_mut(stride);
            let (l, lt) = l.as_chunks_mut::<4>();
            let (r, rt) = r.as_chunks_mut::<4>();
            for (a, b) in l.iter_mut().zip(r) {
                let (x, y) = (V::from_slice(s, a) * NORM, V::from_slice(s, b) * NORM);
                (x + y).store_slice(a);
                (x - y).store_slice(b);
            }
            for (a, b) in lt.iter_mut().zip(rt) {
                let (x, y) = (*a * NORM, *b * NORM);
                (*a, *b) = (x + y, x - y);
            }
        }
    }
}

/// Convert pulse counts to normalized residuals.
#[inline]
pub fn pulses(x: &mut [f32], pulses: &[i32], gain: f32) {
    let s = baseline();
    let (p, pt) = pulses[..x.len()].as_chunks::<4>();
    let (x, xt) = x.as_chunks_mut::<4>();
    for (out, input) in x.iter_mut().zip(p) {
        (V::float_from(I::from_slice(s, input)) * gain).store_slice(out);
    }
    for (out, &value) in xt.iter_mut().zip(pt) {
        *out = value as f32 * gain;
    }
}

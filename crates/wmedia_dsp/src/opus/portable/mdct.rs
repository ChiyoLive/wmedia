// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! CELT rotations and time-domain alias cancellation, from celt/mdct.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2008 Xiph.Org Foundation.
use super::{super::Complex, fft::Four};
use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, prelude::*};

/// Pre-rotate the interleaved spectrum and swap the real and imaginary
/// parts so the inverse MDCT can use the same forward FFT. The order and
/// scratch lengths match the FFT, with two trig coefficients per bin.
pub fn inverse_input(
    input: &[f32],
    stride: usize,
    scratch: &mut [Complex],
    order: &[i16],
    trig: &[f32],
) {
    let n = scratch.len();
    assert!(n.is_multiple_of(4) && order.len() == n && trig.len() >= 2 * n);
    let s = baseline();
    for i in (0..n).step_by(4) {
        let a = V::from_fn(s, |k| input[2 * (i + k) * stride]);
        let b = V::from_fn(s, |k| input[(2 * n - 1 - 2 * (i + k)) * stride]);
        let (c, d) = (
            V::from_slice(s, &trig[i..][..4]),
            V::from_slice(s, &trig[n + i..][..4]),
        );
        Four {
            r: a * c - b * d,
            i: b * c + a * d,
        }
        .scatter(scratch, &order[i..]);
    }
}

/// Fold the overlapping input, pre-rotate, normalize and scatter into
/// the FFT buffer. Input spans twice the FFT size plus the 120-sample
/// CELT overlap. The order and scratch lengths must agree.
pub fn forward_input(
    input: &[f32],
    scratch: &mut [Complex],
    order: &[i16],
    trig: &[f32],
    window: &[f32; 120],
    scale: f32,
) {
    let n = scratch.len();
    assert!(n >= 60 && n.is_multiple_of(4) && order.len() == n && trig.len() >= 2 * n);
    let input = &input[..2 * n + 120];
    let s = baseline();
    let mut run = |i: usize, re: V<_>, im: V<_>| {
        let (c, d) = (
            V::from_slice(s, &trig[i..][..4]),
            V::from_slice(s, &trig[n + i..][..4]),
        );
        Four {
            r: re * c - im * d,
            i: im * c + re * d,
        }
        .scaled(scale)
        .scatter(scratch, &order[i..]);
    };
    // The window covers 30 bins at either end. Finish each edge with
    // a full vector ending at bin 30. Two bins get the same value twice.
    let edge = 30;
    for i in (0..edge - 2).step_by(4).chain([edge - 4]) {
        let p = 60 + 2 * i;
        let q = 2 * n + 59 - 2 * i;
        let a = V::from_fn(s, |j| window[60 + 2 * (i + j)]);
        let b = V::from_fn(s, |j| window[59 - 2 * (i + j)]);
        let low = |at: usize| V::from_fn(s, |j| input[at + 2 * j]);
        let high = |at: usize| V::from_fn(s, |j| input[at - 2 * j]);
        run(
            i,
            low(p + 2 * n) * b + high(q) * a,
            low(p) * a - high(q - 2 * n) * b,
        );
        let a = V::from_fn(s, |j| window[2 * (i + j)]);
        let b = V::from_fn(s, |j| window[119 - 2 * (i + j)]);
        let p = 2 * n + 2 * i;
        let q = 119 - 2 * i;
        run(
            n - edge + i,
            -(low(p - 2 * n) * a) + high(q) * b,
            low(p) * b + high(q + 2 * n) * a,
        );
    }
    for i in (edge..n - edge).step_by(4) {
        let re = V::from_fn(s, |j| input[2 * n + 59 - 2 * (i + j)]);
        let im = V::from_fn(s, |j| input[60 + 2 * (i + j)]);
        run(i, re, im);
    }
}

/// Rotate the FFT output and store the even bins from the start and the
/// odd bins from the end. Inverse transforms use unit output stride.
pub fn mdct_output<const INVERSE: bool>(
    scratch: &[Complex],
    out: &mut [f32],
    stride: usize,
    trig: &[f32],
) {
    let n = scratch.len();
    assert!(n.is_multiple_of(4) && trig.len() >= 2 * n);
    let s = baseline();
    for i in (0..n).step_by(4) {
        let Four { r, i: im } = Four::read(s, &scratch[i..]);
        let (c, d) = (
            V::from_slice(s, &trig[i..][..4]),
            V::from_slice(s, &trig[n + i..][..4]),
        );
        let (front, back) = if INVERSE {
            (im * c + r * d, im * d - r * c)
        } else {
            (im * d - r * c, r * d + im * c)
        };
        let (front, back) = (front.to_array(), back.to_array());
        for j in 0..4 {
            out[2 * (i + j) * stride] = front[j];
            out[(2 * n - 1 - 2 * (i + j)) * stride] = back[j];
        }
    }
}

/// Mirror the overlap using the previous half-window and this frame.
pub fn overlap(samples: &mut [f32], window: &[f32; 120]) {
    let s = baseline();
    let samples = &mut samples[..120];
    for i in (0..60).step_by(4) {
        let j = 116 - i;
        let a = V::from_slice(s, &samples[i..][..4]);
        let b = V::from_slice(s, &samples[j..][..4]).reverse();
        let u = V::from_slice(s, &window[i..][..4]);
        let v = V::from_slice(s, &window[j..][..4]).reverse();
        (a * v - b * u).store_slice(&mut samples[i..][..4]);
        (a * u + b * v)
            .reverse()
            .store_slice(&mut samples[j..][..4]);
    }
}

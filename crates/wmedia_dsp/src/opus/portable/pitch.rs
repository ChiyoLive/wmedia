// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! CELT pitch filtering and linear prediction, from celt/pitch.c and pitch.h.
//! Copyright (c) 2007-2008 CSIRO and 2007-2009 Xiph.Org Foundation.
//! Comb filter from celt/celt.c. Copyright (c) 2007-2008 CSIRO, 2007-2010 Xiph.Org Foundation, and 2008 Gregory Maxwell.
use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, prelude::*};

/// Accumulate four consecutive lag products into a nonzero filter state.
/// The input history must cover all four lags.
#[inline]
pub fn accumulate_four(x: &[f32], history: &[f32], sum: &mut [f32; 4]) {
    let s = baseline();
    let mut v = V::from_slice(s, sum);
    assert!(x.is_empty() || history.len() >= x.len() + 3);
    for (&a, b) in x.iter().zip(history.array_windows::<4>()) {
        v += V::from_slice(s, b) * a;
    }
    v.store_slice(sum);
}

/// Apply a five-tap FIR filter in reverse order to keep the input history
/// available without a scratch buffer. Include the zero terms at the start.
pub fn fir5(x: &mut [f32], num: &[f32; 5]) {
    let s = baseline();
    let mut end = x.len();
    while end >= 9 {
        end -= 4;
        let mut sum = V::from_slice(s, &x[end..][..4]);
        for (j, &a) in num.iter().enumerate() {
            sum += V::from_slice(s, &x[end - 1 - j..][..4]) * a;
        }
        sum.store_slice(&mut x[end..][..4]);
    }
    for i in (0..end).rev() {
        let mut sum = x[i];
        for (k, &a) in num.iter().enumerate() {
            let prev = if k < i { x[i - 1 - k] } else { 0. };
            sum += a * prev;
        }
        x[i] = sum;
    }
}

/// Filter and decimate up to two channels by two. Both channels must
/// provide two input samples per output. The first output has no left tap.
pub fn pitch_downsample(x: &[&[f32]], out: &mut [f32]) {
    if out.is_empty() {
        return;
    }
    let s = baseline();
    for (channel, input) in x.iter().take(2).enumerate() {
        let input = &input[..2 * out.len()];
        let first = input[1] * 0.25 + input[0] * 0.5;
        out[0] = if channel == 0 { first } else { out[0] + first };
        let (groups, tail) = out[1..].as_chunks_mut::<4>();
        for (i, block) in groups.iter_mut().enumerate() {
            let at = 1 + 8 * i;
            let load = |k: usize| V::from_slice(s, &input[k..][..4]);
            let (left, center) = load(at).deinterleave(load(at + 4));
            let right = left.slide::<1>(V::splat(s, input[at + 8]));
            let value = left * 0.25 + right * 0.25 + center * 0.5;
            let value = if channel == 0 {
                value
            } else {
                V::from_slice(s, block) + value
            };
            value.store_slice(block);
        }
        for (i, dst) in tail.iter_mut().enumerate() {
            let at = 2 * (1 + 4 * groups.len() + i);
            let v = input[at - 1] * 0.25 + input[at + 1] * 0.25 + input[at] * 0.5;
            *dst = if channel == 0 { v } else { *dst + v };
        }
    }
}

/// Correlate one frame with several delayed copies, preserving the order
/// of additions for each delay. The frame starts at `base` after history.
pub fn correlate_delays(x: &[f32], base: usize, n: usize, delays: &[usize], out: &mut [f32]) {
    assert_eq!(delays.len(), out.len());
    let s = baseline();
    let frame = &x[base..][..n];
    let (delays, tail) = delays.as_chunks::<4>();
    let (out, rest) = out.as_chunks_mut::<4>();
    for (offsets, group) in delays.iter().zip(out) {
        let lanes = offsets.map(|d| &x[base - d..][..n]);
        let mut sum = V::splat(s, 0.);
        for (i, &a) in frame.iter().enumerate() {
            sum += V::from_fn(s, |k| lanes[k][i]) * a;
        }
        sum.store_slice(group);
    }
    for (&d, v) in tail.iter().zip(rest) {
        *v = crate::audio::dot(frame, &x[base - d..]);
    }
}

/// CELT three-tap comb filtering, optionally cross-fading between two
/// periods. A period of at least six keeps every group's reads entirely
/// in the preceding history, even for in-place synthesis. The cross-fade
/// is a whole number of groups of four.
pub fn comb(
    buf: &mut [f32],
    at: usize,
    mut out: Option<&mut [f32]>,
    n: usize,
    periods: [usize; 2],
    gains: [[f32; 3]; 2],
    window: &[f32],
) {
    let [old, new] = periods;
    assert!(old >= 6 && new >= 6 && window.len().is_multiple_of(4) && window.len() <= n);
    let [a, b] = gains;
    let s = baseline();
    let mut i = 0;
    while i + 4 <= n {
        let load = |k: usize| V::from_slice(s, &buf[at + i - k..][..4]);
        let taps = |t: usize| {
            [
                load(t),
                load(t - 1) + load(t + 1),
                load(t - 2) + load(t + 2),
            ]
        };
        let [x, y, z] = taps(new);
        let mut v = load(0);
        if i < window.len() {
            let w = V::from_slice(s, &window[i..][..4]);
            let f = w * w;
            let g = V::splat(s, 1.) - f;
            let [p, q, r] = taps(old);
            v = v + g * a[0] * p + g * a[1] * q + g * a[2] * r;
            v = v + f * b[0] * x + f * b[1] * y + f * b[2] * z;
        } else {
            v = v + x * b[0] + y * b[1] + z * b[2];
        }
        let dst = match &mut out {
            Some(dst) => &mut dst[i..],
            None => &mut buf[at + i..],
        };
        v.store_slice(&mut dst[..4]);
        i += 4;
    }
    for i in i..n {
        let k = at + i - new;
        let v = buf[at + i]
            + b[0] * buf[k]
            + b[1] * (buf[k + 1] + buf[k - 1])
            + b[2] * (buf[k + 2] + buf[k - 2]);
        match &mut out {
            Some(dst) => dst[i] = v,
            None => buf[at + i] = v,
        }
    }
}

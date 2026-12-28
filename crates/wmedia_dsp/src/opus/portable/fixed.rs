// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! SILK fixed-point prediction and gain, from silk/LPC_analysis_filter.c,
//! silk/NSQ.c, silk/decode_core.c and silk/PLC.c.
//! Copyright (c) 2006-2011 Skype Limited.
use crate::vectors::baseline;
use fearless_simd::{i16x8 as H, i32x4 as I, prelude::*};

/// Multiply by a signed gain with sixteen fraction bits. The product is
/// shifted in 64 bits, then truncated to the low 32 bits without saturation.
#[inline(always)]
fn product<S: Simd>(x: I<S>, gain: i32) -> I<S> {
    let (lo, hi) = x.widening_mul(gain);
    (lo >> 16).narrow(hi >> 16)
}

/// Rescale prediction history in place, preserving SILK's wrapping semantics.
#[inline]
pub fn rescale(history: &mut [i32], gain: i32) {
    let s = baseline();
    let (groups, tail) = history.as_chunks_mut::<4>();
    for v in groups {
        product(I::from_slice(s, v), gain).store_slice(v);
    }
    for x in tail {
        *x = ((i64::from(*x) * i64::from(gain)) >> 16) as i32;
    }
}

/// Apply the inverse gain to signed PCM or rewhitened history. Stop at
/// the end of the shorter slice.
#[inline]
pub fn gain_from_short(out: &mut [i32], input: &[i16], gain: i32) {
    let s = baseline();
    let n = out.len().min(input.len());
    let (groups, tail) = out[..n].as_chunks_mut::<8>();
    let (src, rest) = input[..n].as_chunks::<8>();
    for (v, x) in groups.iter_mut().zip(src) {
        let (lo, hi) = H::from_slice(s, x).widen();
        product(lo, gain).store_slice(&mut v[..4]);
        product(hi, gain).store_slice(&mut v[4..]);
    }
    for (x, &a) in tail.iter_mut().zip(rest) {
        *x = ((i64::from(a) * i64::from(gain)) >> 16) as i32;
    }
}

/// SILK LPC analysis filter with Q12 coefficients, newest tap first.
/// Prefix the residual with one zero per tap. Only the final conversion
/// saturates. Two overflows in the intermediate sum may cancel.
pub fn analysis_filter(out: &mut [i16], input: &[i16], taps: &[i16]) {
    let order = taps.len();
    let (prefix, residual) = out[..input.len()].split_at_mut(order);
    prefix.fill(0);
    let (groups, tail) = residual.as_chunks_mut::<8>();
    let s = baseline();
    for (k, y) in groups.iter_mut().enumerate() {
        let p = order + 8 * k;
        let read = |i: usize| H::from_slice(s, &input[i..][..8]);
        let (lo, hi) = read(p).widen();
        let (mut a, mut b) = (lo << 12, hi << 12);
        for (j, &weight) in taps.iter().enumerate() {
            let (x, y) = read(p - 1 - j).widening_mul(weight);
            a -= x;
            b -= y;
        }
        let round = |x: I<_>| ((x >> 11) + 1) >> 1;
        round(a).saturating_narrow(round(b)).store_slice(y);
    }
    for (j, y) in tail.iter_mut().enumerate() {
        let p = order + 8 * groups.len() + j;
        let mut v = i32::from(input[p]) << 12;
        for (i, &weight) in taps.iter().enumerate() {
            v = v.wrapping_sub(i32::from(input[p - 1 - i]) * i32::from(weight));
        }
        *y = (((v >> 11) + 1) >> 1).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    }
}

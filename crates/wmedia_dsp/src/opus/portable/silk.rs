// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! SILK float analysis. Copyright (c) 2006-2011 Skype Limited.
use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, i16x8 as H, i32x4 as I, prelude::*};

/// Convert signed 16-bit samples to floating point without changing scale.
/// Stop at the end of the shorter slice.
#[inline]
pub fn short_to_float(out: &mut [f32], input: &[i16]) {
    let s = baseline();
    let n = out.len().min(input.len());
    let (groups, tail) = out[..n].as_chunks_mut::<8>();
    let (input, rest) = input[..n].as_chunks::<8>();
    for (out, x) in groups.iter_mut().zip(input) {
        let (a, b) = H::from_slice(s, x).widen();
        V::float_from(a).store_slice(&mut out[..4]);
        V::float_from(b).store_slice(&mut out[4..]);
    }
    for (out, &x) in tail.iter_mut().zip(rest) {
        *out = f32::from(x);
    }
}

/// Round to nearest with ties to even, then saturate to signed 16 bits.
/// NaN becomes zero. Stop at the end of the shorter slice.
#[inline]
pub fn float_to_short(out: &mut [i16], input: &[f32]) {
    let s = baseline();
    let n = out.len().min(input.len());
    let (groups, tail) = out[..n].as_chunks_mut::<8>();
    let (input, rest) = input[..n].as_chunks::<8>();
    for (out, x) in groups.iter_mut().zip(input) {
        let convert = |p: &[f32]| {
            let x = V::from_slice(s, p);
            let x = x
                .simd_eq(x)
                .select(x, V::splat(s, 0.))
                .clamp(-32768., 32767.);
            I::truncate_from(x.round_ties_even())
        };
        convert(&x[..4]).narrow(convert(&x[4..])).store_slice(out);
    }
    for (out, &x) in tail.iter_mut().zip(rest) {
        *out = x.round_ties_even() as i16;
    }
}

/// SILK inner product in double precision. Sum each group of four
/// left to right, then add its subtotal to the running result.
#[inline]
pub fn inner_product(a: &[f32], b: &[f32]) -> f64 {
    let s = baseline();
    let (a, tail) = a.split_at(a.len() / 4 * 4);
    let (b, rest) = b.split_at(a.len());
    let mut result = 0.;
    for (l, r) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        let (a, b) = V::from_slice(s, l).widen();
        let (c, d) = V::from_slice(s, r).widen();
        let [p, q] = (a * c).to_array();
        let [r, t] = (b * d).to_array();
        result += p + q + r + t;
    }
    for (&l, &r) in tail.iter().zip(&rest[..tail.len()]) {
        result += f64::from(l) * f64::from(r);
    }
    result
}

/// LPC analysis residual with a zero prefix of `ORDER` samples. The first
/// product initializes the predictor so a zero retains its sign.
#[inline]
pub fn lpc_residual<const ORDER: usize>(out: &mut [f32], coef: &[f32; ORDER], input: &[f32]) {
    assert!(ORDER > 0);
    let s = baseline();
    let input = &input[..out.len()];
    let (first, rest) = out.split_at_mut(ORDER);
    first.fill(0.);
    let (groups, tail) = rest.as_chunks_mut::<4>();
    for (i, r) in groups.iter_mut().enumerate() {
        let at = ORDER + i * 4;
        let load = |k: usize| V::from_slice(s, &input[at - k..][..4]);
        let mut pred = load(1) * coef[0];
        for (j, &a) in coef.iter().enumerate().skip(1) {
            pred += load(j + 1) * a;
        }
        (load(0) - pred).store_slice(r);
    }
    for (j, r) in tail.iter_mut().enumerate() {
        let at = ORDER + groups.len() * 4 + j;
        let mut pred = input[at - 1] * coef[0];
        for (k, &a) in coef.iter().enumerate().skip(1) {
            pred += input[at - 1 - k] * a;
        }
        *r = input[at] - pred;
    }
}

/// Subtract the five lagged samples in tap order, then apply the inverse
/// gain. The delayed slice begins four samples before the first tap.
#[inline]
pub fn ltp_residual(out: &mut [f32], input: &[f32], delayed: &[f32], coef: &[f32; 5], gain: f32) {
    let s = baseline();
    let (groups, tail) = out.as_chunks_mut::<4>();
    for (i, r) in groups.iter_mut().enumerate() {
        let at = 4 * i;
        let mut value = V::from_slice(s, &input[at..][..4]);
        for (k, &a) in coef.iter().enumerate() {
            value -= V::from_slice(s, &delayed[at + 4 - k..][..4]) * a;
        }
        (value * gain).store_slice(r);
    }
    for (j, r) in tail.iter_mut().enumerate() {
        let at = 4 * groups.len() + j;
        let mut value = input[at];
        for (k, &a) in coef.iter().enumerate() {
            value -= delayed[at + 4 - k] * a;
        }
        *r = value * gain;
    }
}

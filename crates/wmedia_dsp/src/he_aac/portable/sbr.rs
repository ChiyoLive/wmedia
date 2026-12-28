//! Work across frequency bands so each time series retains its summation order.
use super::*;
use std::ops::Range;

/// First and second order complex predictors from successive triples of
/// slots. Skip band zero, singular solutions and unstable predictors.
/// Only bands below `end` are active.
pub fn prediction(input: &[Slot], end: usize) -> [Slot; 2] {
    assert!(end <= 64);
    let s = baseline();
    let zero = V::splat(s, 0.);
    let mut out = [Slot::ZERO; 2];
    for k in (0..end).step_by(4) {
        let read = |p: &Slot| {
            (
                V::from_slice(s, &p.re[k..][..4]),
                V::from_slice(s, &p.im[k..][..4]),
            )
        };
        let [mut ar, mut ai, mut br, mut bi, mut cr, mut ci, mut p, mut q] = [zero; 8];
        for [z, y, x] in input.array_windows::<3>() {
            let (xr, xi) = read(x);
            let (yr, yi) = read(y);
            let (zr, zi) = read(z);
            ar += xr * yr + xi * yi;
            ai += xi * yr - xr * yi;
            br += xr * zr + xi * zi;
            bi += xi * zr - xr * zi;
            cr += yr * zr + yi * zi;
            ci += yi * zr - yr * zi;
            p += yr * yr + yi * yi;
            q += zr * zr + zi * zi;
        }
        let determinant = q * p - (cr * cr + ci * ci) / (1. + 1e-6);
        let singular = determinant.simd_eq(0.);
        let sr = singular.select(zero, (ar * cr - ai * ci - br * p) / determinant);
        let si = singular.select(zero, (ai * cr + ar * ci - bi * p) / determinant);
        let fr = p.simd_eq(0.).select(zero, -(ar + sr * cr + si * ci) / p);
        let fi = p.simd_eq(0.).select(zero, -(ai + si * cr - sr * ci) / p);
        let valid = (fr * fr + fi * fi).simd_lt(16.) & (sr * sr + si * si).simd_lt(16.);
        for (slot, (r, i)) in out.iter_mut().zip([(fr, fi), (sr, si)]) {
            valid.select(r, zero).store_slice(&mut slot.re[k..][..4]);
            valid.select(i, zero).store_slice(&mut slot.im[k..][..4]);
        }
    }
    for slot in &mut out {
        for v in [&mut slot.re, &mut slot.im] {
            v[0] = 0.;
            v[end..end.next_multiple_of(4)].fill(0.);
        }
    }
    out
}

/// Add two preceding slots with complex predictor weights.
pub fn predict_slot(x: &Slot, y: &Slot, z: &Slot, a: &Slot, b: &Slot) -> Slot {
    let s = baseline();
    let mut dst = Slot::ZERO;
    for i in (0..64).step_by(4) {
        let read = |v: &Slot| {
            (
                V::from_slice(s, &v.re[i..][..4]),
                V::from_slice(s, &v.im[i..][..4]),
            )
        };
        let (xr, xi) = read(x);
        let (yr, yi) = read(y);
        let (zr, zi) = read(z);
        let (ar, ai) = read(a);
        let (br, bi) = read(b);
        (xr + ar * yr - ai * yi + br * zr - bi * zi).store_slice(&mut dst.re[i..][..4]);
        (xi + ai * yr + ar * yi + bi * zr + br * zi).store_slice(&mut dst.im[i..][..4]);
    }
    dst
}

/// Accumulate real and imaginary energy, then average across time. Ignore
/// inactive bands on both sides, even when they share an active vector.
pub fn present(slots: &[Slot], bands: Range<usize>) -> [f32; 64] {
    let s = baseline();
    let mut out = [0.; 64];
    assert!(!slots.is_empty() && bands.start <= bands.end && bands.end <= 64);
    let share = 1. / slots.len() as f32;
    for i in (bands.start / 4 * 4..bands.end).step_by(4) {
        let mut sum = V::splat(s, 0.);
        for slot in slots {
            let r = V::from_slice(s, &slot.re[i..][..4]);
            let b = V::from_slice(s, &slot.im[i..][..4]);
            sum += r * r + b * b;
        }
        (sum * share).store_slice(&mut out[i..][..4]);
    }
    out[..bands.start].fill(0.);
    out[bands.end..].fill(0.);
    out
}

/// Smooth gains or noise levels over the current and four previous slots.
pub fn smooth(now: &[f32; 64], past: &[[f32; 64]; 4], weights: [f32; 5]) -> [f32; 64] {
    let s = baseline();
    let mut out = [0.; 64];
    for i in (0..64).step_by(8) {
        let load = |x: &[f32; 64]| W::from_slice(s, &x[i..][..8]);
        let mut v = load(now) * weights[0];
        for (row, &w) in past.iter().zip(&weights[1..]) {
            v += load(row) * w;
        }
        v.store_slice(&mut out[i..][..8]);
    }
    out
}

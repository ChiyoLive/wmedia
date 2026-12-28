use super::Stereo;
use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, i32x4 as Coeff, i64x2 as I, i64x4 as Wide, prelude::*};

/// Reconstruct a fixed or LPC subframe from warm-up samples and signed
/// residuals. Coefficients come in bitstream order, newest sample first.
/// Return false on malformed parameters or a sample outside the specified
/// depth. A failed subframe must be discarded.
pub fn reconstruct(samples: &mut [i64], coefficients: &[i64], depth: u32, shift: u32) -> bool {
    let order = coefficients.len();
    if order > samples.len()
        || order > 32
        || shift > 15
        || !(1..=33).contains(&depth)
        || coefficients.iter().any(|&c| !(-16384..16384).contains(&c))
    {
        return false;
    }
    let bound = 1i64 << (depth - 1);
    if samples[..order]
        .iter()
        .any(|&x| !(-bound..bound).contains(&x))
    {
        return false;
    }
    if order < 4 {
        // Fewer than four taps. Every new sample depends on the previous one.
        for i in order..samples.len() {
            let sum = match coefficients {
                [] => 0,
                [a] => a * samples[i - 1],
                [a, b] => a * samples[i - 1] + b * samples[i - 2],
                [a, b, c] => a * samples[i - 1] + b * samples[i - 2] + c * samples[i - 3],
                _ => unreachable!(),
            };
            samples[i] = samples[i].wrapping_add(sum >> shift);
            if !(-bound..bound).contains(&samples[i]) {
                return false;
            }
        }
        return true;
    }
    // Each lane accumulates one future prediction. Move to the next
    // sample only after validating this one. The products and all partial
    // sums fit in 33 + 15 + 5 bits, so this ordering is exact.
    match order {
        4..=6 => forecast::<1>(samples, coefficients, bound, shift),
        7..=10 => forecast::<2>(samples, coefficients, bound, shift),
        11..=14 => forecast::<3>(samples, coefficients, bound, shift),
        15..=18 => forecast::<4>(samples, coefficients, bound, shift),
        _ => forecast::<8>(samples, coefficients, bound, shift),
    }
}

fn forecast<const N: usize>(samples: &mut [i64], c: &[i64], bound: i64, shift: u32) -> bool {
    let s = baseline();
    let coeff: [_; N] = std::array::from_fn(|i| {
        Coeff::from_fn(s, |j| c.get(2 + 4 * i + j).copied().unwrap_or(0) as i32)
    });
    // The two nearest taps always use i64. Bound all
    // other products and their partial sums before using narrower lanes.
    if bound <= 1 << 31 && c[2..].iter().map(|x| x.abs()).sum::<i64>() * bound <= i32::MAX as i64 {
        let zero = Coeff::splat(s, 0);
        return restore(samples, c, bound, shift, [zero; N], |a, b, j, x| {
            a.slide::<1>(b) + coeff[j] * (x as i32)
        });
    }
    let zero = Wide::splat(s, 0);
    // A side subframe may use a thirty-third bit. Preserve it in the
    // products too, even when the output depth is only 32 bits.
    if bound > 1 << 31 {
        let coeff = coeff.map(|v| {
            let (a, b) = v.widen();
            a.combine(b)
        });
        return restore(samples, c, bound, shift, [zero; N], |a, b, i, x| {
            a.slide::<1>(b) + coeff[i] * x
        });
    }
    restore(samples, c, bound, shift, [zero; N], |prev, next, i, x| {
        let (a, b) = coeff[i].widening_mul(Coeff::splat(s, x as i32));
        prev.slide::<1>(next) + a.combine(b)
    })
}

#[inline(always)]
fn restore<T: Copy + std::ops::Index<usize, Output = L>, L: Into<i64> + Copy, const N: usize>(
    samples: &mut [i64],
    c: &[i64],
    bound: i64,
    shift: u32,
    mut pending: [T; N],
    step: impl Fn(T, T, usize, i64) -> T,
) -> bool {
    let zero = pending[0];
    // The first two taps update the two nearest predictions. This
    // gives the later vector products two iterations to reach lane zero.
    let mut next_sample = 0;
    let mut advance = |x: i64| {
        let prediction = c[0] * x + next_sample;
        next_sample = c[1] * x + pending[0][0].into();
        for j in 0..N {
            let next = if j + 1 < N { pending[j + 1] } else { zero };
            pending[j] = step(pending[j], next, j, x);
        }
        prediction
    };
    let (warm, rest) = samples.split_at_mut(c.len());
    let mut prediction = 0;
    for &x in warm.iter() {
        prediction = advance(x);
    }
    for x in rest {
        *x = x.wrapping_add(prediction >> shift);
        if !(-bound..bound).contains(x) {
            return false;
        }
        prediction = advance(*x);
    }
    true
}

/// Restore the omitted least significant bits of a subframe.
pub fn restore_bits(samples: &mut [i64], shift: u32) {
    assert!(shift <= 32);
    let s = baseline();
    let (groups, tail) = samples.as_chunks_mut::<2>();
    for x in groups {
        (I::from_slice(s, x) << shift).store_slice(x);
    }
    if let [x] = tail {
        *x <<= shift;
    }
}

/// Convert equally long channels in place. An odd side signal rounds
/// toward negative infinity on the right, and toward positive on the left.
pub fn decode_stereo(left: &mut [i64], right: &mut [i64], mode: Stereo) {
    assert_eq!(left.len(), right.len());
    let s = baseline();
    let (l, lt) = left.as_chunks_mut::<2>();
    let (r, rt) = right.as_chunks_mut::<2>();
    for (a, b) in l.iter_mut().zip(r) {
        let (x, y) = (I::from_slice(s, a), I::from_slice(s, b));
        let (u, v) = match mode {
            Stereo::LeftSide => (x, x - y),
            Stereo::SideRight => (x + y, y),
            Stereo::MidSide => (x + ((y + 1) >> 1), x - (y >> 1)),
        };
        u.store_slice(a);
        v.store_slice(b);
    }
    if let ([a], [b]) = (lt, rt) {
        match mode {
            Stereo::LeftSide => *b = a.wrapping_sub(*b),
            Stereo::SideRight => *a = a.wrapping_add(*b),
            Stereo::MidSide => {
                (*a, *b) = (
                    a.wrapping_add(b.wrapping_add(1) >> 1),
                    a.wrapping_sub(*b >> 1),
                )
            }
        }
    }
}

/// Check the final signed depth before narrowing. No invalid value may
/// wrap into the permitted interval. FLAC permits 4 through 32 bits.
pub fn normalize(samples: &[i64], depth: u8) -> Option<Vec<f32>> {
    if !(4..=32).contains(&depth) {
        return None;
    }
    let bound = 1i64 << (depth - 1);
    let gain = 1. / bound as f32;
    let mut dst = Vec::with_capacity(samples.len());
    let s = baseline();
    let (groups, tail) = samples.as_chunks::<4>();
    for x in groups {
        let a = I::from_slice(s, &x[..2]);
        let b = I::from_slice(s, &x[2..]);
        if !(a.simd_ge(-bound) & b.simd_ge(-bound) & a.simd_lt(bound) & b.simd_lt(bound)).all_true()
        {
            return None;
        }
        dst.extend_from_slice(&(V::float_from(a.narrow(b)) * gain).to_array());
    }
    for &x in tail {
        if !(-bound..bound).contains(&x) {
            return None;
        }
        dst.push(x as f32 * gain);
    }
    Some(dst)
}

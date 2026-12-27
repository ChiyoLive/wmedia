// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! The forward MDCT and the inverse with windowed overlap-add, ported from libopus 1.6.1's
//! celt/mdct.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2008 Xiph.Org Foundation.

use super::OVERLAP;
use super::fft::{Cpx, fft_impl};
use super::tables::{FFT_STATES, MDCT_TWIDDLES, WINDOW};

/// The longest MDCT, whose halvings the shorter block sizes are.
const MAX_N: usize = 1920;

/// The FFT buffer of the longest MDCT, which [`forward`] and [`backward`] overwrite every
/// element of that they read, so one serves every call.
pub(super) type Scratch = [Cpx; MAX_N / 4];

/// Inverse-transform the `(1920 >> shift) / 2` coefficients `input[0], input[stride], ...` into
/// `out`, mirroring the overlap for TDAC against the old `out[..OVERLAP / 2]`.
///
/// Writes `out[..OVERLAP / 2 + n / 4 * 2]`, as libopus's `clt_mdct_backward` does.
pub(super) fn backward(
    input: &[f32],
    stride: usize,
    out: &mut [f32],
    shift: usize,
    scratch: &mut Scratch,
) {
    // A fixed shift gives the rotation loops constant lengths and twiddle offsets.
    match shift {
        0 => backward_at::<0>(input, stride, out, scratch),
        1 => backward_at::<1>(input, stride, out, scratch),
        2 => backward_at::<2>(input, stride, out, scratch),
        3 => backward_at::<3>(input, stride, out, scratch),
        _ => unreachable!("unsupported MDCT size"),
    }
}

fn backward_at<const SHIFT: usize>(
    input: &[f32],
    stride: usize,
    out: &mut [f32],
    scratch: &mut Scratch,
) {
    let state = &FFT_STATES[SHIFT];
    let n4 = state.nfft;
    let n2 = 2 * n4;
    // The preceding tables have lengths MAX_N/2, MAX_N/4, ... down to 4*n4.
    let trig = &MDCT_TWIDDLES[MAX_N - 4 * n4..];

    // Pre-rotate, storing in bit-reversed order with real and imaginary swapped, since this
    // runs a forward FFT where an inverse one belongs. The bit reversal is a permutation of
    // `..n4`, so this overwrites every element the FFT reads.
    for i in 0..n4 {
        let rev = state.bitrev[i] as usize;
        let x1 = input[2 * stride * i];
        let x2 = input[stride * (n2 - 1 - 2 * i)];
        let yr = x2 * trig[i] + x1 * trig[n4 + i];
        let yi = x1 * trig[i] - x2 * trig[n4 + i];
        scratch[rev] = Cpx { r: yi, i: yr };
    }
    let scratch = &mut scratch[..n4];
    fft_impl(state, scratch);

    // Post-rotate each bin directly into its two mirrored output positions.
    let samples = &mut out[OVERLAP / 2..OVERLAP / 2 + n2];
    for (i, value) in scratch.iter().enumerate() {
        let (re, im) = (value.i, value.r);
        let (t0, t1) = (trig[i], trig[n4 + i]);
        samples[2 * i] = re * t0 + im * t1;
        samples[n2 - 1 - 2 * i] = re * t1 - im * t0;
    }

    // Mirror on both sides for TDAC.
    let windows = WINDOW.iter().zip(WINDOW.iter().rev()).take(OVERLAP / 2);
    for (front, (&w1, &w2)) in windows.enumerate() {
        let back = OVERLAP - 1 - front;
        let x1 = out[back];
        let x2 = out[front];
        out[front] = x2 * w2 - x1 * w1;
        out[back] = x2 * w1 + x1 * w2;
    }
}

/// Window and transform the `(1920 >> shift) / 2 + OVERLAP` samples of `input` into
/// `(1920 >> shift) / 2` coefficients at `out[0], out[stride], ...`, scaled by `4 / N`, as
/// libopus's `clt_mdct_forward` does.
pub(super) fn forward(
    input: &[f32],
    out: &mut [f32],
    shift: usize,
    stride: usize,
    scratch: &mut Scratch,
) {
    match shift {
        0 => forward_at::<0>(input, stride, out, scratch),
        1 => forward_at::<1>(input, stride, out, scratch),
        2 => forward_at::<2>(input, stride, out, scratch),
        3 => forward_at::<3>(input, stride, out, scratch),
        _ => unreachable!("unsupported MDCT size"),
    }
}

fn forward_at<const SHIFT: usize>(
    input: &[f32],
    stride: usize,
    out: &mut [f32],
    scratch: &mut Scratch,
) {
    let state = &FFT_STATES[SHIFT];
    let n4 = state.nfft;
    let n2 = 2 * n4;
    let trig = &MDCT_TWIDDLES[MAX_N - 4 * n4..];

    // Consider the input as four blocks [a, b, c, d]: window, shuffle, and fold them, then
    // pre-rotate and scale, in bit-reversed order for the FFT.
    let input = &input[..n2 + OVERLAP];
    let edge = OVERLAP.div_ceil(4);
    for i in 0..n4 {
        let x1 = OVERLAP / 2 + 2 * i;
        let x2 = n2 - 1 + OVERLAP / 2 - 2 * i;
        let (re, im) = if i < edge {
            // The real part is -d-cR, the imaginary -b+aR.
            let w1 = WINDOW[OVERLAP / 2 + 2 * i];
            let w2 = WINDOW[OVERLAP / 2 - 1 - 2 * i];
            (
                input[x1 + n2] * w2 + input[x2] * w1,
                input[x1] * w1 - input[x2 - n2] * w2,
            )
        } else if i < n4 - edge {
            // The real part is a-bR, the imaginary -c-dR, unwindowed.
            (input[x2], input[x1])
        } else {
            let k = i - (n4 - edge);
            let w1 = WINDOW[2 * k];
            let w2 = WINDOW[OVERLAP - 1 - 2 * k];
            (
                -(input[x1 - n2] * w1) + input[x2] * w2,
                input[x1] * w2 + input[x2 + n2] * w1,
            )
        };
        let (t0, t1) = (trig[i], trig[n4 + i]);
        let yr = re * t0 - im * t1;
        let yi = im * t0 + re * t1;
        scratch[state.bitrev[i] as usize] = Cpx {
            r: yr * state.scale,
            i: yi * state.scale,
        };
    }
    let scratch = &mut scratch[..n4];
    fft_impl(state, scratch);

    // Post-rotate, writing from both ends.
    for (i, value) in scratch.iter().enumerate() {
        let (t0, t1) = (trig[i], trig[n4 + i]);
        out[2 * stride * i] = value.i * t1 - value.r * t0;
        out[stride * (n2 - 1) - 2 * stride * i] = value.r * t1 + value.i * t0;
    }
}

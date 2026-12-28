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

    let scratch = &mut scratch[..n4];
    wmedia_dsp::opus::inverse_input(input, stride, scratch, state.bitrev, trig);
    fft_impl(state, scratch);
    let samples = &mut out[OVERLAP / 2..OVERLAP / 2 + n2];
    wmedia_dsp::opus::mdct_output::<true>(scratch, samples, 1, trig);
    wmedia_dsp::opus::overlap(out, &WINDOW);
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
    let trig = &MDCT_TWIDDLES[MAX_N - 4 * n4..];
    let scratch = &mut scratch[..n4];
    wmedia_dsp::opus::forward_input(input, scratch, state.bitrev, trig, &WINDOW, state.scale);
    fft_impl(state, scratch);
    wmedia_dsp::opus::mdct_output::<false>(scratch, out, stride, trig);
}

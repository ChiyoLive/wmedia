// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! The mixed-radix FFT under the MDCT, ported from libopus 1.6.1's celt/kiss_fft.c.
//! Copyright (c) 2003-2004 Mark Borgerding, 2005-2007 Xiph.Org Foundation, and 2008 Gregory Maxwell.

use super::tables::FFT_TWIDDLES;

pub(in crate::codec) use wmedia_dsp::opus::Complex as Cpx;

/// One FFT size's precomputed plan.
#[derive(Debug)]
pub(in crate::codec) struct FftState {
    pub nfft: usize,
    /// The forward transform's normalization, which the encoder's MDCT and tonality analysis apply.
    pub scale: f32,
    pub bitrev: &'static [i16],
}

/// The tonality analysis uses natural input order and a normalized result.
pub(in crate::codec) fn fft(state: &FftState, input: &[Cpx], output: &mut [Cpx]) {
    wmedia_dsp::opus::fft_input(output, input, state.bitrev, state.scale);
    fft_impl(state, output);
}

/// Transform the bit-reversed scratch buffer of a CELT block in place.
pub(super) fn fft_impl(state: &FftState, data: &mut [Cpx]) {
    static TABLE: wmedia_dsp::opus::FftRotations =
        wmedia_dsp::opus::FftRotations::new(&FFT_TWIDDLES);
    wmedia_dsp::opus::fft(&mut data[..state.nfft], &TABLE);
}

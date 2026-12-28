// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! The tonality analysis's small neural network, from libopus 1.6.1's src/mlp.c.
//! Copyright (c) 2008-2011 Octasic Inc. and 2012-2017 Jean-Marc Valin.

use crate::codec::celt::math::{max, min};
use wmedia_dsp::opus::gemm_accum;

/// The widest layer.
pub(super) const MAX_NEURONS: usize = 32;

/// Weights are 8-bit integers in units of 1/128.
const WEIGHTS_SCALE: f32 = 1.0 / 128.0;

/// A fully connected layer.
pub(super) struct Dense {
    pub bias: &'static [i8],
    /// `inputs` rows of `neurons` weights.
    pub input_weights: &'static [i8],
    pub inputs: usize,
    pub neurons: usize,
    /// A sigmoid activation rather than tanh.
    pub sigmoid: bool,
}

/// A gated recurrent unit layer.
pub(super) struct Gru {
    /// The update gate's, reset gate's, and output's biases, in that order.
    pub bias: &'static [i8],
    /// `inputs` rows of `3 * neurons` weights, interleaved as the biases are.
    pub input_weights: &'static [i8],
    /// `neurons` rows of `3 * neurons` weights.
    pub recurrent_weights: &'static [i8],
    pub inputs: usize,
    pub neurons: usize,
}

/// A rational approximation of tanh, clamped to [-1, 1].
#[expect(clippy::excessive_precision, reason = "libopus's literals")]
fn tansig(x: f32) -> f32 {
    const N0: f32 = 952.528_015_14;
    const N1: f32 = 96.392_356_87;
    const N2: f32 = 0.608_630_42;
    const D0: f32 = 952.723_999_02;
    const D1: f32 = 413.368_011_47;
    const D2: f32 = 11.886_009_22;
    let x2 = x * x;
    let num = (N2 * x2 + N1) * x2 + N0;
    let den = (D2 * x2 + D1) * x2 + D0;
    let num = num * x / den;
    max(-1.0, min(1.0, num))
}

fn sigmoid(x: f32) -> f32 {
    0.5 + 0.5 * tansig(0.5 * x)
}

impl Dense {
    /// Evaluate the layer on `input`, writing `neurons` values to `output`.
    pub fn compute(&self, output: &mut [f32], input: &[f32]) {
        let n = self.neurons;
        let output = &mut output[..n];
        for (out, &bias) in output.iter_mut().zip(self.bias) {
            *out = f32::from(bias);
        }
        gemm_accum(output, self.input_weights, n, &input[..self.inputs]);
        wmedia_dsp::audio::scale(output, WEIGHTS_SCALE);
        let activation = if self.sigmoid { sigmoid } else { tansig };
        for out in output.iter_mut() {
            *out = activation(*out);
        }
    }
}

impl Gru {
    /// Advance the `neurons` values of `state` by one step on `input`.
    pub fn compute(&self, state: &mut [f32], input: &[f32]) {
        let n = self.neurons;
        let stride = 3 * n;
        let input = &input[..self.inputs];
        let state = &mut state[..n];
        let gate = |offset: usize, recurrent: &[f32], out: &mut [f32; MAX_NEURONS]| {
            for (out, &bias) in out.iter_mut().zip(&self.bias[offset..offset + n]) {
                *out = f32::from(bias);
            }
            gemm_accum(&mut out[..n], &self.input_weights[offset..], stride, input);
            gemm_accum(
                &mut out[..n],
                &self.recurrent_weights[offset..],
                stride,
                recurrent,
            );
        };

        let mut z = [0.0f32; MAX_NEURONS];
        gate(0, state, &mut z);
        for z in &mut z[..n] {
            *z = sigmoid(WEIGHTS_SCALE * *z);
        }

        let mut r = [0.0f32; MAX_NEURONS];
        gate(n, state, &mut r);
        for r in &mut r[..n] {
            *r = sigmoid(WEIGHTS_SCALE * *r);
        }

        let mut tmp = [0.0f32; MAX_NEURONS];
        tmp[..n].copy_from_slice(state);
        wmedia_dsp::audio::multiply(&mut tmp[..n], &r[..n]);
        let mut h = [0.0f32; MAX_NEURONS];
        gate(2 * n, &tmp[..n], &mut h);
        for ((s, &z), &h) in state.iter_mut().zip(&z).zip(&h) {
            *s = z * *s + (1.0 - z) * tansig(WEIGHTS_SCALE * h);
        }
    }
}

#[cfg(test)]
mod test;

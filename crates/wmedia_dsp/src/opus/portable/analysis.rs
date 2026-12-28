// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Arithmetic for Opus tonality analysis, from src/analysis.c, src/opus_encoder.c
//! and src/mlp.c. Copyright (c) 2011 Xiph.Org Foundation, 2010-2011 Skype
//! Limited, 2008-2011 Octasic Inc. and 2012-2017 Jean-Marc Valin.
use super::{super::Complex, fft::Four};
use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, f32x8 as W, i8x16, prelude::*};

/// Mix selected channels of interleaved PCM at CELT scale. Add the
/// extra channels in order, clip to ±65536 and replace NaN with zero.
/// When mixing two channels, halve the result after clipping.
#[inline]
pub fn analysis_mix(
    out: &mut [f32],
    pcm: &[f32],
    channels: usize,
    first: usize,
    extra: std::ops::Range<usize>,
    scale: f32,
) {
    assert!(first < channels && extra.end <= channels && out.len() <= pcm.len() / channels);
    let s = baseline();
    let gain = if extra.len() == 1 { 0.5 } else { 1.0 };
    let (groups, tail) = out.as_chunks_mut::<4>();
    for (i, dst) in groups.iter_mut().enumerate() {
        let data = &pcm[4 * i * channels..];
        let x = if channels == 2 && first == 0 && extra == (1..2) {
            let (l, r) = V::from_slice(s, &data[..4]).deinterleave(V::from_slice(s, &data[4..8]));
            l * scale + r * scale
        } else if channels == 1 && extra.is_empty() {
            V::from_slice(s, &data[..4]) * scale
        } else {
            let pick = |c| V::from_fn(s, |j| data[j * channels + c]) * scale;
            extra.clone().fold(pick(first), |sum, c| sum + pick(c))
        };
        (x.simd_eq(x)
            .select(x.clamp(-65536., 65536.), V::splat(s, 0.))
            * gain)
            .store_slice(dst);
    }
    for (k, dst) in tail.iter_mut().enumerate() {
        let data = &pcm[(4 * groups.len() + k) * channels..];
        let x = extra
            .clone()
            .fold(data[first] * scale, |sum, c| sum + data[c] * scale);
        *dst = if x.is_nan() {
            0.
        } else {
            x.clamp(-65536., 65536.) * gain
        };
    }
}

/// Form the two overlapping real windows of the 480-point complex FFT.
/// The second starts 240 samples later. Both use the same symmetric slope.
pub fn analysis_window(out: &mut [Complex; 480], pcm: &[f32], slope: &[f32; 240]) {
    let pcm = &pcm[..720];
    let s = baseline();
    for (j, w) in slope.as_chunks::<4>().0.iter().enumerate() {
        let w = V::from_slice(s, w);
        let mut write = |i: usize, gain| {
            let read = |at: usize| gain * V::from_slice(s, &pcm[at..at + 4]);
            Four {
                r: read(i),
                i: read(i + 240),
            }
            .write(&mut out[i..i + 4]);
        };
        write(4 * j, w);
        write(476 - 4 * j, w.reverse());
    }
}

/// Projection from the first sixteen log energies to eight cepstral
/// coefficients. Use the same basis at half amplitude for the sum of
/// the high and low envelopes. Each coefficient accumulates in band order.
pub struct AnalysisDct([[f32; 8]; 16]);

impl AnalysisDct {
    /// Pack the eight rows by input band once, at compile time.
    pub const fn new(rows: &[f32; 128]) -> Self {
        let mut columns = [[0.; 8]; 16];
        let mut i = 0;
        while i < 128 {
            columns[i % 16][i / 16] = rows[i];
            i += 1;
        }
        Self(columns)
    }
    /// Return the log-energy and envelope projections in that order.
    pub fn project(&self, log: &[f32], high: &[f32], low: &[f32]) -> ([f32; 8], [f32; 8]) {
        let (log, high, low) = (&log[..16], &high[..16], &low[..16]);
        let s = baseline();
        let mut energy = W::splat(s, 0.);
        let mut envelope = energy;
        for (i, col) in self.0.iter().enumerate() {
            let w = W::from_slice(s, col);
            energy += w * log[i];
            envelope += (w * 0.5) * (high[i] + low[i]);
        }
        (energy.to_array(), envelope.to_array())
    }
}

/// Add an input-weight product to each neuron. Weights for an input
/// form one row with a stride in bytes. The final row needs no padding.
/// Each output accumulates in input order with separate multiply and add.
#[inline]
pub fn gemm_accum(out: &mut [f32], weights: &[i8], stride: usize, input: &[f32]) {
    if out.is_empty() || input.is_empty() {
        return;
    }
    assert!(
        stride >= out.len()
            && weights.len() >= out.len()
            && (weights.len() - out.len()) / stride >= input.len() - 1
    );
    // Keep every accumulator of a dense layer or a GRU gate live
    // across all inputs. A final partial vector has at most three outputs.
    let (blocks, tail) = out.as_chunks_mut::<4>();
    match blocks.len() {
        8 => neurons::<8>(blocks, weights, stride, input),
        6 => neurons::<6>(blocks, weights, stride, input),
        _ => {
            for (i, block) in blocks.iter_mut().enumerate() {
                neurons::<1>(
                    std::slice::from_mut(block),
                    &weights[i * 4..],
                    stride,
                    input,
                );
            }
        }
    }
    // The output layer has two neurons. Read both weights for each
    // input together, just as for the complete vectors above.
    if !tail.is_empty() {
        for (&v, row) in input.iter().zip(weights.chunks(stride)) {
            for (dst, &w) in tail.iter_mut().zip(&row[4 * blocks.len()..]) {
                *dst += f32::from(w) * v;
            }
        }
    }
}

#[inline]
fn neurons<const N: usize>(out: &mut [[f32; 4]], weights: &[i8], stride: usize, input: &[f32]) {
    let s = baseline();
    let mut sums = std::array::from_fn::<_, N, _>(|i| V::from_slice(s, &out[i]));
    for (i, &v) in input.iter().enumerate() {
        let row = &weights[i * stride..][..4 * N];
        // Widen eight adjacent signed weights together. The last
        // row may end exactly at the last neuron of this gate.
        let (pairs, rest) = sums.as_chunks_mut::<2>();
        let (packed, tail) = row.as_chunks::<8>();
        for ([lo, hi], chunk) in pairs.iter_mut().zip(packed) {
            let mut bytes = [0; 16];
            bytes[..8].copy_from_slice(chunk);
            let (a, b) = i8x16::load_array(s, bytes).widen().0.widen();
            *lo += V::float_from(a) * v;
            *hi += V::float_from(b) * v;
        }
        if let [sum] = rest {
            *sum += V::from_fn(s, |i| f32::from(tail[i])) * v;
        }
    }
    for (dst, value) in out.iter_mut().zip(sums) {
        value.store_slice(dst);
    }
}

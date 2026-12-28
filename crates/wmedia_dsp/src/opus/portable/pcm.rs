// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! CELT input filtering and mode transitions from celt/celt_encoder.c,
//! src/opus_encoder.c and src/opus_decoder.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2011 Xiph.Org Foundation,
//! 2008 Gregory Maxwell and Skype Limited.
use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, prelude::*};

/// Return left energy, cross product and right energy for interleaved
/// stereo. The Opus stereo-width estimator sums four frames at a time,
/// in sample order, and ignores a final incomplete group.
#[inline]
pub fn stereo_moments(pcm: &[f32]) -> [f32; 3] {
    let s = baseline();
    let mut sums = [0.; 3];
    for group in pcm.as_chunks::<8>().0 {
        let (x, y) = V::from_slice(s, &group[..4]).deinterleave(V::from_slice(s, &group[4..]));
        for (sum, v) in sums.iter_mut().zip([x * x, x * y, y * y]) {
            let [a, b, c, d] = v.to_array();
            *sum += ((a + b) + c) + d;
        }
    }
    sums
}

/// Peak used by CELT silence detection. An unordered value resets both
/// extrema in the codec comparison, so only samples after the last NaN count.
#[inline]
pub fn max_abs(x: &[f32]) -> f32 {
    let s = baseline();
    let (groups, tail) = x.as_chunks::<4>();
    let mut peak = V::splat(s, 0.);
    let mut rest = 0f32;
    for chunk in groups {
        let v = V::from_slice(s, chunk);
        if v.simd_eq(v).all_true() {
            peak = peak.max(v.abs());
        } else {
            peak = V::splat(s, 0.);
            rest = chunk
                .iter()
                .rev()
                .take_while(|a| !a.is_nan())
                .fold(0f32, |m, x| m.max(x.abs()));
        }
    }
    let mut value = peak.reduce_max().max(rest);
    for a in tail {
        value = if a.is_nan() { 0. } else { value.max(a.abs()) };
    }
    if value == 0. {
        -x.last().copied().unwrap_or(0.)
    } else {
        value
    }
}

/// Parameters for the forward CELT input filter. The codec supplies the
/// signal scale and the prediction coefficient together with its clip policy.
#[derive(Clone, Copy)]
pub struct Preemphasis {
    /// Gain from normalized PCM to CELT units.
    pub scale: f32,
    /// Coefficient applied to the preceding scaled input.
    pub coefficient: f32,
    /// Limit scaled samples to ±65536 before filtering.
    pub clip: bool,
}

impl Preemphasis {
    /// Read one interleaved channel, starting at its first sample. Insert
    /// zeros when upsampling. Memory holds the prediction for the next call.
    pub fn apply(
        self,
        pcm: &[f32],
        out: &mut [f32],
        stride: usize,
        upsample: usize,
        memory: &mut f32,
    ) {
        assert!(stride > 0 && upsample > 0 && out.len().is_multiple_of(upsample));
        let s = baseline();
        let mut prev = V::splat(s, *memory);
        let (groups, tail) = out.as_chunks_mut::<4>();
        for (k, dst) in groups.iter_mut().enumerate() {
            let at = 4 * k;
            let raw = if upsample == 1 {
                V::from_fn(s, |i| pcm[(at + i) * stride])
            } else {
                V::from_fn(s, |i| {
                    if (at + i).is_multiple_of(upsample) {
                        pcm[(at + i) / upsample * stride]
                    } else {
                        0.
                    }
                })
            };
            let mut x = raw * self.scale;
            if self.clip {
                x = x.simd_eq(x).select(x.clamp(-65536., 65536.), x);
            }
            let next = x * self.coefficient;
            (x - prev.slide::<3>(next)).store_slice(dst);
            prev = next;
        }
        *memory = prev[3];
        for (i, dst) in tail.iter_mut().enumerate() {
            let i = 4 * groups.len() + i;
            let mut x = if i.is_multiple_of(upsample) {
                pcm[i / upsample * stride] * self.scale
            } else {
                0.
            };
            if self.clip {
                x = x.clamp(-65536., 65536.);
            }
            *dst = x - *memory;
            *memory = self.coefficient * x;
        }
    }
}

/// A 2.5 ms transition sampled at the rate of the Opus frame.
pub struct Fade<'a> {
    window: &'a [f32; 120],
    step: usize,
}

impl<'a> Fade<'a> {
    /// Use every `step`th entry of the 48 kHz CELT window.
    pub fn new(window: &'a [f32; 120], step: usize) -> Self {
        assert!(step > 0 && 120usize.is_multiple_of(step));
        Self { window, step }
    }

    #[inline(always)]
    fn weights<S: Simd>(&self, s: S, i: usize, channels: usize) -> V<S> {
        let w = V::from_fn(s, |k| self.window[(i + k) / channels * self.step]);
        w * w
    }

    /// Crossfade interleaved mono or stereo samples over at most one window.
    pub fn blend(&self, pcm: &mut [f32], other: &[f32], channels: usize, toward_other: bool) {
        assert!(matches!(channels, 1 | 2));
        let n = pcm.len().min(other.len()) / channels * channels;
        assert!(n <= channels * (120 / self.step));
        let s = baseline();
        let (groups, tail) = pcm[..n].as_chunks_mut::<4>();
        for (k, x) in groups.iter_mut().enumerate() {
            let i = k * 4;
            let w = self.weights(s, i, channels);
            let a = V::from_slice(s, x);
            let b = V::from_slice(s, &other[i..][..4]);
            let (from, to) = if toward_other { (a, b) } else { (b, a) };
            (w * to + (V::splat(s, 1.) - w) * from).store_slice(x);
        }
        for (i, x) in tail.iter_mut().enumerate() {
            let i = 4 * groups.len() + i;
            let w = self.window[i / channels * self.step];
            let w = w * w;
            let (from, to) = if toward_other {
                (*x, other[i])
            } else {
                (other[i], *x)
            };
            *x = w * to + (1. - w) * from;
        }
    }

    /// Fade the overall gain and keep the final gain past the overlap.
    pub fn gain(&self, pcm: &mut [f32], channels: usize, from: f32, to: f32) {
        assert!(matches!(channels, 1 | 2));
        let n = pcm.len().min(channels * (120 / self.step));
        let (fade, steady) = pcm.split_at_mut(n);
        let s = baseline();
        let (groups, tail) = fade.as_chunks_mut::<4>();
        for (i, x) in groups.iter_mut().enumerate() {
            let w = self.weights(s, 4 * i, channels);
            let gain = w * to + (V::splat(s, 1.) - w) * from;
            (V::from_slice(s, x) * gain).store_slice(x);
        }
        for (i, x) in tail.iter_mut().enumerate() {
            let w = self.window[(4 * groups.len() + i) / channels * self.step];
            let w = w * w;
            *x *= w * to + (1. - w) * from;
        }
        crate::audio::scale(steady, to);
    }

    /// Narrow an interleaved stereo image while preserving its center.
    pub fn stereo(&self, pcm: &mut [f32], from: f32, to: f32) {
        let s = baseline();
        let (from, to) = (1. - from, 1. - to);
        let (groups, tail) = pcm.as_chunks_mut::<8>();
        for (i, x) in groups.iter_mut().enumerate() {
            let gain = if 4 * i >= 120 / self.step {
                V::splat(s, to)
            } else {
                let w = V::from_fn(s, |k| {
                    self.window
                        .get((4 * i + k) * self.step)
                        .copied()
                        .unwrap_or(1.)
                });
                let w = w * w;
                w * to + (V::splat(s, 1.) - w) * from
            };
            let (l, r) = V::from_slice(s, &x[..4]).deinterleave(V::from_slice(s, &x[4..]));
            let diff = gain * ((l - r) * 0.5);
            let (a, b) = (l - diff).interleave(r + diff);
            a.store_slice(&mut x[..4]);
            b.store_slice(&mut x[4..]);
        }
        for (i, [a, b]) in tail.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let g = match self.window.get((4 * groups.len() + i) * self.step) {
                Some(&w) => w * w * to + (1. - w * w) * from,
                None => to,
            };
            let diff = g * (0.5 * (*a - *b));
            *a -= diff;
            *b += diff;
        }
    }
}

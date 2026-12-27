//! Band layout and masking thresholds.
//!
//! The Bark mapping, spreading slopes, threshold in quiet and pre-echo
//! limit started from libxaac `encoder/ixheaace_psy_configuration.c` and
//! `ixheaace_psy_utils.c`. The upward slope and the threshold in quiet were
//! retuned with the ear model of the benchmark.
use crate::aac::tables::{LONG_WIDTHS, SHORT_WIDTHS};

/// Largest number of bands in one frame: 49 long, or 14 in each of 8 groups.
pub const MAX_BANDS: usize = 112;

const fn offsets<const N: usize, const M: usize>(widths: &[u16; N]) -> [u16; M] {
    let mut out = [0; M];
    let mut i = 0;
    while i < N {
        out[i + 1] = out[i] + widths[i];
        i += 1;
    }
    out
}
/// First line of each long band, and 1024.
pub static LONG: [u16; 50] = offsets(&LONG_WIDTHS);
/// First line of each short band, and 128.
pub static SHORT: [u16; 15] = offsets(&SHORT_WIDTHS);
const _: () = assert!(LONG[49] == 1024 && SHORT[14] == 128);

fn bark(f: f32) -> f32 {
    13.3 * (0.00076 * f).atan() + 3.5 * (f / 7500.).powi(2).atan()
}

/// Thresholds for one transform length.
pub struct Model {
    /// Band borders in lines.
    pub offsets: &'static [u16],
    /// Bands below the encoder's bandwidth.
    pub bands: usize,
    /// First line that is always zero.
    pub lines: usize,
    quiet: Vec<f32>,
    up: Vec<f32>,
    down: Vec<f32>,
}

impl Model {
    pub fn new(rate: u32, short: bool, bandwidth: u32) -> Self {
        let offsets: &'static [u16] = if short { &SHORT } else { &LONG };
        let length = u32::from(offsets[offsets.len() - 1]);
        let limit = (bandwidth * 2 * length).div_ceil(rate).min(length);
        // Whole bands, because the decoder filters whole bands too.
        let bands = offsets.partition_point(|&o| u32::from(o) < limit);
        let lines = offsets[bands].into();
        let edge = |i: usize| bark(f32::from(offsets[i]) * rate as f32 / (2 * length) as f32);
        let centre: Vec<f32> = (0..bands).map(|b| (edge(b) + edge(b + 1)) / 2.).collect();
        // Decibels relative to the most sensitive region, per Bark.
        let quiet_db = |z: f32| match z as usize {
            0 => 4.5,
            1 => 3.,
            2 => 2.,
            3 => 0.5,
            4..20 => 0.,
            20 => 1.,
            21 => 1.5,
            22 => 3.,
            23 => 6.,
            _ => 9.,
        };
        // The playback level is unknown, so stay well below the threshold in
        // quiet for full scale at 96 dB SPL. A short window holds 1/64 of the
        // energy of a long one.
        let floor = if short { 80. } else { 5120. };
        let step = |b: usize| centre[b] - centre[b - 1];
        Self {
            offsets,
            bands,
            lines,
            quiet: centre
                .iter()
                .map(|&z| floor * 10f32.powf(quiet_db(z) / 10.))
                .collect(),
            up: (0..bands)
                .map(|b| if b == 0 { 0. } else { 10f32.powf(-step(b)) })
                .collect(),
            down: (0..bands)
                .map(|b| {
                    if b == 0 {
                        0.
                    } else {
                        10f32.powf(-3. * step(b))
                    }
                })
                .collect(),
        }
    }

    /// Band energies of one spectrum.
    pub fn energies(&self, spec: &[f32], out: &mut [f32]) {
        for (b, e) in out[..self.bands].iter_mut().enumerate() {
            *e = energy(&spec[self.offsets[b].into()..self.offsets[b + 1].into()]);
        }
    }

    /// Noise energy that stays inaudible in each band.
    pub fn thresholds(&self, energy: &[f32], out: &mut [f32]) {
        let out = &mut out[..self.bands];
        for (t, e) in out.iter_mut().zip(energy) {
            // 29 dB below the band itself.
            *t = e * 0.001258925;
        }
        for b in 1..out.len() {
            out[b] = out[b].max(out[b - 1] * self.up[b]);
        }
        for b in (1..out.len()).rev() {
            out[b - 1] = out[b - 1].max(out[b] * self.down[b]);
        }
        for (t, q) in out.iter_mut().zip(&self.quiet) {
            *t = t.max(*q);
        }
    }
}

/// Hold back a threshold that rises faster than the ear can follow, since
/// quantization noise also covers the time before the rise.
pub fn limit_pre_echo(thresholds: &mut [f32], previous: &mut [f32]) {
    for (t, p) in thresholds.iter_mut().zip(previous) {
        let now = *t;
        *t = now.min(2. * *p).max(0.03 * now);
        *p = now;
    }
}

/// Sum of squares.
pub fn energy(x: &[f32]) -> f32 {
    let mut sum = [0f32; 4];
    for v in x.as_chunks::<4>().0 {
        for (s, v) in sum.iter_mut().zip(v) {
            *s += v * v;
        }
    }
    sum.iter().sum()
}

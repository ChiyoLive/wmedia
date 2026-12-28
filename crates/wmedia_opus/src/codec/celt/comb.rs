// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! The pitch comb filter the encoder's prefilter and the decoder's postfilter share, from
//! libopus's celt/celt.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2010 Xiph.Org Foundation, and 2008 Gregory Maxwell.

use super::{COMBFILTER_MINPERIOD, OVERLAP};

/// The pitch filter's parameters for one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Filter {
    pub period: usize,
    pub gain: f32,
    pub tapset: usize,
}

/// The comb filter's taps for each tapset.
const COMB_GAINS: [[f32; 3]; 3] = [
    [0.306_640_63, 0.217_041_02, 0.129_638_67],
    [0.463_867_2, 0.268_066_4, 0.0],
    [0.799_804_7, 0.100_097_656, 0.0],
];

/// Filter `n` samples of `buf` from `at` with a three-tap comb at the pitch period,
/// cross-fading from `old` to `new` over the window's overlap (none without a window).
///
/// Without `out` it filters in place, so later taps read already filtered samples, as
/// libopus's in-place call does; with it, the result goes there and `buf` is unchanged.
pub(super) fn comb_filter(
    buf: &mut [f32],
    at: usize,
    mut out: Option<&mut [f32]>,
    n: usize,
    old: Filter,
    new: Filter,
    window: Option<&[f32; OVERLAP]>,
) {
    let t0 = old.period.max(COMBFILTER_MINPERIOD);
    let t1 = new.period.max(COMBFILTER_MINPERIOD);
    let bypass = old.gain == 0. && new.gain == 0.;
    let unchanged = old.gain == new.gain && t0 == t1 && old.tapset == new.tapset;
    let fade = match window {
        Some(w) if !bypass && !unchanged => &w[..],
        _ => &[],
    };
    let active = if new.gain == 0.0 { fade.len() } else { n };
    if let Some(dst) = out.as_deref_mut() {
        dst[active..n].copy_from_slice(&buf[at + active..at + n]);
    }
    if active == 0 {
        return;
    }
    let gains = [old, new].map(|f| COMB_GAINS[f.tapset].map(|g| f.gain * g));
    wmedia_dsp::opus::comb(buf, at, out, active, [t0, t1], gains, fade);
}

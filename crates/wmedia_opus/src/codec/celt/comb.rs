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
    let in_place = out.is_none();
    let mut write = |buf: &mut [f32], i: usize, value: f32| match out.as_deref_mut() {
        Some(out) => out[i] = value,
        None => buf[at + i] = value,
    };
    if old.gain == 0.0 && new.gain == 0.0 {
        if !in_place {
            for i in 0..n {
                let value = buf[at + i];
                write(buf, i, value);
            }
        }
        return;
    }
    // A zero gain comes with a zero period, which needs to be at least 2 to read real data.
    let t0 = old.period.max(COMBFILTER_MINPERIOD);
    let t1 = new.period.max(COMBFILTER_MINPERIOD);
    let g00 = old.gain * COMB_GAINS[old.tapset][0];
    let g01 = old.gain * COMB_GAINS[old.tapset][1];
    let g02 = old.gain * COMB_GAINS[old.tapset][2];
    let g10 = new.gain * COMB_GAINS[new.tapset][0];
    let g11 = new.gain * COMB_GAINS[new.tapset][1];
    let g12 = new.gain * COMB_GAINS[new.tapset][2];
    let x = |buf: &[f32], i: usize, back: usize| buf[at + i - back];
    let mut x1 = buf[at + 1 - t1];
    let mut x2 = buf[at - t1];
    let mut x3 = buf[at - t1 - 1];
    let mut x4 = buf[at - t1 - 2];
    // An unchanged filter needs no cross-fade.
    let overlap = match window {
        Some(_) if old.gain == new.gain && t0 == t1 && old.tapset == new.tapset => 0,
        Some(_) => OVERLAP,
        None => 0,
    };
    let mut i = 0;
    if let Some(window) = window {
        while i < overlap {
            let x0 = buf[at + i + 2 - t1];
            let f = window[i] * window[i];
            let value = buf[at + i]
                + (1.0 - f) * g00 * x(buf, i, t0)
                + (1.0 - f) * g01 * (buf[at + i + 1 - t0] + x(buf, i, t0 + 1))
                + (1.0 - f) * g02 * (buf[at + i + 2 - t0] + x(buf, i, t0 + 2))
                + f * g10 * x2
                + f * g11 * (x1 + x3)
                + f * g12 * (x0 + x4);
            write(buf, i, value);
            x4 = x3;
            x3 = x2;
            x2 = x1;
            x1 = x0;
            i += 1;
        }
    }
    if new.gain == 0.0 {
        if !in_place {
            for i in overlap..n {
                let value = buf[at + i];
                write(buf, i, value);
            }
        }
        return;
    }

    // The constant filter, which rereads its history from the current position.
    let mut x4 = buf[at + i - t1 - 2];
    let mut x3 = buf[at + i - t1 - 1];
    let mut x2 = buf[at + i - t1];
    let mut x1 = buf[at + i + 1 - t1];
    while i < n {
        let x0 = buf[at + i + 2 - t1];
        let value = buf[at + i] + g10 * x2 + g11 * (x1 + x3) + g12 * (x0 + x4);
        write(buf, i, value);
        x4 = x3;
        x3 = x2;
        x2 = x1;
        x1 = x0;
        i += 1;
    }
}

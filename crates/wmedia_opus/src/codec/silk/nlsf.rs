// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Normalized line spectral frequencies: dequantization, stabilization, and conversion to
//! prediction coefficients, from silk/NLSF_unpack.c, NLSF_decode.c, NLSF_stabilize.c, and
//! NLSF2A.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::MAX_LPC_ORDER;
use super::fixed::{limit, rshift_round, rshift_round64, smlawb, smulbb};
use super::lpc;
use super::tables::*;

pub(super) const QUANT_MAX_AMPLITUDE: i32 = 4;
/// `SILK_FIX_CONST(0.1, 10)`.
pub(super) const QUANT_LEVEL_ADJUST_Q10: i32 = 102;
const MAX_STABILIZE_LOOPS: usize = 20;
const MAX_LPC_STABILIZE_ITERATIONS: u32 = 16;

/// A two-stage NLSF codebook.
pub(super) struct Codebook {
    pub vectors: usize,
    pub order: usize,
    pub quant_step_q16: i32,
    pub inv_quant_step_q6: i32,
    pub cb1_q8: &'static [u8],
    pub cb1_weights_q9: &'static [i16],
    /// The first stage's inverse CDFs, unvoiced then voiced.
    pub cb1_icdf: &'static [u8],
    pred_q8: &'static [u8],
    ec_sel: &'static [u8],
    /// The second stage's inverse CDFs, each `2 * QUANT_MAX_AMPLITUDE + 1` long.
    pub ec_icdf: &'static [u8],
    /// The second stage's rates in Q5, laid out as [`Self::ec_icdf`].
    pub ec_rates_q5: &'static [u8],
    pub delta_min_q15: &'static [i16],
}

/// The 10th-order codebook for narrowband and mediumband.
pub(super) static NB_MB: Codebook = Codebook {
    vectors: 32,
    order: 10,
    // SILK_FIX_CONST(0.18, 16).
    quant_step_q16: 11796,
    // SILK_FIX_CONST(1.0 / 0.18, 6).
    inv_quant_step_q6: 356,
    cb1_q8: &NLSF_CB1_NB_MB_Q8,
    cb1_weights_q9: &NLSF_CB1_WGHT_NB_MB_Q9,
    cb1_icdf: &NLSF_CB1_ICDF_NB_MB,
    pred_q8: &NLSF_PRED_NB_MB_Q8,
    ec_sel: &NLSF_CB2_SELECT_NB_MB,
    ec_icdf: &NLSF_CB2_ICDF_NB_MB,
    ec_rates_q5: &NLSF_CB2_BITS_NB_MB_Q5,
    delta_min_q15: &NLSF_DELTA_MIN_NB_MB_Q15,
};

/// The 16th-order codebook for wideband.
pub(super) static WB: Codebook = Codebook {
    vectors: 32,
    order: 16,
    // SILK_FIX_CONST(0.15, 16).
    quant_step_q16: 9830,
    // SILK_FIX_CONST(1.0 / 0.15, 6).
    inv_quant_step_q6: 427,
    cb1_q8: &NLSF_CB1_WB_Q8,
    cb1_weights_q9: &NLSF_CB1_WGHT_WB_Q9,
    cb1_icdf: &NLSF_CB1_ICDF_WB,
    pred_q8: &NLSF_PRED_WB_Q8,
    ec_sel: &NLSF_CB2_SELECT_WB,
    ec_icdf: &NLSF_CB2_ICDF_WB,
    ec_rates_q5: &NLSF_CB2_BITS_WB_Q5,
    delta_min_q15: &NLSF_DELTA_MIN_WB_Q15,
};

impl Codebook {
    /// The offset of each coefficient's second-stage inverse CDF in [`Self::ec_icdf`], and its
    /// backward predictor, for first-stage vector `index`.
    pub fn unpack(&self, index: usize) -> ([usize; MAX_LPC_ORDER], [u8; MAX_LPC_ORDER]) {
        let mut ec_ix = [0; MAX_LPC_ORDER];
        let mut pred_q8 = [0; MAX_LPC_ORDER];
        let selectors = &self.ec_sel[index * self.order / 2..];
        for (i, &entry) in (0..self.order).step_by(2).zip(selectors) {
            let stride = (2 * QUANT_MAX_AMPLITUDE + 1) as usize;
            ec_ix[i] = usize::from((entry >> 1) & 7) * stride;
            pred_q8[i] = self.pred_q8[i + usize::from(entry & 1) * (self.order - 1)];
            ec_ix[i + 1] = usize::from((entry >> 5) & 7) * stride;
            pred_q8[i + 1] = self.pred_q8[i + usize::from((entry >> 4) & 1) * (self.order - 1) + 1];
        }
        (ec_ix, pred_q8)
    }

    /// Dequantize `indices` (the first-stage vector, then each residual) into stable NLSFs.
    pub fn decode(&self, indices: &[i8; MAX_LPC_ORDER + 1]) -> [i16; MAX_LPC_ORDER] {
        let first = usize::try_from(indices[0]).expect("first-stage indices are unsigned");
        let (_, pred_q8) = self.unpack(first);

        // Predictive residual dequantization, from the last coefficient back.
        let mut residual_q10 = [0i32; MAX_LPC_ORDER];
        let mut out_q10 = 0;
        for i in (0..self.order).rev() {
            let pred_q10 = smulbb(out_q10, pred_q8[i].into()) >> 8;
            out_q10 = i32::from(indices[i + 1]) << 10;
            if out_q10 > 0 {
                out_q10 -= QUANT_LEVEL_ADJUST_Q10;
            } else if out_q10 < 0 {
                out_q10 += QUANT_LEVEL_ADJUST_Q10;
            }
            out_q10 = smlawb(pred_q10, out_q10, self.quant_step_q16);
            residual_q10[i] = out_q10;
        }

        // Weight the residual by the inverse square root and add the first stage.
        let mut nlsf_q15 = [0; MAX_LPC_ORDER];
        let base = first * self.order;
        for i in 0..self.order {
            // The residual is stored as 16 bits before weighting.
            let residual = i32::from(residual_q10[i] as i16);
            let value = ((residual << 14) / i32::from(self.cb1_weights_q9[base + i]))
                + (i32::from(self.cb1_q8[base + i]) << 7);
            nlsf_q15[i] = value.clamp(0, 32767) as i16;
        }
        stabilize(&mut nlsf_q15[..self.order], self.delta_min_q15);
        nlsf_q15
    }
}

/// Push NLSFs at least `delta_min` apart and away from 0 and 1, sorting them.
pub(super) fn stabilize(nlsf: &mut [i16], delta_min: &[i16]) {
    let len = nlsf.len();
    let min = |i: usize| i32::from(delta_min[i]);
    for _ in 0..MAX_STABILIZE_LOOPS {
        // Find the smallest distance.
        let mut min_diff = i32::from(nlsf[0]) - min(0);
        let mut at = 0;
        for i in 1..len {
            let diff = i32::from(nlsf[i]) - (i32::from(nlsf[i - 1]) + min(i));
            if diff < min_diff {
                min_diff = diff;
                at = i;
            }
        }
        let diff = (1 << 15) - (i32::from(nlsf[len - 1]) + min(len));
        if diff < min_diff {
            min_diff = diff;
            at = len;
        }
        if min_diff >= 0 {
            return;
        }

        if at == 0 {
            nlsf[0] = delta_min[0];
        } else if at == len {
            nlsf[len - 1] = ((1 << 15) - min(len)) as i16;
        } else {
            // The range the center of the closest pair may move in.
            let min_center = (0..at).map(min).sum::<i32>() + (min(at) >> 1);
            let max_center = (1 << 15) - (at + 1..=len).map(min).sum::<i32>() - (min(at) >> 1);
            let center = limit(
                rshift_round(i32::from(nlsf[at - 1]) + i32::from(nlsf[at]), 1),
                min_center,
                max_center,
            ) as i16;
            nlsf[at - 1] = (i32::from(center) - (min(at) >> 1)) as i16;
            nlsf[at] = (i32::from(nlsf[at - 1]) + min(at)) as i16;
        }
    }

    // Fall back to a simpler, less ideal method.
    insertion_sort(nlsf);
    nlsf[0] = nlsf[0].max(delta_min[0]);
    for i in 1..len {
        let floor = (i32::from(nlsf[i - 1]) + min(i)).clamp(i16::MIN.into(), i16::MAX.into());
        nlsf[i] = i32::from(nlsf[i]).max(floor) as i16;
    }
    nlsf[len - 1] = i32::from(nlsf[len - 1]).min((1 << 15) - min(len)) as i16;
    for i in (0..len - 1).rev() {
        nlsf[i] = i32::from(nlsf[i]).min(i32::from(nlsf[i + 1]) - min(i + 1)) as i16;
    }
}

/// silk_insertion_sort_increasing_all_values_int16.
fn insertion_sort(a: &mut [i16]) {
    for i in 1..a.len() {
        let value = a[i];
        let mut j = i;
        while j > 0 && value < a[j - 1] {
            a[j] = a[j - 1];
            j -= 1;
        }
        a[j] = value;
    }
}

/// Convert NLSFs to monic whitening filter coefficients in Q12, bandwidth expanding them
/// until stable.
pub(super) fn to_lpc(nlsf: &[i16]) -> [i16; MAX_LPC_ORDER] {
    // These orderings improve find_poly's numerical accuracy.
    const ORDERING16: [usize; 16] = [0, 15, 8, 7, 4, 11, 12, 3, 2, 13, 10, 5, 6, 9, 14, 1];
    const ORDERING10: [usize; 10] = [0, 9, 6, 3, 4, 5, 8, 1, 2, 7];
    const QA: u32 = 16;

    let order = nlsf.len();
    assert!(order == 10 || order == 16, "SILK's LPC order is 10 or 16");
    let ordering: &[usize] = if order == 16 {
        &ORDERING16
    } else {
        &ORDERING10
    };

    // 2 cos(NLSF), interpolated piecewise linearly from the table.
    let mut cos_lsf_qa = [0i32; MAX_LPC_ORDER];
    for (&f, &slot) in nlsf.iter().zip(ordering) {
        let f = i32::from(f);
        let f_int = f >> (15 - 7);
        let f_frac = f - (f_int << (15 - 7));
        let cos = i32::from(LSF_COS_TAB_Q12[f_int as usize]);
        let delta = i32::from(LSF_COS_TAB_Q12[f_int as usize + 1]) - cos;
        cos_lsf_qa[slot] = rshift_round((cos << 8) + delta * f_frac, 20 - QA);
    }

    let half = order / 2;
    let p = find_poly(&cos_lsf_qa, 0, half);
    let q = find_poly(&cos_lsf_qa, 1, half);
    let mut a32_qa1 = [0i32; MAX_LPC_ORDER];
    for k in 0..half {
        let p_tmp = p[k + 1] + p[k];
        let q_tmp = q[k + 1] - q[k];
        a32_qa1[k] = -q_tmp - p_tmp;
        a32_qa1[order - k - 1] = q_tmp - p_tmp;
    }

    let mut a_q12 = [0i16; MAX_LPC_ORDER];
    lpc::fit(&mut a_q12[..order], &mut a32_qa1[..order], 12, QA + 1);
    let mut i = 0;
    while lpc::inverse_pred_gain(&a_q12[..order]) == 0 && i < MAX_LPC_STABILIZE_ITERATIONS {
        // Too close to unstable: expand the unscaled coefficients and measure again.
        lpc::bwexpander_32(&mut a32_qa1[..order], 65536 - (2 << i));
        for (a, &a32) in a_q12.iter_mut().zip(&a32_qa1[..order]) {
            *a = rshift_round(a32, QA + 1 - 12) as i16;
        }
        i += 1;
    }
    a_q12
}

/// The polynomial whose roots are the interleaved `2 cos(LSF)` values from `start`.
fn find_poly(
    cos_lsf: &[i32; MAX_LPC_ORDER],
    start: usize,
    half: usize,
) -> [i32; MAX_LPC_ORDER / 2 + 1] {
    const QA: u32 = 16;
    let c = |k: usize| cos_lsf[start + 2 * k];
    let mul = |a: i32, b: i32| rshift_round64(i64::from(a) * i64::from(b), QA) as i32;
    let mut out = [0i32; MAX_LPC_ORDER / 2 + 1];
    out[0] = 1 << QA;
    out[1] = -c(0);
    for k in 1..half {
        let f = c(k);
        out[k + 1] = (out[k - 1] << 1) - mul(f, out[k]);
        for n in (2..=k).rev() {
            out[n] += out[n - 2] - mul(f, out[n - 1]);
        }
        out[1] -= f;
    }
    out
}

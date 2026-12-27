// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! NLSF analysis and quantization, from silk/A2NLSF.c, NLSF_encode.c, NLSF_del_dec_quant.c,
//! NLSF_VQ.c, NLSF_VQ_weights_laroia.c, process_NLSFs.c, interpolate.c, and the NLSF
//! wrappers in silk/float/wrappers_FLP.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::MAX_LPC_ORDER;
use super::super::channel::{Indices, SignalType};
use super::super::fixed::{div32_varq, lin2log, rshift_round, smlabb, smlawb, smlaww, smulbb};
use super::super::lpc;
use super::super::nlsf::{self, Codebook, QUANT_LEVEL_ADJUST_Q10, QUANT_MAX_AMPLITUDE};
use super::super::tables::LSF_COS_TAB_Q12;
use super::Config;
use super::dsp::float2int;

/// Binary divisions per root in [`a2nlsf_fix`].
const BIN_DIV_STEPS_A2NLSF: i32 = 3;
/// Bandwidth expansions [`a2nlsf_fix`] tries before giving up.
const MAX_ITERATIONS_A2NLSF: i32 = 16;
const LSF_COS_TAB_SZ: usize = 128;
/// The Q domain of the Laroia weights.
const NLSF_W_Q: i32 = 2;
/// The widest residual index the trellis quantizer considers.
const QUANT_MAX_AMPLITUDE_EXT: i32 = 10;
const DEL_DEC_STATES_LOG2: u32 = 2;
const DEL_DEC_STATES: usize = 1 << DEL_DEC_STATES_LOG2;
/// The most first-stage vectors a codebook has.
const VQ_MAX_VECTORS: usize = 32;

/// `P` or `Q` in [`a2nlsf_fix`].
type Poly = [i32; MAX_LPC_ORDER / 2 + 1];

/// `silk_A2NLSF_FLP`: convert prediction coefficients `ar` to NLSFs in Q15, of the same order.
pub(super) fn a2nlsf(nlsf_q15: &mut [i16], ar: &[f32]) {
    let order = ar.len();
    let mut a_fix_q16 = [0i32; MAX_LPC_ORDER];
    for (a, &x) in a_fix_q16.iter_mut().zip(ar) {
        *a = float2int(x * 65536.0);
    }
    a2nlsf_fix(&mut nlsf_q15[..order], &mut a_fix_q16[..order]);
}

/// `silk_NLSF2A_FLP`: convert NLSFs in Q15 to prediction coefficients of the same order.
pub(super) fn nlsf2a(ar: &mut [f32], nlsf_q15: &[i16]) {
    let a_q12 = nlsf::to_lpc(nlsf_q15);
    for (a, &q) in ar[..nlsf_q15.len()].iter_mut().zip(&a_q12) {
        *a = f32::from(q) * (1.0 / 4096.0);
    }
}

/// `silk_interpolate`: `out = x0 + (x1 - x0) * ifact_q2 / 4`.
pub(super) fn interpolate(out: &mut [i16], x0: &[i16], x1: &[i16], ifact_q2: i32) {
    debug_assert!((0..=4).contains(&ifact_q2));
    for ((xi, &a), &b) in out.iter_mut().zip(x0).zip(x1) {
        *xi = (i32::from(a) + (smulbb(i32::from(b) - i32::from(a), ifact_q2) >> 2)) as i16;
    }
}

/// `silk_process_NLSFs_FLP`: limit, stabilize, and quantize `nlsf_q15` (in place, to the
/// quantized NLSFs), writing the NLSF indices and the prediction coefficients for each frame
/// half.
pub(super) fn process_nlsfs(
    config: &Config,
    indices: &mut Indices,
    speech_activity_q8: i32,
    pred_coef: &mut [[f32; MAX_LPC_ORDER]; 2],
    nlsf_q15: &mut [i16; MAX_LPC_ORDER],
    prev_nlsf_q15: &[i16; MAX_LPC_ORDER],
) {
    let order = config.predict_lpc_order;
    let ifact_q2 = i32::from(indices.nlsf_interp_q2);
    debug_assert!((0..=256).contains(&speech_activity_q8));
    debug_assert!(config.use_interpolated_nlsfs || ifact_q2 == 4);

    // NLSF_mu = 0.003 - 0.0015 * speech_activity, in SILK_FIX_CONST(0.003, 20) and
    // SILK_FIX_CONST(-0.001, 28).
    let mut mu_q20 = smlawb(3146, -268_434, speech_activity_q8);
    if config.nb_subfr == 2 {
        // 1.5 times larger for 10 ms packets.
        mu_q20 += mu_q20 >> 1;
    }

    let mut w_qw = [0i16; MAX_LPC_ORDER];
    vq_weights_laroia(&mut w_qw[..order], &nlsf_q15[..order]);

    // Weight in the first half's interpolated NLSFs too.
    let do_interpolate = config.use_interpolated_nlsfs && ifact_q2 < 4;
    let mut nlsf0_temp_q15 = [0i16; MAX_LPC_ORDER];
    if do_interpolate {
        interpolate(
            &mut nlsf0_temp_q15[..order],
            prev_nlsf_q15,
            nlsf_q15,
            ifact_q2,
        );
        let mut w0_temp_qw = [0i16; MAX_LPC_ORDER];
        vq_weights_laroia(&mut w0_temp_qw[..order], &nlsf0_temp_q15[..order]);
        let i_sqr_q15 = smulbb(ifact_q2, ifact_q2) << 11;
        for (w, &w0) in w_qw[..order].iter_mut().zip(&w0_temp_qw) {
            *w = ((i32::from(*w) >> 1) + (smulbb(w0.into(), i_sqr_q15) >> 16)) as i16;
        }
    }

    nlsf_encode(
        &mut indices.nlsf,
        &mut nlsf_q15[..order],
        config.codebook(),
        &w_qw[..order],
        mu_q20,
        config.nlsf_msvq_survivors,
        indices.signal_type,
    );

    let mut pred_coef_q12 = [[0i16; MAX_LPC_ORDER]; 2];
    pred_coef_q12[1] = nlsf::to_lpc(&nlsf_q15[..order]);
    if do_interpolate {
        interpolate(
            &mut nlsf0_temp_q15[..order],
            prev_nlsf_q15,
            nlsf_q15,
            ifact_q2,
        );
        pred_coef_q12[0] = nlsf::to_lpc(&nlsf0_temp_q15[..order]);
    } else {
        pred_coef_q12[0] = pred_coef_q12[1];
    }

    for (out, q12) in pred_coef.iter_mut().zip(&pred_coef_q12) {
        for (a, &q) in out[..order].iter_mut().zip(q12) {
            *a = f32::from(q) * (1.0 / 4096.0);
        }
    }
}

/// `silk_NLSF_encode`: quantize `nlsf_q15` (in place, to the decoded NLSFs) with weights
/// `w_q2`, returning the rate-distortion in Q25.
fn nlsf_encode(
    nlsf_indices: &mut [i8; MAX_LPC_ORDER + 1],
    nlsf_q15: &mut [i16],
    cb: &Codebook,
    w_q2: &[i16],
    mu_q20: i32,
    n_survivors: usize,
    signal_type: SignalType,
) -> i32 {
    let order = cb.order;
    debug_assert!((0..=32767).contains(&mu_q20));

    nlsf::stabilize(&mut nlsf_q15[..order], cb.delta_min_q15);

    // First stage: VQ.
    let mut err_q24 = [0i32; VQ_MAX_VECTORS];
    let err_q24 = &mut err_q24[..cb.vectors];
    vq(err_q24, &nlsf_q15[..order], cb.cb1_q8, cb.cb1_weights_q9);

    let mut temp_indices1 = [0usize; VQ_MAX_VECTORS];
    let temp_indices1 = &mut temp_indices1[..n_survivors];
    insertion_sort_increasing(err_q24, temp_indices1);

    let mut rd_q25 = [0i32; VQ_MAX_VECTORS];
    let mut temp_indices2 = [[0i8; MAX_LPC_ORDER]; VQ_MAX_VECTORS];
    let icdf = &cb.cb1_icdf[signal_type.voiced_index() * cb.vectors..];
    for (s, &ind1) in temp_indices1.iter().enumerate() {
        // The residual after the first stage.
        let cb_element = &cb.cb1_q8[ind1 * order..][..order];
        let cb_wght_q9 = &cb.cb1_weights_q9[ind1 * order..][..order];
        let mut res_q10 = [0i16; MAX_LPC_ORDER];
        let mut w_adj_q5 = [0i16; MAX_LPC_ORDER];
        for i in 0..order {
            let nlsf_tmp_q15 = i32::from(cb_element[i]) << 7;
            let w_tmp_q9 = i32::from(cb_wght_q9[i]);
            res_q10[i] = (smulbb(i32::from(nlsf_q15[i]) - nlsf_tmp_q15, w_tmp_q9) >> 14) as i16;
            w_adj_q5[i] = div32_varq(w_q2[i].into(), smulbb(w_tmp_q9, w_tmp_q9), 21) as i16;
        }

        let (ec_ix, pred_q8) = cb.unpack(ind1);
        rd_q25[s] = del_dec_quant(
            &mut temp_indices2[s][..order],
            &res_q10[..order],
            &w_adj_q5[..order],
            &pred_q8[..order],
            &ec_ix[..order],
            cb,
            mu_q20,
        );

        // Add the first stage's rate.
        let prob_q8 = if ind1 == 0 {
            256 - i32::from(icdf[0])
        } else {
            i32::from(icdf[ind1 - 1]) - i32::from(icdf[ind1])
        };
        let bits_q7 = (8 << 7) - lin2log(prob_q8);
        rd_q25[s] = smlabb(rd_q25[s], bits_q7, mu_q20 >> 2);
    }

    let mut best = [0];
    insertion_sort_increasing(&mut rd_q25[..n_survivors], &mut best);
    let best = best[0];

    nlsf_indices[0] = temp_indices1[best] as i8;
    nlsf_indices[1..=order].copy_from_slice(&temp_indices2[best][..order]);
    nlsf_q15[..order].copy_from_slice(&cb.decode(nlsf_indices)[..order]);
    rd_q25[0]
}

/// `silk_NLSF_VQ`: the weighted predictive error of `in_q15` against each first-stage vector.
fn vq(err_q24: &mut [i32], in_q15: &[i16], cb_q8: &[u8], wght_q9: &[i16]) {
    let order = in_q15.len();
    debug_assert!(order.is_multiple_of(2));
    for ((err, cb), w) in err_q24
        .iter_mut()
        .zip(cb_q8.chunks_exact(order))
        .zip(wght_q9.chunks_exact(order))
    {
        let mut sum_error_q24 = 0i32;
        let mut pred_q24 = 0i32;
        for m in (0..order).step_by(2).rev() {
            for i in [m + 1, m] {
                let diff_q15 = i32::from(in_q15[i]) - (i32::from(cb[i]) << 7);
                let diffw_q24 = smulbb(diff_q15, w[i].into());
                sum_error_q24 += (diffw_q24 - (pred_q24 >> 1)).abs();
                pred_q24 = diffw_q24;
            }
        }
        *err = sum_error_q24;
    }
}

/// `silk_NLSF_VQ_weights_laroia`: Laroia's low-complexity weights for `nlsf_q15`, in Q2.
///
/// R. Laroia, N. Phamdo and N. Farvardin, "Robust and Efficient Quantization of Speech LSP
/// Parameters Using Structured Vector Quantization", Proc. IEEE ICASSP, pp. 641-644, 1991.
fn vq_weights_laroia(w_q: &mut [i16], nlsf_q15: &[i16]) {
    let d = nlsf_q15.len();
    debug_assert!(d > 0 && d.is_multiple_of(2));
    let x = |i: usize| i32::from(nlsf_q15[i]);
    let inverse = |gap: i32| (1 << (15 + NLSF_W_Q)) / gap.max(1);
    let weight = |sum: i32| sum.min(i16::MAX.into()) as i16;

    let mut tmp1 = inverse(x(0));
    let mut tmp2 = inverse(x(1) - x(0));
    w_q[0] = weight(tmp1 + tmp2);
    for k in (1..d - 1).step_by(2) {
        tmp1 = inverse(x(k + 1) - x(k));
        w_q[k] = weight(tmp1 + tmp2);
        tmp2 = inverse(x(k + 2) - x(k + 1));
        w_q[k + 1] = weight(tmp1 + tmp2);
    }
    tmp1 = inverse((1 << 15) - x(d - 1));
    w_q[d - 1] = weight(tmp1 + tmp2);
}

/// `silk_NLSF_del_dec_quant`: trellis-quantize the residual `x_q10` into `indices`, returning
/// the rate-distortion in Q25.
fn del_dec_quant(
    indices: &mut [i8],
    x_q10: &[i16],
    w_q5: &[i16],
    pred_coef_q8: &[u8],
    ec_ix: &[usize],
    cb: &Codebook,
    mu_q20: i32,
) -> i32 {
    const EXT: i32 = QUANT_MAX_AMPLITUDE_EXT;
    const AMP: i32 = QUANT_MAX_AMPLITUDE;
    const STATES: usize = DEL_DEC_STATES;
    let order = x_q10.len();

    // The reconstruction of each index, and of the index above it.
    let mut out0_q10_table = [0i32; 2 * EXT as usize];
    let mut out1_q10_table = [0i32; 2 * EXT as usize];
    for i in -EXT..EXT {
        let mut out0_q10 = i << 10;
        let mut out1_q10 = out0_q10 + 1024;
        if i > 0 {
            out0_q10 -= QUANT_LEVEL_ADJUST_Q10;
            out1_q10 -= QUANT_LEVEL_ADJUST_Q10;
        } else if i == 0 {
            out1_q10 -= QUANT_LEVEL_ADJUST_Q10;
        } else if i == -1 {
            out0_q10 += QUANT_LEVEL_ADJUST_Q10;
        } else {
            out0_q10 += QUANT_LEVEL_ADJUST_Q10;
            out1_q10 += QUANT_LEVEL_ADJUST_Q10;
        }
        out0_q10_table[(i + EXT) as usize] = smulbb(out0_q10, cb.quant_step_q16) >> 16;
        out1_q10_table[(i + EXT) as usize] = smulbb(out1_q10, cb.quant_step_q16) >> 16;
    }

    let mut ind_sort = [0usize; STATES];
    let mut ind = [[0i8; MAX_LPC_ORDER]; STATES];
    let mut prev_out_q10 = [0i16; 2 * STATES];
    let mut rd_q25 = [0i32; 2 * STATES];
    let mut rd_min_q25 = [0i32; STATES];
    let mut rd_max_q25 = [0i32; STATES];

    let mut n_states = 1;
    for i in (0..order).rev() {
        let rates_q5 = &cb.ec_rates_q5[ec_ix[i]..];
        let rate = |index: i32| i32::from(rates_q5[index as usize]);
        let in_q10 = i32::from(x_q10[i]);
        for j in 0..n_states {
            let pred_q10 = smulbb(pred_coef_q8[i].into(), prev_out_q10[j].into()) >> 8;
            let res_q10 = in_q10 - pred_q10;
            let ind_tmp = (smulbb(cb.inv_quant_step_q6, res_q10) >> 16).clamp(-EXT, EXT - 1);
            ind[j][i] = ind_tmp as i8;

            // The outputs for ind_tmp and ind_tmp + 1.
            let out0_q10 = (out0_q10_table[(ind_tmp + EXT) as usize] + pred_q10) as i16;
            let out1_q10 = (out1_q10_table[(ind_tmp + EXT) as usize] + pred_q10) as i16;
            prev_out_q10[j] = out0_q10;
            prev_out_q10[j + n_states] = out1_q10;

            // Their rate-distortions.
            let (rate0_q5, rate1_q5) = if ind_tmp + 1 >= AMP {
                if ind_tmp + 1 == AMP {
                    (rate(ind_tmp + AMP), 280)
                } else {
                    let rate0_q5 = smlabb(280 - 43 * AMP, 43, ind_tmp);
                    (rate0_q5, rate0_q5 + 43)
                }
            } else if ind_tmp <= -AMP {
                if ind_tmp == -AMP {
                    (280, rate(ind_tmp + 1 + AMP))
                } else {
                    let rate0_q5 = smlabb(280 - 43 * AMP, -43, ind_tmp);
                    (rate0_q5, rate0_q5 - 43)
                }
            } else {
                (rate(ind_tmp + AMP), rate(ind_tmp + 1 + AMP))
            };
            let rd_tmp_q25 = rd_q25[j];
            let w = i32::from(w_q5[i]);
            let diff_q10 = in_q10 - i32::from(out0_q10);
            rd_q25[j] = smlabb(
                rd_tmp_q25 + smulbb(diff_q10, diff_q10) * w,
                mu_q20,
                rate0_q5,
            );
            let diff_q10 = in_q10 - i32::from(out1_q10);
            rd_q25[j + n_states] = smlabb(
                rd_tmp_q25 + smulbb(diff_q10, diff_q10) * w,
                mu_q20,
                rate1_q5,
            );
        }

        if n_states <= STATES / 2 {
            // Double the number of states and copy.
            for j in 0..n_states {
                ind[j + n_states][i] = ind[j][i] + 1;
            }
            n_states <<= 1;
            for j in n_states..STATES {
                ind[j][i] = ind[j - n_states][i];
            }
        } else {
            // Sort the lower and upper halves of rd_q25 pairwise.
            for j in 0..STATES {
                if rd_q25[j] > rd_q25[j + STATES] {
                    rd_max_q25[j] = rd_q25[j];
                    rd_min_q25[j] = rd_q25[j + STATES];
                    rd_q25[j] = rd_min_q25[j];
                    rd_q25[j + STATES] = rd_max_q25[j];
                    prev_out_q10.swap(j, j + STATES);
                    ind_sort[j] = j + STATES;
                } else {
                    rd_min_q25[j] = rd_q25[j];
                    rd_max_q25[j] = rd_q25[j + STATES];
                    ind_sort[j] = j;
                }
            }
            // Replace the winning half's worst with the losing half's best while that improves
            // it, leaving ind_sort with the winning states.
            loop {
                let mut min_max_q25 = i32::MAX;
                let mut max_min_q25 = 0;
                let mut ind_min_max = 0;
                let mut ind_max_min = 0;
                for j in 0..STATES {
                    if min_max_q25 > rd_max_q25[j] {
                        min_max_q25 = rd_max_q25[j];
                        ind_min_max = j;
                    }
                    if max_min_q25 < rd_min_q25[j] {
                        max_min_q25 = rd_min_q25[j];
                        ind_max_min = j;
                    }
                }
                if min_max_q25 >= max_min_q25 {
                    break;
                }
                ind_sort[ind_max_min] = ind_sort[ind_min_max] ^ STATES;
                rd_q25[ind_max_min] = rd_q25[ind_min_max + STATES];
                prev_out_q10[ind_max_min] = prev_out_q10[ind_min_max + STATES];
                rd_min_q25[ind_max_min] = 0;
                rd_max_q25[ind_min_max] = i32::MAX;
                ind[ind_max_min] = ind[ind_min_max];
            }
            // Increment the index of states from the upper half.
            for j in 0..STATES {
                ind[j][i] += (ind_sort[j] >> DEL_DEC_STATES_LOG2) as i8;
            }
        }
    }

    // Pick the winner.
    let mut ind_tmp = 0;
    let mut min_q25 = i32::MAX;
    for (j, &rd) in rd_q25.iter().enumerate() {
        if min_q25 > rd {
            min_q25 = rd;
            ind_tmp = j;
        }
    }
    indices[..order].copy_from_slice(&ind[ind_tmp & (STATES - 1)][..order]);
    indices[0] += (ind_tmp >> DEL_DEC_STATES_LOG2) as i8;
    debug_assert!(
        indices[..order]
            .iter()
            .all(|&i| (-EXT..=EXT).contains(&i32::from(i)))
    );
    debug_assert!(min_q25 >= 0);
    min_q25
}

/// `silk_insertion_sort_increasing`: sort the `idx.len()` smallest values of `a` into its
/// front, increasing, writing their original positions to `idx`.
fn insertion_sort_increasing(a: &mut [i32], idx: &mut [usize]) {
    let k = idx.len();
    debug_assert!(k > 0 && k <= a.len());
    for (i, slot) in idx.iter_mut().enumerate() {
        *slot = i;
    }
    for i in 1..k {
        let value = a[i];
        let mut j = i;
        while j > 0 && value < a[j - 1] {
            a[j] = a[j - 1];
            idx[j] = idx[j - 1];
            j -= 1;
        }
        a[j] = value;
        idx[j] = i;
    }
    // Past the first k, only keep the k smallest sorted.
    for i in k..a.len() {
        let value = a[i];
        if value < a[k - 1] {
            let mut j = k - 1;
            while j > 0 && value < a[j - 1] {
                a[j] = a[j - 1];
                idx[j] = idx[j - 1];
                j -= 1;
            }
            a[j] = value;
            idx[j] = i;
        }
    }
}

/// `silk_A2NLSF`: convert monic whitening filter coefficients in Q16 to NLSFs in Q15, bandwidth
/// expanding `a_q16` in place until all roots are found.
fn a2nlsf_fix(nlsf: &mut [i16], a_q16: &mut [i32]) {
    let d = a_q16.len();
    let dd = d >> 1;
    let tab = |k: usize| i32::from(LSF_COS_TAB_Q12[k]);
    let mut pq: [Poly; 2] = [[0; MAX_LPC_ORDER / 2 + 1]; 2];
    a2nlsf_init(a_q16, &mut pq, dd);

    // Find roots, alternating between P and Q.
    let mut p = 0;
    let mut xlo = tab(0);
    let mut ylo = a2nlsf_eval_poly(&pq[p], xlo, dd);
    let mut root_ix = if ylo < 0 {
        // The first NLSF is zero; move on to the next.
        nlsf[0] = 0;
        p = 1;
        ylo = a2nlsf_eval_poly(&pq[p], xlo, dd);
        1
    } else {
        0
    };
    let mut k = 1;
    let mut i = 0;
    let mut thr = 0;
    loop {
        let mut xhi = tab(k);
        let mut yhi = a2nlsf_eval_poly(&pq[p], xhi, dd);

        if (ylo <= 0 && yhi >= thr) || (ylo >= 0 && yhi <= -thr) {
            // A root at the very end of this interval leaves the next root for the next interval.
            thr = i32::from(yhi == 0);
            // Binary division.
            let mut ffrac = -256;
            for m in 0..BIN_DIV_STEPS_A2NLSF {
                let xmid = rshift_round(xlo + xhi, 1);
                let ymid = a2nlsf_eval_poly(&pq[p], xmid, dd);
                if (ylo <= 0 && ymid >= 0) || (ylo >= 0 && ymid <= 0) {
                    xhi = xmid;
                    yhi = ymid;
                } else {
                    xlo = xmid;
                    ylo = ymid;
                    ffrac += 128 >> m;
                }
            }

            // Interpolate.
            if ylo.abs() < 65536 {
                let den = ylo - yhi;
                let nom = (ylo << (8 - BIN_DIV_STEPS_A2NLSF)) + (den >> 1);
                if den != 0 {
                    ffrac += nom / den;
                }
            } else {
                // abs(ylo - yhi) >= abs(ylo) >= 65536, so this cannot divide by zero.
                ffrac += ylo / ((ylo - yhi) >> (8 - BIN_DIV_STEPS_A2NLSF));
            }
            nlsf[root_ix] = (((k as i32) << 8) + ffrac).min(i16::MAX.into()) as i16;
            debug_assert!(nlsf[root_ix] >= 0);

            root_ix += 1;
            if root_ix >= d {
                return;
            }
            p = root_ix & 1;
            xlo = tab(k - 1);
            ylo = (1 - (root_ix as i32 & 2)) << 12;
        } else {
            k += 1;
            xlo = xhi;
            ylo = yhi;
            thr = 0;

            if k > LSF_COS_TAB_SZ {
                i += 1;
                if i > MAX_ITERATIONS_A2NLSF {
                    // Give up with a white spectrum.
                    nlsf[0] = ((1 << 15) / (d as i32 + 1)) as i16;
                    for k in 1..d {
                        nlsf[k] = (i32::from(nlsf[k - 1]) + i32::from(nlsf[0])) as i16;
                    }
                    return;
                }

                // Bandwidth expand progressively more and start over.
                lpc::bwexpander_32(a_q16, 65536 - (1 << i));
                a2nlsf_init(a_q16, &mut pq, dd);
                p = 0;
                xlo = tab(0);
                ylo = a2nlsf_eval_poly(&pq[p], xlo, dd);
                root_ix = if ylo < 0 {
                    nlsf[0] = 0;
                    p = 1;
                    ylo = a2nlsf_eval_poly(&pq[p], xlo, dd);
                    1
                } else {
                    0
                };
                k = 1;
            }
        }
    }
}

/// `silk_A2NLSF_init`: the even and odd polynomials of `a_q16`, with their trivial roots
/// divided out, as polynomials in `cos(f)`.
fn a2nlsf_init(a_q16: &[i32], pq: &mut [Poly; 2], dd: usize) {
    let [p, q] = pq;
    p[dd] = 1 << 16;
    q[dd] = 1 << 16;
    for k in 0..dd {
        p[k] = -a_q16[dd - k - 1] - a_q16[dd + k];
        q[k] = -a_q16[dd - k - 1] + a_q16[dd + k];
    }

    // Even orders always have a root at z = 1 in Q and at z = -1 in P.
    for k in (1..=dd).rev() {
        p[k - 1] -= p[k];
        q[k - 1] += q[k];
    }

    a2nlsf_trans_poly(p, dd);
    a2nlsf_trans_poly(q, dd);
}

/// `silk_A2NLSF_trans_poly`: transform a polynomial from `cos(n f)` to `cos(f)^n`.
fn a2nlsf_trans_poly(p: &mut Poly, dd: usize) {
    for k in 2..=dd {
        for n in (k + 1..=dd).rev() {
            p[n - 2] -= p[n];
        }
        p[k - 2] -= p[k] << 1;
    }
}

/// `silk_A2NLSF_eval_poly`: evaluate the Q16 polynomial at `x` in Q12.
fn a2nlsf_eval_poly(p: &Poly, x: i32, dd: usize) -> i32 {
    let x_q16 = x << 4;
    let mut y32 = p[dd];
    for n in (0..dd).rev() {
        y32 = smlaww(p[n], y32, x_q16);
    }
    y32
}

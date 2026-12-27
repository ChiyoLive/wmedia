// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Prediction and noise shape analysis, from silk/float/find_pitch_lags_FLP.c,
//! find_pred_coefs_FLP.c, find_LPC_FLP.c, noise_shape_analysis_FLP.c, and
//! LTP_scale_ctrl_FLP.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::channel::{Coding, SignalType};
use super::super::fixed::{log2lin, smulbb};
use super::super::tables::LTP_SCALES_Q14;
use super::super::{LTP_ORDER, MAX_FRAME_LENGTH, MAX_LPC_ORDER, MAX_NB_SUBFR};
use super::dsp::{self, MAX_PREDICTION_POWER_GAIN, Window, max_float};
use super::{Channel, FrameControl, ltp, nlsf, pitch};
use super::{
    FIND_PITCH_LPC_WIN_MAX, MAX_FIND_PITCH_LPC_ORDER, MAX_SHAPE_LPC_ORDER, SHAPE_LPC_WIN_MAX,
};

/// `FIND_PITCH_WHITE_NOISE_FRACTION`.
const FIND_PITCH_WHITE_NOISE_FRACTION: f32 = 1e-3;
/// `FIND_PITCH_BANDWIDTH_EXPANSION`.
const FIND_PITCH_BANDWIDTH_EXPANSION: f32 = 0.99;
/// `PE_LTP_MEM_LENGTH_MS`: the history the pitch estimator analyzes before the frame.
const PE_LTP_MEM_LENGTH_MS: usize = 20;
const MAX_PREDICTION_POWER_GAIN_AFTER_RESET: f32 = 1e2;
const BG_SNR_DECR_DB: f32 = 2.0;
const HARM_SNR_INCR_DB: f32 = 2.0;
const ENERGY_VARIATION_THRESHOLD_QNT_OFFSET: f32 = 0.6;
const SHAPE_WHITE_NOISE_FRACTION: f32 = 3e-5;
const BANDWIDTH_EXPANSION: f32 = 0.94;
const HARMONIC_SHAPING: f32 = 0.3;
const HIGH_RATE_OR_LOW_QUALITY_HARMONIC_SHAPING: f32 = 0.2;
const HP_NOISE_COEF: f32 = 0.25;
const HARM_HP_NOISE_COEF: f32 = 0.35;
const LOW_FREQ_SHAPING: f32 = 4.0;
const LOW_QUALITY_LOW_FREQ_SHAPING_DECR: f32 = 0.5;
const SUBFR_SMTH_COEF: f32 = 0.4;
/// `MIN_QGAIN_DB`.
const MIN_QGAIN_DB: i32 = 2;
/// The largest monic shaping coefficient.
const SHAPE_COEF_LIMIT: f32 = 3.999;

/// `silk_find_pitch_lags_FLP`: whiten the frame into `res` (`la_pitch + frame_length +
/// ltp_mem_length` samples from the start of `x_buf`), and estimate the pitch of an active
/// frame, marking it voiced or unvoiced.
pub(super) fn find_pitch_lags(ch: &mut Channel, ctrl: &mut FrameControl, res: &mut [f32]) {
    let config = ch.config;
    let buf_len = config.la_pitch + config.frame_length + config.ltp_mem_length;
    let (la_pitch, win_length) = (config.la_pitch, config.pitch_lpc_win_length);
    debug_assert!(buf_len >= win_length);
    // C's x_buf, x - ltp_mem_length, is the start of the channel's buffer.
    let x_buf = &ch.x_buf[..buf_len];

    // The window: a sine rise, flat, then a sine fall, over the last samples of the buffer.
    let mut wsig = [0.0f32; FIND_PITCH_LPC_WIN_MAX];
    let x = &x_buf[buf_len - win_length..];
    let flat = win_length - (la_pitch << 1);
    dsp::apply_sine_window(&mut wsig[..la_pitch], &x[..la_pitch], Window::Rising);
    wsig[la_pitch..la_pitch + flat].copy_from_slice(&x[la_pitch..la_pitch + flat]);
    dsp::apply_sine_window(
        &mut wsig[la_pitch + flat..win_length],
        &x[la_pitch + flat..win_length],
        Window::Falling,
    );

    let order = config.pitch_estimation_lpc_order;
    let mut auto_corr = [0.0f32; MAX_FIND_PITCH_LPC_ORDER + 1];
    dsp::autocorrelation(&mut auto_corr[..order + 1], &wsig[..win_length]);

    // Add white noise, as a fraction of the energy.
    auto_corr[0] += auto_corr[0] * FIND_PITCH_WHITE_NOISE_FRACTION + 1.0;

    let mut refl_coef = [0.0f32; MAX_FIND_PITCH_LPC_ORDER];
    let res_nrg = dsp::schur(&mut refl_coef[..order], &auto_corr[..order + 1]);

    ctrl.pred_gain = auto_corr[0] / max_float(res_nrg, 1.0);

    let mut a = [0.0f32; MAX_FIND_PITCH_LPC_ORDER];
    dsp::k2a(&mut a[..order], &refl_coef[..order]);
    dsp::bwexpander(&mut a[..order], FIND_PITCH_BANDWIDTH_EXPANSION);

    dsp::lpc_analysis_filter(&mut res[..buf_len], &a[..order], x_buf);

    if ch.indices.signal_type != SignalType::Inactive && !ch.first_frame_after_reset {
        // The pitch estimator's threshold.
        let mut thrhld = 0.6f32;
        thrhld -= 0.004 * order as f32;
        thrhld -= 0.1 * ch.speech_activity_q8 as f32 * (1.0 / 256.0);
        thrhld -= 0.15 * ch.prev_signal_type.voiced_index() as f32;
        thrhld -= 0.1 * ch.input_tilt_q15 as f32 * (1.0 / 32768.0);

        let pe_frame_length = (PE_LTP_MEM_LENGTH_MS + config.nb_subfr * 5) * config.fs_khz;
        match pitch::analyze(
            &res[..pe_frame_length],
            &mut ch.ltp_corr,
            ch.prev_lag,
            config.pitch_estimation_threshold_q16 as f32 / 65536.0,
            thrhld,
            config.fs_khz,
            config.pitch_estimation_complexity,
            config.nb_subfr,
        ) {
            Some(pitch) => {
                ctrl.pitch_l = pitch.lags;
                ch.indices.lag = pitch.lag_index;
                ch.indices.contour = pitch.contour_index;
                ch.indices.signal_type = SignalType::Voiced;
            }
            None => {
                ctrl.pitch_l = [0; MAX_NB_SUBFR];
                ch.indices.lag = 0;
                ch.indices.contour = 0;
                ch.indices.signal_type = SignalType::Unvoiced;
            }
        }
    } else {
        ctrl.pitch_l = [0; MAX_NB_SUBFR];
        ch.indices.lag = 0;
        ch.indices.contour = 0;
        ch.ltp_corr = 0.0;
    }
}

/// `silk_find_pred_coefs_FLP`: find and quantize the frame's LTP and LPC coefficients, with
/// the pitch residual `res_pitch` starting at the frame's LTP history, as `x_buf` does.
pub(super) fn find_pred_coefs(
    ch: &mut Channel,
    ctrl: &mut FrameControl,
    res_pitch: &[f32],
    coding: Coding,
) {
    let config = ch.config;
    let (nb_subfr, subfr_length, order) = (
        config.nb_subfr,
        config.subfr_length,
        config.predict_lpc_order,
    );
    let x = config.ltp_mem_length;

    // Weights for weighted least squares.
    let mut inv_gains = [0.0f32; MAX_NB_SUBFR];
    for (inv, &gain) in inv_gains.iter_mut().zip(&ctrl.gains[..nb_subfr]) {
        debug_assert!(gain > 0.0);
        *inv = 1.0 / gain;
    }

    // Zero so no junk reaches the state.
    let mut nlsf_q15 = [0i16; MAX_LPC_ORDER];
    let mut lpc_in_pre = [0.0f32; MAX_NB_SUBFR * MAX_LPC_ORDER + MAX_FRAME_LENGTH];
    let lpc_in_pre_len = nb_subfr * (subfr_length + order);

    if ch.indices.signal_type == SignalType::Voiced {
        debug_assert!(config.ltp_mem_length - order >= ctrl.pitch_l[0] as usize + LTP_ORDER / 2);

        let mut xx_ltp = [0.0f32; MAX_NB_SUBFR * LTP_ORDER * LTP_ORDER];
        let mut x_x_ltp = [0.0f32; MAX_NB_SUBFR * LTP_ORDER];
        dsp::find_ltp(
            &mut xx_ltp,
            &mut x_x_ltp,
            res_pitch,
            x,
            &ctrl.pitch_l,
            subfr_length,
            nb_subfr,
        );

        let quantized = ltp::quantize(
            &mut ctrl.ltp_coef,
            &mut ch.sum_log_gain_q7,
            &xx_ltp,
            &x_x_ltp,
            subfr_length,
            nb_subfr,
        );
        ch.indices.ltp[..nb_subfr].copy_from_slice(&quantized.cbk_index[..nb_subfr]);
        ch.indices.per_index = quantized.periodicity_index;
        ctrl.ltp_pred_cod_gain = quantized.pred_gain_db;

        ltp_scale_ctrl(ch, ctrl, coding);

        // The LTP residual.
        dsp::ltp_analysis_filter(
            &mut lpc_in_pre[..lpc_in_pre_len],
            &ch.x_buf,
            x - order,
            &ctrl.ltp_coef,
            &ctrl.pitch_l,
            &inv_gains,
            subfr_length,
            nb_subfr,
            order,
        );
    } else {
        // Each subframe with its preceding samples, scaled by the inverse gain.
        let chunks = lpc_in_pre[..lpc_in_pre_len].chunks_exact_mut(subfr_length + order);
        for (i, (out, &inv_gain)) in chunks.zip(&inv_gains).enumerate() {
            let start = x - order + i * subfr_length;
            for (o, &s) in out
                .iter_mut()
                .zip(&ch.x_buf[start..start + subfr_length + order])
            {
                *o = inv_gain * s;
            }
        }
        ctrl.ltp_coef[..nb_subfr * LTP_ORDER].fill(0.0);
        ctrl.ltp_pred_cod_gain = 0.0;
        ch.sum_log_gain_q7 = 0;
    }

    // Limit the total predictive coding gain.
    let min_inv_gain = if ch.first_frame_after_reset {
        1.0 / MAX_PREDICTION_POWER_GAIN_AFTER_RESET
    } else {
        let gain =
            2.0f64.powf(f64::from(ctrl.ltp_pred_cod_gain / 3.0)) as f32 / MAX_PREDICTION_POWER_GAIN;
        gain / (0.25 + 0.75 * ctrl.coding_quality)
    };

    // The LTP residual for voiced frames, and the input for unvoiced ones.
    find_lpc(
        ch,
        &mut nlsf_q15,
        &lpc_in_pre[..lpc_in_pre_len],
        min_inv_gain,
    );

    nlsf::process_nlsfs(
        &config,
        &mut ch.indices,
        ch.speech_activity_q8,
        &mut ctrl.pred_coef,
        &mut nlsf_q15,
        &ch.prev_nlsfq_q15,
    );

    // The residual energy under the quantized coefficients.
    dsp::residual_energy(
        &mut ctrl.res_nrg,
        &lpc_in_pre[..lpc_in_pre_len],
        &ctrl.pred_coef,
        &ctrl.gains,
        subfr_length,
        nb_subfr,
        order,
    );

    // For the next frame's interpolation.
    ch.prev_nlsfq_q15 = nlsf_q15;
}

/// `silk_find_LPC_FLP`: the NLSFs of `x` (subframes each preceded by `predict_lpc_order`
/// samples), choosing whether to interpolate the first half from the previous frame's.
pub(super) fn find_lpc(
    ch: &mut Channel,
    nlsf_q15: &mut [i16; MAX_LPC_ORDER],
    x: &[f32],
    min_inv_gain: f32,
) {
    let config = &ch.config;
    let order = config.predict_lpc_order;
    let subfr_length = config.subfr_length + order;
    let nb_subfr = config.nb_subfr;

    // No interpolation by default.
    ch.indices.nlsf_interp_q2 = 4;

    // Burg analysis of the whole frame.
    let mut a = [0.0f32; MAX_LPC_ORDER];
    let mut res_nrg = dsp::burg_modified(
        &mut a[..order],
        &x[..nb_subfr * subfr_length],
        min_inv_gain,
        subfr_length,
        nb_subfr,
    );

    if config.use_interpolated_nlsfs && !ch.first_frame_after_reset && nb_subfr == MAX_NB_SUBFR {
        // The optimum for the last 10 ms. Subtracting its residual energy here is easier than
        // adding it to the first 10 ms in each iteration below.
        let half = MAX_NB_SUBFR / 2;
        let mut a_tmp = [0.0f32; MAX_LPC_ORDER];
        res_nrg -= dsp::burg_modified(
            &mut a_tmp[..order],
            &x[half * subfr_length..MAX_NB_SUBFR * subfr_length],
            min_inv_gain,
            subfr_length,
            half,
        );
        nlsf::a2nlsf(&mut nlsf_q15[..order], &a_tmp[..order]);

        // Search for the interpolation with the lowest residual energy.
        let mut res_nrg_2nd = f32::MAX;
        let mut nlsf0_q15 = [0i16; MAX_LPC_ORDER];
        let mut lpc_res = [0.0f32; MAX_FRAME_LENGTH + MAX_NB_SUBFR * MAX_LPC_ORDER];
        for k in (0..=3).rev() {
            nlsf::interpolate(
                &mut nlsf0_q15[..order],
                &ch.prev_nlsfq_q15[..order],
                &nlsf_q15[..order],
                k,
            );
            nlsf::nlsf2a(&mut a_tmp[..order], &nlsf0_q15[..order]);

            dsp::lpc_analysis_filter(
                &mut lpc_res[..2 * subfr_length],
                &a_tmp[..order],
                &x[..2 * subfr_length],
            );
            let res_nrg_interp = (dsp::energy(&lpc_res[order..subfr_length])
                + dsp::energy(&lpc_res[order + subfr_length..2 * subfr_length]))
                as f32;

            if res_nrg_interp < res_nrg {
                res_nrg = res_nrg_interp;
                ch.indices.nlsf_interp_q2 = k as i8;
            } else if res_nrg_interp > res_nrg_2nd {
                // The residual energies only climb from here.
                break;
            }
            res_nrg_2nd = res_nrg_interp;
        }
    }

    if ch.indices.nlsf_interp_q2 == 4 {
        // Without interpolation, the NLSFs of the whole frame.
        nlsf::a2nlsf(&mut nlsf_q15[..order], &a[..order]);
    }
}

/// `silk_LTP_scale_ctrl_FLP`: how much to scale down the LTP state at the start of an
/// independently coded packet, by the expected loss.
pub(super) fn ltp_scale_ctrl(ch: &mut Channel, ctrl: &mut FrameControl, coding: Coding) {
    ch.indices.ltp_scale = if coding == Coding::Independent {
        let mut round_loss = ch.packet_loss_perc * ch.config.n_frames_per_packet as i32;
        if ch.lbrr_flag {
            // LBRR lowers the effective loss: not to its square, as losses are not
            // independent, but that works best; never below 2%.
            round_loss = 2 + smulbb(round_loss, round_loss) / 100;
        }
        // silk_SMULBB truncates the float gain to 16 bits.
        let loss_gain = smulbb(ctrl.ltp_pred_cod_gain as i32, round_loss);
        usize::from(loss_gain > log2lin(2900 - ch.snr_db_q7))
            + usize::from(loss_gain > log2lin(3900 - ch.snr_db_q7))
    } else {
        // The minimum scaling.
        0
    };
    ctrl.ltp_scale = f32::from(LTP_SCALES_Q14[ch.indices.ltp_scale]) / 16384.0;
}

/// `silk_noise_shape_analysis_FLP`: the frame's noise shaping filters and initial gains, from
/// `x_buf` and the pitch residual `pitch_res` of the frame.
pub(super) fn noise_shape_analysis(ch: &mut Channel, ctrl: &mut FrameControl, pitch_res: &[f32]) {
    let config = ch.config;
    let (fs_khz, nb_subfr) = (config.fs_khz, config.nb_subfr);
    let voiced = ch.indices.signal_type == SignalType::Voiced;

    // Gain control.
    let mut snr_adj_db = ch.snr_db_q7 as f32 * (1.0 / 128.0);

    // The input quality is the average of the two lowest VAD bands'.
    ctrl.input_quality = 0.5
        * (ch.input_quality_bands_q15[0] + ch.input_quality_bands_q15[1]) as f32
        * (1.0 / 32768.0);

    // From 0 to 1.
    ctrl.coding_quality = dsp::sigmoid(0.25 * (snr_adj_db - 20.0));

    if !ch.use_cbr {
        // Lower the SNR at low speech activity.
        let b = 1.0 - ch.speech_activity_q8 as f32 * (1.0 / 256.0);
        snr_adj_db -=
            BG_SNR_DECR_DB * ctrl.coding_quality * (0.5 + 0.5 * ctrl.input_quality) * b * b;
    }

    if voiced {
        // Lower the gains of periodic signals.
        snr_adj_db += HARM_SNR_INCR_DB * ch.ltp_corr;
    } else {
        // For unvoiced and low-quality input, follow the SNR more slowly.
        snr_adj_db +=
            (-0.4 * ch.snr_db_q7 as f32 * (1.0 / 128.0) + 6.0) * (1.0 - ctrl.input_quality);
    }

    // Sparseness: the quantizer offset.
    if voiced {
        // Process_gains may overrule this.
        ch.indices.quant_offset_type = 0;
    } else {
        // The fluctuation of the energy per 2 ms.
        let n_samples = 2 * fs_khz;
        let mut energy_variation = 0.0f32;
        let mut log_energy_prev = 0.0f32;
        let n_segs = smulbb(5, nb_subfr as i32) as usize / 2;
        for (k, segment) in pitch_res.chunks_exact(n_samples).take(n_segs).enumerate() {
            let nrg = n_samples as f32 + dsp::energy(segment) as f32;
            let log_energy = dsp::log2(f64::from(nrg));
            if k > 0 {
                energy_variation += (log_energy - log_energy_prev).abs();
            }
            log_energy_prev = log_energy;
        }
        ch.indices.quant_offset_type =
            if energy_variation > ENERGY_VARIATION_THRESHOLD_QNT_OFFSET * (n_segs - 1) as f32 {
                0
            } else {
                1
            };
    }

    // More bandwidth expansion for signals with high prediction gain.
    let strength = FIND_PITCH_WHITE_NOISE_FRACTION * ctrl.pred_gain;
    let bw_exp = BANDWIDTH_EXPANSION / (1.0 + strength * strength);

    // Slightly more warping in analysis moves quantization noise up, where it is better masked.
    let warping = config.warping_q16 as f32 / 65536.0 + 0.01 * ctrl.coding_quality;

    // The noise shaping filters and gains, per subframe.
    let order = config.shaping_lpc_order;
    let win_length = config.shape_win_length;
    let flat_part = fs_khz * 3;
    let slope_part = (win_length - flat_part) / 2;
    let mut x_windowed = [0.0f32; SHAPE_LPC_WIN_MAX];
    let mut auto_corr = [0.0f32; MAX_SHAPE_LPC_ORDER + 1];
    let mut rc = [0.0f32; MAX_SHAPE_LPC_ORDER + 1];
    // The first analysis block starts the shaping look-ahead before the frame.
    let mut x_ptr = config.ltp_mem_length - config.la_shape;
    for k in 0..nb_subfr {
        // A sine slope, a flat part, and a cosine slope.
        let x = &ch.x_buf[x_ptr..x_ptr + win_length];
        let flat_end = slope_part + flat_part;
        dsp::apply_sine_window(
            &mut x_windowed[..slope_part],
            &x[..slope_part],
            Window::Rising,
        );
        x_windowed[slope_part..flat_end].copy_from_slice(&x[slope_part..flat_end]);
        dsp::apply_sine_window(
            &mut x_windowed[flat_end..win_length],
            &x[flat_end..win_length],
            Window::Falling,
        );

        x_ptr += config.subfr_length;

        if config.warping_q16 > 0 {
            dsp::warped_autocorrelation(
                &mut auto_corr[..order + 1],
                &x_windowed[..win_length],
                warping,
            );
        } else {
            dsp::autocorrelation(&mut auto_corr[..order + 1], &x_windowed[..win_length]);
        }

        // Add white noise, as a fraction of the energy.
        auto_corr[0] += auto_corr[0] * SHAPE_WHITE_NOISE_FRACTION + 1.0;

        // The prediction coefficients and residual energy.
        let nrg = dsp::schur(&mut rc[..order], &auto_corr[..order + 1]);
        let ar = &mut ctrl.ar[k * MAX_SHAPE_LPC_ORDER..k * MAX_SHAPE_LPC_ORDER + order];
        dsp::k2a(ar, &rc[..order]);
        ctrl.gains[k] = f64::from(nrg).sqrt() as f32;

        if config.warping_q16 > 0 {
            ctrl.gains[k] *= warped_gain(ar, warping);
        }

        // Bandwidth expansion for the shaping synthesis filter.
        dsp::bwexpander(ar, bw_exp);

        if config.warping_q16 > 0 {
            warped_true2monic_coefs(ar, warping, SHAPE_COEF_LIMIT);
        } else {
            limit_coefs(ar, SHAPE_COEF_LIMIT);
        }
    }

    // Raise the gains at low speech activity.
    let gain_mult = 2.0f64.powf(f64::from(-0.16f32 * snr_adj_db)) as f32;
    let gain_add = 2.0f64.powf(f64::from(0.16f32 * MIN_QGAIN_DB as f32)) as f32;
    for gain in &mut ctrl.gains[..nb_subfr] {
        *gain *= gain_mult;
        *gain += gain_add;
    }

    // Less low-frequency shaping for noisy input.
    let mut strength = LOW_FREQ_SHAPING
        * (1.0
            + LOW_QUALITY_LOW_FREQ_SHAPING_DECR
                * (ch.input_quality_bands_q15[0] as f32 * (1.0 / 32768.0) - 1.0));
    strength *= ch.speech_activity_q8 as f32 * (1.0 / 256.0);
    let tilt = if voiced {
        // Less low-frequency quantization noise for periodic signals, by pitch lag.
        for k in 0..nb_subfr {
            let b = 0.2 / fs_khz as f32 + 3.0 / ctrl.pitch_l[k] as f32;
            ctrl.lf_ma_shp[k] = -1.0 + b;
            ctrl.lf_ar_shp[k] = 1.0 - b - b * strength;
        }
        -HP_NOISE_COEF
            - (1.0 - HP_NOISE_COEF)
                * HARM_HP_NOISE_COEF
                * ch.speech_activity_q8 as f32
                * (1.0 / 256.0)
    } else {
        let b = 1.3 / fs_khz as f32;
        ctrl.lf_ma_shp[0] = -1.0 + b;
        ctrl.lf_ar_shp[0] = 1.0 - b - b * strength * 0.6;
        for k in 1..nb_subfr {
            ctrl.lf_ma_shp[k] = ctrl.lf_ma_shp[0];
            ctrl.lf_ar_shp[k] = ctrl.lf_ar_shp[0];
        }
        -HP_NOISE_COEF
    };

    // Harmonic shaping.
    let harm_shape_gain = if voiced {
        // More for high rates or noisy input, less for less periodic signals.
        let mut gain = HARMONIC_SHAPING;
        gain += HIGH_RATE_OR_LOW_QUALITY_HARMONIC_SHAPING
            * (1.0 - (1.0 - ctrl.coding_quality) * ctrl.input_quality);
        gain *= f64::from(ch.ltp_corr).sqrt() as f32;
        gain
    } else {
        0.0
    };

    // Smooth over subframes.
    let shape = &mut ch.shape;
    for k in 0..nb_subfr {
        shape.harm_shape_gain_smth +=
            SUBFR_SMTH_COEF * (harm_shape_gain - shape.harm_shape_gain_smth);
        ctrl.harm_shape_gain[k] = shape.harm_shape_gain_smth;
        shape.tilt_smth += SUBFR_SMTH_COEF * (tilt - shape.tilt_smth);
        ctrl.tilt[k] = shape.tilt_smth;
    }
}

/// `warped_gain`: the gain that gives warped coefficients a zero mean log frequency response
/// on a non-warped scale, so a minimum-phase monic filter can apply them.
fn warped_gain(coefs: &[f32], lambda: f32) -> f32 {
    let lambda = -lambda;
    let (&last, rest) = coefs
        .split_last()
        .expect("a shaping filter has coefficients");
    let gain = rest
        .iter()
        .rev()
        .fold(last, |gain, &coef| lambda * gain + coef);
    1.0 / (1.0 - lambda * gain)
}

/// The amplitude of the largest coefficient and its index, the first on ties.
fn max_abs(coefs: &[f32]) -> (f32, usize) {
    let mut maxabs = -1.0f32;
    let mut ind = 0;
    for (i, coef) in coefs.iter().enumerate() {
        let tmp = coef.abs();
        if tmp > maxabs {
            maxabs = tmp;
            ind = i;
        }
    }
    (maxabs, ind)
}

/// The bandwidth expansion that pulls the coefficient at `ind` toward `limit`, more on each
/// iteration.
fn limit_chirp(iter: usize, maxabs: f32, limit: f32, ind: usize) -> f32 {
    0.99 - (0.8 + 0.1 * iter as f32) * (maxabs - limit) / (maxabs * (ind + 1) as f32)
}

/// `warped_true2monic_coefs`: convert warped coefficients to monic pseudo-warped ones,
/// expanding the true coefficients' bandwidth until the monic ones are within `limit`.
fn warped_true2monic_coefs(coefs: &mut [f32], lambda: f32, limit: f32) {
    let order = coefs.len();
    let to_monic = |coefs: &mut [f32]| {
        for i in (1..order).rev() {
            coefs[i - 1] -= lambda * coefs[i];
        }
        let gain = (1.0 - lambda * lambda) / (1.0 + lambda * coefs[0]);
        for coef in coefs.iter_mut() {
            *coef *= gain;
        }
        gain
    };

    let mut gain = to_monic(coefs);
    for iter in 0..10 {
        let (maxabs, ind) = max_abs(coefs);
        if maxabs <= limit {
            // Within range.
            return;
        }

        // Back to true warped coefficients.
        for i in 1..order {
            coefs[i - 1] += lambda * coefs[i];
        }
        gain = 1.0 / gain;
        for coef in coefs.iter_mut() {
            *coef *= gain;
        }

        dsp::bwexpander(coefs, limit_chirp(iter, maxabs, limit, ind));

        gain = to_monic(coefs);
    }
}

/// `limit_coefs`: expand the bandwidth of `coefs` until they are within
/// `limit`.
fn limit_coefs(coefs: &mut [f32], limit: f32) {
    for iter in 0..10 {
        let (maxabs, ind) = max_abs(coefs);
        if maxabs <= limit {
            return;
        }
        dsp::bwexpander(coefs, limit_chirp(iter, maxabs, limit, ind));
    }
}

// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Packet loss concealment, from silk/PLC.c, without the deep PLC.
//! Copyright (c) 2006-2011 Skype Limited.

use super::channel::{Channel, FrameControl};
use super::fixed::{
    add_sat32, clz32, inverse32_varq, lshift_sat32, rand, rshift_round, sat16, smlawb, smulbb,
    smulwb, smulww, sqrt_approx, sum_sqr_shift,
};
use super::lpc;
use super::params::SignalType;
use super::{LTP_ORDER, MAX_FRAME_LENGTH, MAX_LPC_ORDER, MAX_LTP_MEM_LENGTH, MAX_NB_SUBFR, Rate};

/// `SILK_FIX_CONST(0.99, 16)`: the bandwidth expansion of concealed LPC.
const BWE_COEF_Q16: i32 = 64881;
/// 0.7 in Q14.
const V_PITCH_GAIN_START_MIN_Q14: i32 = 11469;
/// 0.95 in Q14.
const V_PITCH_GAIN_START_MAX_Q14: i32 = 15565;
const MAX_PITCH_LAG_MS: i32 = 18;
const RAND_BUF_SIZE: usize = 128;
const RAND_BUF_MASK: i32 = RAND_BUF_SIZE as i32 - 1;
/// 2^3: an 8 dB LPC gain.
const LOG2_INV_LPC_GAIN_HIGH_THRES: u32 = 3;
/// 2^8: a 24 dB LPC gain.
const LOG2_INV_LPC_GAIN_LOW_THRES: u32 = 8;
/// 0.01 in Q16.
const PITCH_DRIFT_FAC_Q16: i32 = 655;

/// Attenuation per lost frame, for the first and later ones.
const HARM_ATT_Q15: [i32; 2] = [32440, 31130];
const RAND_ATTENUATE_V_Q15: [i32; 2] = [31130, 26214];
const RAND_ATTENUATE_UV_Q15: [i32; 2] = [32440, 29491];

/// What concealment remembers of the last good frame.
#[derive(Clone, Debug, Default)]
pub(super) struct State {
    pitch_l_q8: i32,
    ltp_coef_q14: [i16; LTP_ORDER],
    prev_lpc_q12: [i16; MAX_LPC_ORDER],
    last_frame_lost: bool,
    rand_seed: i32,
    pub rand_scale_q14: i16,
    conc_energy: i32,
    conc_energy_shift: i32,
    prev_ltp_scale_q14: i16,
    pub prev_gain_q16: [i32; 2],
    rate: Option<Rate>,
    nb_subfr: usize,
    subfr_length: usize,
}

impl Channel {
    pub(super) fn plc_reset(&mut self) {
        self.plc.pitch_l_q8 = (self.frame_length() as i32) << 7;
        self.plc.prev_gain_q16 = [1 << 16; 2];
        self.plc.subfr_length = 20;
        self.plc.nb_subfr = 2;
    }

    /// Remember a good frame, or conceal a `lost` one into `frame`.
    pub(super) fn plc(&mut self, control: &mut FrameControl, frame: &mut [i16], lost: bool) {
        if self.rate != self.plc.rate {
            self.plc_reset();
            self.plc.rate = self.rate;
        }
        if lost {
            self.plc_conceal(control, frame);
            self.loss_cnt += 1;
        } else {
            self.plc_update(control);
        }
    }

    fn plc_update(&mut self, control: &FrameControl) {
        let nb_subfr = self.nb_subfr;
        let subfr_length = self.subfr_length();
        let fs_khz = self.fs_khz() as i32;
        let order = self.lpc_order();
        let plc = &mut self.plc;
        self.prev_signal_type = self.indices.signal_type;
        if self.indices.signal_type == SignalType::Voiced {
            // The last subframes holding a pitch pulse; take the strongest's lag.
            let subfr = subfr_length as i32;
            let mut ltp_gain_q14 = 0;
            let mut j = 0;
            while j < nb_subfr && (j as i32) * subfr < control.pitch_l[nb_subfr - 1] {
                let coefs = &control.ltp_coef_q14[(nb_subfr - 1 - j) * LTP_ORDER..][..LTP_ORDER];
                let gain: i32 = coefs.iter().map(|&c| i32::from(c)).sum();
                if gain > ltp_gain_q14 {
                    ltp_gain_q14 = gain;
                    plc.pitch_l_q8 = control.pitch_l[nb_subfr - 1 - j] << 8;
                }
                j += 1;
            }
            plc.ltp_coef_q14 = [0; LTP_ORDER];
            plc.ltp_coef_q14[LTP_ORDER / 2] = ltp_gain_q14 as i16;

            // Limit the LTP coefficients.
            if ltp_gain_q14 < V_PITCH_GAIN_START_MIN_Q14 {
                let scale_q10 = (V_PITCH_GAIN_START_MIN_Q14 << 10) / ltp_gain_q14.max(1);
                for c in &mut plc.ltp_coef_q14 {
                    *c = (smulbb((*c).into(), scale_q10) >> 10) as i16;
                }
            } else if ltp_gain_q14 > V_PITCH_GAIN_START_MAX_Q14 {
                let scale_q14 = (V_PITCH_GAIN_START_MAX_Q14 << 14) / ltp_gain_q14.max(1);
                for c in &mut plc.ltp_coef_q14 {
                    *c = (smulbb((*c).into(), scale_q14) >> 14) as i16;
                }
            }
        } else {
            plc.pitch_l_q8 = smulbb(fs_khz, 18) << 8;
            plc.ltp_coef_q14 = [0; LTP_ORDER];
        }

        plc.prev_lpc_q12[..order].copy_from_slice(&control.pred_coef_q12[1][..order]);
        plc.prev_ltp_scale_q14 = control.ltp_scale_q14 as i16;
        plc.prev_gain_q16
            .copy_from_slice(&control.gains_q16[nb_subfr - 2..nb_subfr]);
        plc.subfr_length = subfr_length;
        plc.nb_subfr = nb_subfr;
    }

    /// The energy, and its shift, of the last two subframes' excitation at their gains.
    fn plc_energy(&self, prev_gain_q10: [i32; 2]) -> [(i32, i32); 2] {
        let subfr = self.subfr_length();
        let mut exc = [0i16; 2 * MAX_FRAME_LENGTH / MAX_NB_SUBFR];
        for k in 0..2 {
            let start = (k + self.nb_subfr - 2) * subfr;
            for (out, &x) in exc[k * subfr..(k + 1) * subfr]
                .iter_mut()
                .zip(&self.exc_q14[start..])
            {
                *out = sat16(smulww(x, prev_gain_q10[k]) >> 8);
            }
        }
        [
            sum_sqr_shift(&exc[..subfr]),
            sum_sqr_shift(&exc[subfr..2 * subfr]),
        ]
    }

    fn plc_conceal(&mut self, control: &mut FrameControl, frame: &mut [i16]) {
        let ltp_mem = self.ltp_mem_length();
        let order = self.lpc_order();
        let fs_khz = self.fs_khz() as i32;
        let subfr_length = self.subfr_length();
        let mut s_ltp = [0i16; MAX_LTP_MEM_LENGTH];
        let mut s_ltp_q14 = [0i32; MAX_LTP_MEM_LENGTH + MAX_FRAME_LENGTH];

        let prev_gain_q10 = self.plc.prev_gain_q16.map(|gain| gain >> 6);
        if self.first_frame_after_reset {
            self.plc.prev_lpc_q12 = [0; MAX_LPC_ORDER];
        }

        // Use the lower-energy of the last two subframes as the noise source.
        let [(energy1, shift1), (energy2, shift2)] = self.plc_energy(prev_gain_q10);
        let plc_subfr = self.plc.subfr_length;
        let rand_start = if energy1 >> shift2 < energy2 >> shift1 {
            ((self.plc.nb_subfr - 1) * plc_subfr).saturating_sub(RAND_BUF_SIZE)
        } else {
            (self.plc.nb_subfr * plc_subfr).saturating_sub(RAND_BUF_SIZE)
        };

        let mut rand_scale_q14 = self.plc.rand_scale_q14;
        let attenuation = self.loss_cnt.min(1) as usize;
        let harm_gain_q15 = HARM_ATT_Q15[attenuation];
        let mut rand_gain_q15 = if self.prev_signal_type == SignalType::Voiced {
            RAND_ATTENUATE_V_Q15[attenuation]
        } else {
            RAND_ATTENUATE_UV_Q15[attenuation]
        };

        lpc::bwexpander(&mut self.plc.prev_lpc_q12[..order], BWE_COEF_Q16);
        let a_q12 = self.plc.prev_lpc_q12;

        if self.loss_cnt == 0 {
            rand_scale_q14 = 1 << 14;
            if self.prev_signal_type == SignalType::Voiced {
                // Less noise for voiced frames.
                for &b in &self.plc.ltp_coef_q14 {
                    rand_scale_q14 = rand_scale_q14.wrapping_sub(b);
                }
                rand_scale_q14 = rand_scale_q14.max(3277);
                rand_scale_q14 = (smulbb(rand_scale_q14.into(), self.plc.prev_ltp_scale_q14.into())
                    >> 14) as i16;
            } else {
                // Less noise for unvoiced frames with a high LPC gain.
                let inv_gain_q30 = lpc::inverse_pred_gain(&self.plc.prev_lpc_q12[..order]);
                let down_scale_q30 = ((1 << 30) >> LOG2_INV_LPC_GAIN_HIGH_THRES)
                    .min(inv_gain_q30)
                    .max((1 << 30) >> LOG2_INV_LPC_GAIN_LOW_THRES)
                    << LOG2_INV_LPC_GAIN_HIGH_THRES;
                rand_gain_q15 = smulwb(down_scale_q30, rand_gain_q15) >> 14;
            }
        }

        let mut seed = self.plc.rand_seed;
        let mut lag = rshift_round(self.plc.pitch_l_q8, 8) as usize;
        let mut ltp_index = ltp_mem;

        // Rewhiten the LTP state.
        let start = ltp_mem - lag - order - LTP_ORDER / 2;
        lpc::analysis_filter(
            &mut s_ltp[start..ltp_mem],
            &self.out_buf[start..ltp_mem],
            &a_q12[..order],
        );
        let inv_gain_q30 = inverse32_varq(self.plc.prev_gain_q16[1], 46).min(i32::MAX >> 1);
        let history = start + order..ltp_mem;
        wmedia_dsp::opus::gain_from_short(
            &mut s_ltp_q14[history.clone()],
            &s_ltp[history],
            inv_gain_q30,
        );

        // Long-term synthesis.
        let b_q14 = &mut self.plc.ltp_coef_q14;
        for _ in 0..self.nb_subfr {
            for _ in 0..subfr_length {
                let center = ltp_index - lag + LTP_ORDER / 2;
                // Starting at 2 avoids a bias, as silk_SMLAWB rounds toward minus infinity.
                let mut pred_q12 = 2;
                for (j, &b) in b_q14.iter().enumerate() {
                    pred_q12 = smlawb(pred_q12, s_ltp_q14[center - j], b.into());
                }
                seed = rand(seed);
                let index = ((seed >> 25) & RAND_BUF_MASK) as usize;
                let noise = self.exc_q14[rand_start + index];
                s_ltp_q14[ltp_index] = smlawb(pred_q12, noise, rand_scale_q14.into()) << 2;
                ltp_index += 1;
            }
            // Fade the LTP and excitation gains.
            for b in b_q14.iter_mut() {
                *b = (smulbb(harm_gain_q15, (*b).into()) >> 15) as i16;
            }
            rand_scale_q14 = (smulbb(rand_scale_q14.into(), rand_gain_q15) >> 15) as i16;
            // Slowly increase the pitch lag.
            let pitch = &mut self.plc.pitch_l_q8;
            *pitch =
                smlawb(*pitch, *pitch, PITCH_DRIFT_FAC_Q16).min((MAX_PITCH_LAG_MS * fs_khz) << 8);
            lag = rshift_round(*pitch, 8) as usize;
        }

        // LPC synthesis, in place over the LTP output.
        let s_lpc = &mut s_ltp_q14[ltp_mem - MAX_LPC_ORDER..];
        s_lpc[..MAX_LPC_ORDER].copy_from_slice(&self.slpc_q14_buf);
        for (i, out) in frame.iter_mut().enumerate() {
            let mut pred_q10 = (order >> 1) as i32;
            for (j, &a) in a_q12[..order].iter().enumerate() {
                pred_q10 = smlawb(pred_q10, s_lpc[MAX_LPC_ORDER + i - j - 1], a.into());
            }
            let s = add_sat32(s_lpc[MAX_LPC_ORDER + i], lshift_sat32(pred_q10, 4));
            s_lpc[MAX_LPC_ORDER + i] = s;
            *out = sat16(rshift_round(smulww(s, prev_gain_q10[1]), 8));
        }
        let len = frame.len();
        self.slpc_q14_buf
            .copy_from_slice(&s_lpc[len..len + MAX_LPC_ORDER]);

        self.plc.rand_seed = seed;
        self.plc.rand_scale_q14 = rand_scale_q14;
        control.pitch_l = [lag as i32; MAX_NB_SUBFR];
    }

    /// Smooth the energy from concealed frames into the next good one.
    pub(super) fn plc_glue_frames(&mut self, frame: &mut [i16]) {
        let plc = &mut self.plc;
        if self.loss_cnt != 0 {
            (plc.conc_energy, plc.conc_energy_shift) = sum_sqr_shift(frame);
            plc.last_frame_lost = true;
            return;
        }
        if plc.last_frame_lost {
            let (mut energy, shift) = sum_sqr_shift(frame);
            if shift > plc.conc_energy_shift {
                plc.conc_energy >>= shift - plc.conc_energy_shift;
            } else if shift < plc.conc_energy_shift {
                energy >>= plc.conc_energy_shift - shift;
            }
            // Fade in the energy difference.
            if energy > plc.conc_energy {
                let zeros = clz32(plc.conc_energy) - 1;
                plc.conc_energy <<= zeros;
                energy >>= (24 - zeros).max(0);
                let frac_q24 = plc.conc_energy / energy.max(1);
                let mut gain_q16 = sqrt_approx(frac_q24) << 4;
                // Four times steeper, so onsets after DTX are not missed.
                let slope_q16 = (((1 << 16) - gain_q16) / frame.len() as i32) << 2;
                for sample in frame.iter_mut() {
                    *sample = smulwb(gain_q16, (*sample).into()) as i16;
                    gain_q16 += slope_q16;
                    if gain_q16 > 1 << 16 {
                        break;
                    }
                }
            }
        }
        plc.last_frame_lost = false;
    }
}

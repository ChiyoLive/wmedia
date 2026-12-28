// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Comfort noise generation, from silk/CNG.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::channel::{Channel, FrameControl};
use super::fixed::{
    add_sat32, lshift_sat32, rand, rshift_round, sat16, smlawb, smultt, smulwb, smulww, sqrt_approx,
};
use super::nlsf;
use super::params::SignalType;
use super::{MAX_FRAME_LENGTH, MAX_LPC_ORDER, Rate};

/// 2^floor(log2(MAX_FRAME_LENGTH)) - 1.
const BUF_MASK_MAX: usize = 255;
/// 0.25^(1/4) in Q16.
const GAIN_SMTH_Q16: i32 = 4634;
/// -3 dB in Q16.
const GAIN_SMTH_THRESHOLD_Q16: i32 = 46396;
/// 0.25 in Q16.
const NLSF_SMTH_Q16: i32 = 16348;

/// The noise estimate, updated from inactive frames.
#[derive(Clone, Debug)]
pub(super) struct State {
    exc_buf_q14: [i32; MAX_FRAME_LENGTH],
    smth_nlsf_q15: [i16; MAX_LPC_ORDER],
    synth_state: [i32; MAX_LPC_ORDER],
    smth_gain_q16: i32,
    rand_seed: i32,
    rate: Option<Rate>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            exc_buf_q14: [0; MAX_FRAME_LENGTH],
            smth_nlsf_q15: [0; MAX_LPC_ORDER],
            synth_state: [0; MAX_LPC_ORDER],
            smth_gain_q16: 0,
            rand_seed: 0,
            rate: None,
        }
    }
}

impl Channel {
    pub(super) fn cng_reset(&mut self) {
        let order = self.lpc_order();
        let step_q15 = i32::from(i16::MAX) / (order as i32 + 1);
        let mut acc_q15 = 0;
        for nlsf in &mut self.cng.smth_nlsf_q15[..order] {
            acc_q15 += step_q15;
            *nlsf = acc_q15 as i16;
        }
        self.cng.smth_gain_q16 = 0;
        self.cng.rand_seed = 3_176_576;
    }

    /// Update the noise estimate, and add comfort noise to `frame` after a loss.
    pub(super) fn cng(&mut self, control: &FrameControl, frame: &mut [i16]) {
        if self.rate != self.cng.rate {
            self.cng_reset();
            self.cng.rate = self.rate;
        }
        let order = self.lpc_order();
        let subfr = self.subfr_length();
        let cng = &mut self.cng;

        if self.loss_cnt == 0 && self.prev_signal_type == SignalType::Inactive {
            // Smooth the NLSFs.
            for (smth, &prev) in cng
                .smth_nlsf_q15
                .iter_mut()
                .zip(&self.prev_nlsf_q15)
                .take(order)
            {
                *smth = (i32::from(*smth)
                    + smulwb(i32::from(prev) - i32::from(*smth), NLSF_SMTH_Q16))
                    as i16;
            }
            // Take the excitation of the subframe with the highest gain.
            let mut max_gain_q16 = 0;
            let mut loudest = 0;
            for (i, &gain) in control.gains_q16[..self.nb_subfr].iter().enumerate() {
                if gain > max_gain_q16 {
                    max_gain_q16 = gain;
                    loudest = i;
                }
            }
            cng.exc_buf_q14
                .copy_within(0..(self.nb_subfr - 1) * subfr, subfr);
            cng.exc_buf_q14[..subfr]
                .copy_from_slice(&self.exc_q14[loudest * subfr..(loudest + 1) * subfr]);
            // Smooth the gains.
            for &gain in &control.gains_q16[..self.nb_subfr] {
                cng.smth_gain_q16 += smulwb(gain - cng.smth_gain_q16, GAIN_SMTH_Q16);
                // Adapt faster to a subframe 3 dB quieter than the estimate.
                if smulww(cng.smth_gain_q16, GAIN_SMTH_THRESHOLD_Q16) > gain {
                    cng.smth_gain_q16 = gain;
                }
            }
        }

        if self.loss_cnt == 0 {
            cng.synth_state[..order].fill(0);
            return;
        }

        // Comfort noise for a lost frame, at the energy concealment leaves out.
        let mut gain_q16 = smulww(self.plc.rand_scale_q14.into(), self.plc.prev_gain_q16[1]);
        if gain_q16 >= 1 << 21 || cng.smth_gain_q16 > 1 << 23 {
            gain_q16 = smultt(gain_q16, gain_q16);
            gain_q16 = smultt(cng.smth_gain_q16, cng.smth_gain_q16) - (gain_q16 << 5);
            gain_q16 = sqrt_approx(gain_q16) << 16;
        } else {
            gain_q16 = smulww(gain_q16, gain_q16);
            gain_q16 = smulww(cng.smth_gain_q16, cng.smth_gain_q16) - (gain_q16 << 5);
            gain_q16 = sqrt_approx(gain_q16) << 8;
        }
        let gain_q10 = gain_q16 >> 6;

        let len = frame.len();
        let mut sig_q14 = [0i32; MAX_FRAME_LENGTH + MAX_LPC_ORDER];
        let mut mask = BUF_MASK_MAX;
        while mask > len {
            mask >>= 1;
        }
        let mut seed = cng.rand_seed;
        for sig in &mut sig_q14[MAX_LPC_ORDER..MAX_LPC_ORDER + len] {
            seed = rand(seed);
            *sig = cng.exc_buf_q14[(seed >> 24) as usize & mask];
        }
        cng.rand_seed = seed;

        let a_q12 = nlsf::to_lpc(&cng.smth_nlsf_q15[..order]);
        sig_q14[..MAX_LPC_ORDER].copy_from_slice(&cng.synth_state);
        for (i, out) in frame.iter_mut().enumerate() {
            // Starting at half the order avoids a bias, as silk_SMLAWB rounds toward minus infinity.
            let mut pred_q10 = (order >> 1) as i32;
            for (j, &a) in a_q12[..order].iter().enumerate() {
                pred_q10 = smlawb(pred_q10, sig_q14[MAX_LPC_ORDER + i - 1 - j], a.into());
            }
            let s = add_sat32(sig_q14[MAX_LPC_ORDER + i], lshift_sat32(pred_q10, 4));
            sig_q14[MAX_LPC_ORDER + i] = s;
            let noise = sat16(rshift_round(smulww(s, gain_q10), 8));
            *out = sat16(i32::from(*out) + i32::from(noise));
        }
        cng.synth_state
            .copy_from_slice(&sig_q14[len..len + MAX_LPC_ORDER]);
    }
}

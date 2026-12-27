// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Voice activity detection, from silk/VAD.c, ana_filt_bank_1.c, and sigm_Q15.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::MAX_FRAME_LENGTH;
use super::super::fixed::{
    add_pos_sat32, lin2log, rshift_round, sat16, smlabb, smlawb, smulwb, smulww, sqrt_approx,
};
use super::VAD_N_BANDS;

/// `VAD_INTERNAL_SUBFRAMES_LOG2`.
const INTERNAL_SUBFRAMES_LOG2: usize = 2;
/// `VAD_INTERNAL_SUBFRAMES`.
const INTERNAL_SUBFRAMES: usize = 1 << INTERNAL_SUBFRAMES_LOG2;
/// `VAD_NOISE_LEVEL_SMOOTH_COEF_Q16`.
const NOISE_LEVEL_SMOOTH_COEF_Q16: i32 = 1024;
/// `VAD_NOISE_LEVELS_BIAS`.
const NOISE_LEVELS_BIAS: i32 = 50;
/// `VAD_NEGATIVE_OFFSET_Q5`: the sigmoid is 0 at -128.
const NEGATIVE_OFFSET_Q5: i32 = 128;
/// `VAD_SNR_FACTOR_Q16`.
const SNR_FACTOR_Q16: i32 = 45000;
/// `VAD_SNR_SMOOTH_COEF_Q18`.
const SNR_SMOOTH_COEF_Q18: i32 = 4096;
/// Weights of each band's SNR in the tilt measure.
const TILT_WEIGHTS: [i32; VAD_N_BANDS] = [30000, 6000, -12000, -12000];

/// `silk_VAD_state`.
#[derive(Clone, Debug)]
pub(super) struct State {
    ana_state: [i32; 2],
    ana_state1: [i32; 2],
    ana_state2: [i32; 2],
    xnrg_subfr: [i32; VAD_N_BANDS],
    nrg_ratio_smth_q8: [i32; VAD_N_BANDS],
    hp_state: i16,
    nl: [i32; VAD_N_BANDS],
    inv_nl: [i32; VAD_N_BANDS],
    noise_level_bias: [i32; VAD_N_BANDS],
    counter: i32,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

/// What [`State::analyze`] measures of a frame.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Activity {
    pub speech_activity_q8: i32,
    pub input_tilt_q15: i32,
    pub input_quality_bands_q15: [i32; VAD_N_BANDS],
}

impl State {
    /// `silk_VAD_Init`.
    pub fn new() -> Self {
        // Approximately pink noise levels, inversely proportional to frequency.
        let noise_level_bias: [i32; VAD_N_BANDS] =
            std::array::from_fn(|b| (NOISE_LEVELS_BIAS / (b as i32 + 1)).max(1));
        let nl = noise_level_bias.map(|bias| 100 * bias);
        Self {
            ana_state: [0; 2],
            ana_state1: [0; 2],
            ana_state2: [0; 2],
            xnrg_subfr: [0; VAD_N_BANDS],
            // 20 dB SNR.
            nrg_ratio_smth_q8: [100 * 256; VAD_N_BANDS],
            hp_state: 0,
            nl,
            inv_nl: nl.map(|nl| i32::MAX / nl),
            noise_level_bias,
            counter: 15,
        }
    }

    /// `silk_VAD_GetSA_Q8`: the speech activity of `input`, one frame at `fs_khz`.
    pub fn analyze(&mut self, input: &[i16], fs_khz: usize) -> Activity {
        let frame_length = input.len();
        debug_assert!(frame_length <= MAX_FRAME_LENGTH && frame_length.is_multiple_of(8));

        // Split into four bands: 0-1, 1-2, 2-4, and 4-8 kHz at 16 kHz. C keeps them in one buffer.
        let decimated_framelength1 = frame_length >> 1;
        let decimated_framelength2 = frame_length >> 2;
        let decimated_framelength = frame_length >> 3;
        let mut low = [0i16; MAX_FRAME_LENGTH / 2];
        let mut low2 = [0i16; MAX_FRAME_LENGTH / 4];
        let mut x0 = [0i16; MAX_FRAME_LENGTH / 8];
        let mut x1 = [0i16; MAX_FRAME_LENGTH / 8];
        let mut x2 = [0i16; MAX_FRAME_LENGTH / 4];
        let mut x3 = [0i16; MAX_FRAME_LENGTH / 2];
        ana_filt_bank_1(
            input,
            &mut self.ana_state,
            &mut low[..decimated_framelength1],
            &mut x3[..decimated_framelength1],
        );
        ana_filt_bank_1(
            &low[..decimated_framelength1],
            &mut self.ana_state1,
            &mut low2[..decimated_framelength2],
            &mut x2[..decimated_framelength2],
        );
        ana_filt_bank_1(
            &low2[..decimated_framelength2],
            &mut self.ana_state2,
            &mut x0[..decimated_framelength],
            &mut x1[..decimated_framelength],
        );

        // High-pass the lowest band with a differentiator.
        let x0 = &mut x0[..decimated_framelength];
        x0[decimated_framelength - 1] >>= 1;
        let hp_state_tmp = x0[decimated_framelength - 1];
        for i in (1..decimated_framelength).rev() {
            x0[i - 1] >>= 1;
            x0[i] = x0[i].wrapping_sub(x0[i - 1]);
        }
        x0[0] = x0[0].wrapping_sub(self.hp_state);
        self.hp_state = hp_state_tmp;

        // The energy in each band.
        let bands: [&[i16]; VAD_N_BANDS] = [x0, &x1, &x2, &x3];
        let mut xnrg = [0i32; VAD_N_BANDS];
        for (b, band) in bands.into_iter().enumerate() {
            let decimated_framelength = frame_length >> (VAD_N_BANDS - b).min(VAD_N_BANDS - 1);
            let dec_subframe_length = decimated_framelength >> INTERNAL_SUBFRAMES_LOG2;
            // Starting from the last frame's look-ahead subframe.
            xnrg[b] = self.xnrg_subfr[b];
            let mut sum_squared = 0;
            for (s, subframe) in band[..decimated_framelength]
                .chunks_exact(dec_subframe_length)
                .take(INTERNAL_SUBFRAMES)
                .enumerate()
            {
                sum_squared = 0;
                for &x in subframe {
                    // Below `dec_subframe_length * (i16::MIN / 8)^2`, which cannot overflow.
                    let x = i32::from(x) >> 3;
                    sum_squared = smlabb(sum_squared, x, x);
                }
                xnrg[b] = if s < INTERNAL_SUBFRAMES - 1 {
                    add_pos_sat32(xnrg[b], sum_squared)
                } else {
                    // The look-ahead subframe.
                    add_pos_sat32(xnrg[b], sum_squared >> 1)
                };
            }
            self.xnrg_subfr[b] = sum_squared;
        }

        self.get_noise_levels(&xnrg);

        // The signal-plus-noise to noise ratio.
        let mut sum_squared = 0;
        let mut input_tilt = 0;
        let mut nrg_to_noise_ratio_q8 = [0i32; VAD_N_BANDS];
        for b in 0..VAD_N_BANDS {
            let speech_nrg = xnrg[b] - self.nl[b];
            if speech_nrg > 0 {
                // Divide with enough resolution.
                nrg_to_noise_ratio_q8[b] = if (xnrg[b] as u32) & 0xff80_0000 == 0 {
                    (xnrg[b] << 8) / (self.nl[b] + 1)
                } else {
                    xnrg[b] / ((self.nl[b] >> 8) + 1)
                };
                let mut snr_q7 = lin2log(nrg_to_noise_ratio_q8[b]) - 8 * 128;
                // Q14.
                sum_squared = smlabb(sum_squared, snr_q7, snr_q7);
                if speech_nrg < 1 << 20 {
                    // Scale the SNR down for small subband speech energies.
                    snr_q7 = smulwb(sqrt_approx(speech_nrg) << 6, snr_q7);
                }
                input_tilt = smlawb(input_tilt, TILT_WEIGHTS[b], snr_q7);
            } else {
                nrg_to_noise_ratio_q8[b] = 256;
            }
        }
        // The mean of squares, in Q14.
        let sum_squared = sum_squared / VAD_N_BANDS as i32;
        // The root mean square in dB, in Q7.
        let snr_db_q7 = (3 * sqrt_approx(sum_squared)) as i16;

        // Speech probability.
        let mut sa_q15 = sigm_q15(smulwb(SNR_FACTOR_Q16, snr_db_q7.into()) - NEGATIVE_OFFSET_Q5);
        let input_tilt_q15 = (sigm_q15(input_tilt) - 16384) << 1;

        // Scale the speech probability by the power, weighting higher bands more.
        let mut speech_nrg = 0;
        for (b, (&xnrg, &nl)) in xnrg.iter().zip(&self.nl).enumerate() {
            speech_nrg += (b as i32 + 1) * ((xnrg - nl) >> 4);
        }
        if frame_length == 20 * fs_khz {
            speech_nrg >>= 1;
        }
        if speech_nrg <= 0 {
            sa_q15 >>= 1;
        } else if speech_nrg < 16384 {
            let speech_nrg = sqrt_approx(speech_nrg << 16);
            sa_q15 = smulwb(32768 + speech_nrg, sa_q15);
        }
        let speech_activity_q8 = (sa_q15 >> 7).min(u8::MAX.into());

        // Smooth each band's energy to noise ratio, and its quality.
        let mut smooth_coef_q16 = smulwb(SNR_SMOOTH_COEF_Q18, smulwb(sa_q15, sa_q15));
        if frame_length == 10 * fs_khz {
            smooth_coef_q16 >>= 1;
        }
        let mut input_quality_bands_q15 = [0; VAD_N_BANDS];
        for (b, quality) in input_quality_bands_q15.iter_mut().enumerate() {
            let smth = &mut self.nrg_ratio_smth_q8[b];
            *smth = smlawb(*smth, nrg_to_noise_ratio_q8[b] - *smth, smooth_coef_q16);
            let snr_q7 = 3 * (lin2log(*smth) - 8 * 128);
            // sigmoid(0.25 * (SNR_dB - 16))
            *quality = sigm_q15((snr_q7 - 16 * 128) >> 4);
        }

        Activity {
            speech_activity_q8,
            input_tilt_q15,
            input_quality_bands_q15,
        }
    }

    /// `silk_VAD_GetNoiseLevels`: update the noise level estimates from the band energies `x`.
    fn get_noise_levels(&mut self, x: &[i32; VAD_N_BANDS]) {
        // Smooth faster for the first 20 seconds.
        let min_coef = if self.counter < 1000 {
            let min_coef = i32::from(i16::MAX) / ((self.counter >> 4) + 1);
            self.counter += 1;
            min_coef
        } else {
            0
        };

        for (k, &x) in x.iter().enumerate() {
            let nl = self.nl[k];
            let nrg = add_pos_sat32(x, self.noise_level_bias[k]);
            let inv_nrg = i32::MAX / nrg;

            // Update less when the subband energy is high.
            let coef = if nrg > nl << 3 {
                NOISE_LEVEL_SMOOTH_COEF_Q16 >> 3
            } else if nrg < nl {
                NOISE_LEVEL_SMOOTH_COEF_Q16
            } else {
                smulwb(smulww(inv_nrg, nl), NOISE_LEVEL_SMOOTH_COEF_Q16 << 1)
            }
            .max(min_coef);

            // Smooth the inverse energies, then invert again, keeping 7 bits of headroom.
            self.inv_nl[k] = smlawb(self.inv_nl[k], inv_nrg - self.inv_nl[k], coef);
            self.nl[k] = (i32::MAX / self.inv_nl[k]).min(0x00ff_ffff);
        }
    }
}

/// `silk_ana_filt_bank_1`: split `input` into decimated low and high bands with first-order allpass
/// filters.
fn ana_filt_bank_1(input: &[i16], s: &mut [i32; 2], out_l: &mut [i16], out_h: &mut [i16]) {
    const A_FB1_20: i32 = 5394 << 1;
    // `(opus_int16)(20623 << 1)`.
    const A_FB1_21: i32 = -24290;
    // In Q10.
    for ((pair, low), high) in input.as_chunks::<2>().0.iter().zip(out_l).zip(out_h) {
        // The allpass section for the even sample.
        let in32 = i32::from(pair[0]) << 10;
        let y = in32 - s[0];
        let x = smlawb(y, y, A_FB1_21);
        let out_1 = s[0] + x;
        s[0] = in32 + x;

        // The allpass section for the odd sample.
        let in32 = i32::from(pair[1]) << 10;
        let y = in32 - s[1];
        let x = smulwb(y, A_FB1_20);
        let out_2 = s[1] + x;
        s[1] = in32 + x;

        *low = sat16(rshift_round(out_2 + out_1, 11));
        *high = sat16(rshift_round(out_2 - out_1, 11));
    }
}

/// `silk_sigm_Q15`: an approximate sigmoid of a Q5 input, in Q15.
fn sigm_q15(in_q5: i32) -> i32 {
    const SLOPE_Q10: [i32; 6] = [237, 153, 73, 30, 12, 7];
    const POS_Q15: [i32; 6] = [16384, 23955, 28861, 31213, 32178, 32548];
    const NEG_Q15: [i32; 6] = [16384, 8812, 3906, 1554, 589, 219];
    if in_q5 < 0 {
        let in_q5 = -in_q5;
        if in_q5 >= 6 * 32 {
            return 0;
        }
        // Linear interpolation of the table.
        let ind = (in_q5 >> 5) as usize;
        NEG_Q15[ind] - SLOPE_Q10[ind] * (in_q5 & 0x1f)
    } else {
        if in_q5 >= 6 * 32 {
            return 32767;
        }
        let ind = (in_q5 >> 5) as usize;
        POS_Q15[ind] + SLOPE_Q10[ind] * (in_q5 & 0x1f)
    }
}

// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! One channel's decoder state and frame decoding, from silk/init_decoder.c,
//! decoder_set_fs.c, decode_frame.c, decode_indices.c, decode_parameters.c, decode_pitch.c,
//! decode_core.c, and gain_quant.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::fixed::{
    add_sat32, div32_varq, inverse32_varq, limit, log2lin, lshift_sat32, rand, rshift_round, sat16,
    smlawb, smulwb, smulww,
};
use super::resampler::Resampler;
use super::tables::*;
use super::{
    LTP_ORDER, MAX_FRAME_LENGTH, MAX_FRAMES_PER_PACKET, MAX_LPC_ORDER, MAX_LTP_MEM_LENGTH,
    MAX_NB_SUBFR, MAX_SUB_FRAME_LENGTH, Rate,
};
use super::{cng, lpc, nlsf, plc, pulses, range};

/// `BWE_AFTER_LOSS_Q16`: the bandwidth expansion after a loss.
const BWE_AFTER_LOSS_Q16: i32 = 63570;
/// `QUANT_LEVEL_ADJUST_Q10`.
pub(super) const QUANT_LEVEL_ADJUST_Q10: i32 = 80;
const NLSF_QUANT_MAX_AMPLITUDE: usize = 4;
pub(super) const N_LEVELS_QGAIN: i32 = 64;
pub(super) const MIN_DELTA_GAIN_QUANT: i32 = -4;
pub(super) const MAX_DELTA_GAIN_QUANT: i32 = 36;
/// `((MIN_QGAIN_DB * 128) / 6 + 16 * 128)`, for a minimum of 2 dB.
pub(super) const GAIN_OFFSET: i32 = 2090;
/// `INV_SCALE_Q16`, for 64 levels from 2 to 88 dB.
pub(super) const GAIN_INV_SCALE_Q16: i32 = 1_907_825;

/// What a frame codes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::codec) enum SignalType {
    #[default]
    Inactive,
    Unvoiced,
    Voiced,
}

impl SignalType {
    /// Whether the frame is voiced, as an index into tables split that way.
    pub fn voiced_index(self) -> usize {
        usize::from(self == Self::Voiced)
    }
}

/// How a frame's parameters depend on the previous frame's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Coding {
    Independent,
    IndependentNoLtpScaling,
    Conditional,
}

/// A frame's quantization indices.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Indices {
    pub gains: [i8; MAX_NB_SUBFR],
    pub ltp: [i8; MAX_NB_SUBFR],
    pub nlsf: [i8; MAX_LPC_ORDER + 1],
    pub lag: i16,
    pub contour: i8,
    pub signal_type: SignalType,
    pub quant_offset_type: usize,
    pub nlsf_interp_q2: i8,
    pub per_index: usize,
    pub ltp_scale: usize,
    pub seed: i8,
}

/// The parameters a frame decodes to.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FrameControl {
    pub pitch_l: [i32; MAX_NB_SUBFR],
    pub gains_q16: [i32; MAX_NB_SUBFR],
    /// Interpolated coefficients for the first half, then the frame's own.
    pub pred_coef_q12: [[i16; MAX_LPC_ORDER]; 2],
    pub ltp_coef_q14: [i16; LTP_ORDER * MAX_NB_SUBFR],
    pub ltp_scale_q14: i32,
}

/// One channel's decoder state.
#[derive(Clone, Debug)]
pub(super) struct Channel {
    pub prev_gain_q16: i32,
    pub exc_q14: [i32; MAX_FRAME_LENGTH],
    pub slpc_q14_buf: [i32; MAX_LPC_ORDER],
    pub out_buf: [i16; MAX_FRAME_LENGTH + 2 * MAX_SUB_FRAME_LENGTH],
    pub lag_prev: i32,
    pub last_gain_index: i8,
    /// The internal rate, once a frame has set one.
    pub rate: Option<Rate>,
    fs_api_hz: i32,
    pub nb_subfr: usize,
    pub prev_nlsf_q15: [i16; MAX_LPC_ORDER],
    pub first_frame_after_reset: bool,
    pub frames_decoded: usize,
    pub frames_per_packet: usize,
    ec_prev_signal_type: SignalType,
    ec_prev_lag_index: i16,
    pub vad_flags: [bool; MAX_FRAMES_PER_PACKET],
    pub lbrr_flag: bool,
    pub lbrr_flags: [bool; MAX_FRAMES_PER_PACKET],
    pub resampler: Option<Resampler>,
    pub indices: Indices,
    pub cng: cng::State,
    pub loss_cnt: i32,
    pub prev_signal_type: SignalType,
    pub plc: plc::State,
}

impl Channel {
    /// A channel that has decoded nothing yet.
    pub fn new() -> Self {
        let mut channel = Self {
            prev_gain_q16: 65536,
            exc_q14: [0; MAX_FRAME_LENGTH],
            slpc_q14_buf: [0; MAX_LPC_ORDER],
            out_buf: [0; MAX_FRAME_LENGTH + 2 * MAX_SUB_FRAME_LENGTH],
            lag_prev: 0,
            last_gain_index: 0,
            rate: None,
            fs_api_hz: 0,
            nb_subfr: 0,
            prev_nlsf_q15: [0; MAX_LPC_ORDER],
            first_frame_after_reset: true,
            frames_decoded: 0,
            frames_per_packet: 0,
            ec_prev_signal_type: SignalType::Inactive,
            ec_prev_lag_index: 0,
            vad_flags: [false; MAX_FRAMES_PER_PACKET],
            lbrr_flag: false,
            lbrr_flags: [false; MAX_FRAMES_PER_PACKET],
            resampler: None,
            indices: Indices::default(),
            cng: cng::State::default(),
            loss_cnt: 0,
            prev_signal_type: SignalType::Inactive,
            plc: plc::State::default(),
        };
        channel.cng_reset();
        channel.plc_reset();
        channel
    }

    pub fn fs_khz(&self) -> usize {
        self.rate.map_or(0, Rate::khz)
    }

    pub fn subfr_length(&self) -> usize {
        5 * self.fs_khz()
    }

    pub fn frame_length(&self) -> usize {
        self.nb_subfr * self.subfr_length()
    }

    pub fn ltp_mem_length(&self) -> usize {
        20 * self.fs_khz()
    }

    pub fn lpc_order(&self) -> usize {
        match self.rate {
            None => 0,
            Some(Rate::Khz8 | Rate::Khz12) => 10,
            Some(Rate::Khz16) => 16,
        }
    }

    fn codebook(&self) -> &'static nlsf::Codebook {
        match self.rate {
            Some(Rate::Khz16) => &nlsf::WB,
            _ => &nlsf::NB_MB,
        }
    }

    /// Switch to the internal `rate` and output `api_hz`, after [`Self::nb_subfr`] is set.
    pub fn set_rate(&mut self, rate: Rate, api_hz: i32) {
        if self.rate != Some(rate) || self.fs_api_hz != api_hz {
            self.resampler = Some(Resampler::new(rate.hz(), api_hz, false));
            self.fs_api_hz = api_hz;
        }
        if self.rate != Some(rate) {
            self.first_frame_after_reset = true;
            self.lag_prev = 100;
            self.last_gain_index = 10;
            self.prev_signal_type = SignalType::Inactive;
            self.out_buf.fill(0);
            self.slpc_q14_buf = [0; MAX_LPC_ORDER];
            self.rate = Some(rate);
        }
    }

    /// Resample `input` to the output rate.
    pub fn resample(&mut self, out: &mut [i16], input: &[i16]) {
        self.resampler
            .as_mut()
            .expect("decoding sets the rate first")
            .process(out, input);
    }

    /// Decode a frame from `range`, or conceal a lost one, into `out`, returning its length.
    pub fn decode_frame(
        &mut self,
        range: Option<&mut range::Decoder<'_>>,
        out: &mut [i16],
        coding: Coding,
        redundant: bool,
    ) -> usize {
        let len = self.frame_length();
        let out = &mut out[..len];
        let mut control = FrameControl::default();
        match range {
            Some(range) => {
                let mut pulses = [0i16; MAX_FRAME_LENGTH];
                self.decode_indices(range, self.frames_decoded, redundant, coding);
                pulses::decode(
                    range,
                    &mut pulses,
                    self.indices.signal_type,
                    self.indices.quant_offset_type,
                    len,
                );
                self.decode_parameters(&mut control, coding);
                self.decode_core(&mut control, out, &pulses);
                self.update_out_buf(out);
                self.plc(&mut control, out, false);
                self.loss_cnt = 0;
                self.prev_signal_type = self.indices.signal_type;
                self.first_frame_after_reset = false;
            }
            None => {
                self.plc(&mut control, out, true);
                self.update_out_buf(out);
            }
        }
        self.cng(&control, out);
        self.plc_glue_frames(out);
        self.lag_prev = control.pitch_l[self.nb_subfr - 1];
        len
    }

    /// Parse and discard a redundant (LBRR) frame.
    pub fn skip_redundant_frame(
        &mut self,
        range: &mut range::Decoder<'_>,
        frame: usize,
        coding: Coding,
    ) {
        let mut pulses = [0i16; MAX_FRAME_LENGTH];
        self.decode_indices(range, frame, true, coding);
        let len = self.frame_length();
        pulses::decode(
            range,
            &mut pulses,
            self.indices.signal_type,
            self.indices.quant_offset_type,
            len,
        );
    }

    /// Shift `frame` into the output history.
    fn update_out_buf(&mut self, frame: &[i16]) {
        let keep = self.ltp_mem_length() - frame.len();
        self.out_buf.copy_within(frame.len()..frame.len() + keep, 0);
        self.out_buf[keep..keep + frame.len()].copy_from_slice(frame);
    }

    /// Decode the side information.
    pub(super) fn decode_indices(
        &mut self,
        range: &mut range::Decoder<'_>,
        frame: usize,
        redundant: bool,
        coding: Coding,
    ) {
        let codebook = self.codebook();
        let indices = &mut self.indices;
        let ix = if redundant || self.vad_flags[frame] {
            range.icdf(&TYPE_OFFSET_VAD_ICDF, 8) + 2
        } else {
            range.icdf(&TYPE_OFFSET_NO_VAD_ICDF, 8)
        };
        indices.signal_type = match ix >> 1 {
            0 => SignalType::Inactive,
            1 => SignalType::Unvoiced,
            _ => SignalType::Voiced,
        };
        indices.quant_offset_type = ix & 1;

        // Gains: the first conditionally or in two stages, the rest as deltas.
        if coding == Coding::Conditional {
            indices.gains[0] = range.icdf(&DELTA_GAIN_ICDF, 8) as i8;
        } else {
            indices.gains[0] = (range.icdf(&GAIN_ICDF[indices.signal_type as usize], 8) << 3) as i8;
            indices.gains[0] += range.icdf(&UNIFORM8_ICDF, 8) as i8;
        }
        for gain in &mut indices.gains[1..self.nb_subfr] {
            *gain = range.icdf(&DELTA_GAIN_ICDF, 8) as i8;
        }

        // NLSFs.
        let first = range.icdf(
            &codebook.cb1_icdf[indices.signal_type.voiced_index() * codebook.vectors..],
            8,
        );
        indices.nlsf[0] = first as i8;
        let (ec_ix, _) = codebook.unpack(first);
        for (i, &ec) in ec_ix[..codebook.order].iter().enumerate() {
            let mut ix = range.icdf(&codebook.ec_icdf[ec..], 8) as i32;
            if ix == 0 {
                ix -= range.icdf(&NLSF_EXT_ICDF, 8) as i32;
            } else if ix == 2 * NLSF_QUANT_MAX_AMPLITUDE as i32 {
                ix += range.icdf(&NLSF_EXT_ICDF, 8) as i32;
            }
            indices.nlsf[i + 1] = (ix - NLSF_QUANT_MAX_AMPLITUDE as i32) as i8;
        }
        indices.nlsf_interp_q2 = if self.nb_subfr == MAX_NB_SUBFR {
            range.icdf(&NLSF_INTERPOLATION_FACTOR_ICDF, 8) as i8
        } else {
            4
        };

        if indices.signal_type == SignalType::Voiced {
            // Pitch lag, as a delta from the previous frame's when it can be.
            let mut absolute = true;
            if coding == Coding::Conditional && self.ec_prev_signal_type == SignalType::Voiced {
                let delta = range.icdf(&PITCH_DELTA_ICDF, 8) as i16;
                if delta > 0 {
                    // C narrows the sum to 16 bits, so a hostile run of deltas wraps.
                    indices.lag = self.ec_prev_lag_index.wrapping_add(delta - 9);
                    absolute = false;
                }
            }
            if absolute {
                let fs_khz = self.rate.map_or(0, Rate::khz);
                let low_bits: &[u8] = match self.rate {
                    Some(Rate::Khz16) => &UNIFORM8_ICDF,
                    Some(Rate::Khz12) => &UNIFORM6_ICDF,
                    _ => &UNIFORM4_ICDF,
                };
                indices.lag = (range.icdf(&PITCH_LAG_ICDF, 8) * (fs_khz >> 1)) as i16;
                indices.lag += range.icdf(low_bits, 8) as i16;
            }
            self.ec_prev_lag_index = indices.lag;
            let contour: &[u8] = match (self.rate, self.nb_subfr) {
                (Some(Rate::Khz8), MAX_NB_SUBFR) => &PITCH_CONTOUR_NB_ICDF,
                (Some(Rate::Khz8), _) => &PITCH_CONTOUR_10_MS_NB_ICDF,
                (_, MAX_NB_SUBFR) => &PITCH_CONTOUR_ICDF,
                _ => &PITCH_CONTOUR_10_MS_ICDF,
            };
            indices.contour = range.icdf(contour, 8) as i8;

            // LTP gains.
            indices.per_index = range.icdf(&LTP_PER_INDEX_ICDF, 8);
            let gain_icdf: &[u8] = match indices.per_index {
                0 => &LTP_GAIN_ICDF_0,
                1 => &LTP_GAIN_ICDF_1,
                _ => &LTP_GAIN_ICDF_2,
            };
            for ltp in &mut indices.ltp[..self.nb_subfr] {
                *ltp = range.icdf(gain_icdf, 8) as i8;
            }
            indices.ltp_scale = if coding == Coding::Independent {
                range.icdf(&LTP_SCALE_ICDF, 8)
            } else {
                0
            };
        }
        self.ec_prev_signal_type = indices.signal_type;
        indices.seed = range.icdf(&UNIFORM4_ICDF, 8) as i8;
    }

    /// Dequantize the side information into `control`.
    fn decode_parameters(&mut self, control: &mut FrameControl, coding: Coding) {
        let nb_subfr = self.nb_subfr;
        let order = self.lpc_order();
        gains_dequant(
            &mut control.gains_q16[..nb_subfr],
            &self.indices.gains[..nb_subfr],
            &mut self.last_gain_index,
            coding == Coding::Conditional,
        );

        let nlsf_q15 = self.codebook().decode(&self.indices.nlsf);
        control.pred_coef_q12[1] = nlsf::to_lpc(&nlsf_q15[..order]);
        // Interpolating across a reset, such as a rate switch, conceals a first-frame loss worse.
        if self.first_frame_after_reset {
            self.indices.nlsf_interp_q2 = 4;
        }
        if self.indices.nlsf_interp_q2 < 4 {
            let mut nlsf0_q15 = [0i16; MAX_LPC_ORDER];
            let factor = i32::from(self.indices.nlsf_interp_q2);
            for ((nlsf0, &prev), &nlsf) in nlsf0_q15
                .iter_mut()
                .zip(&self.prev_nlsf_q15)
                .zip(&nlsf_q15)
                .take(order)
            {
                *nlsf0 = (i32::from(prev) + ((factor * (i32::from(nlsf) - i32::from(prev))) >> 2))
                    as i16;
            }
            control.pred_coef_q12[0] = nlsf::to_lpc(&nlsf0_q15[..order]);
        } else {
            control.pred_coef_q12[0] = control.pred_coef_q12[1];
        }
        self.prev_nlsf_q15[..order].copy_from_slice(&nlsf_q15[..order]);

        if self.loss_cnt != 0 {
            for coefs in &mut control.pred_coef_q12 {
                lpc::bwexpander(&mut coefs[..order], BWE_AFTER_LOSS_Q16);
            }
        }

        if self.indices.signal_type == SignalType::Voiced {
            self.decode_pitch(&mut control.pitch_l);
            let codebook: &[[i8; LTP_ORDER]] = match self.indices.per_index {
                0 => &LTP_GAIN_VQ_0,
                1 => &LTP_GAIN_VQ_1,
                _ => &LTP_GAIN_VQ_2,
            };
            for (coefs, &index) in control
                .ltp_coef_q14
                .as_chunks_mut::<LTP_ORDER>()
                .0
                .iter_mut()
                .zip(&self.indices.ltp[..nb_subfr])
            {
                let vector = &codebook[usize::try_from(index).expect("LTP indices are unsigned")];
                for (coef, &value) in coefs.iter_mut().zip(vector) {
                    *coef = i16::from(value) << 7;
                }
            }
            control.ltp_scale_q14 = LTP_SCALES_Q14[self.indices.ltp_scale].into();
        } else {
            control.pitch_l[..nb_subfr].fill(0);
            control.ltp_coef_q14[..LTP_ORDER * nb_subfr].fill(0);
            self.indices.per_index = 0;
            control.ltp_scale_q14 = 0;
        }
    }

    /// The pitch lag of each subframe.
    fn decode_pitch(&self, pitch_l: &mut [i32; MAX_NB_SUBFR]) {
        let fs_khz = self.fs_khz() as i32;
        let contour = usize::try_from(self.indices.contour).expect("contour indices are unsigned");
        let offset = |k: usize| -> i32 {
            let row: &[i8] = match (self.rate, self.nb_subfr) {
                (Some(Rate::Khz8), MAX_NB_SUBFR) => &CB_LAGS_STAGE2[k],
                (Some(Rate::Khz8), _) => &CB_LAGS_STAGE2_10_MS[k],
                (_, MAX_NB_SUBFR) => &CB_LAGS_STAGE3[k],
                _ => &CB_LAGS_STAGE3_10_MS[k],
            };
            row[contour].into()
        };
        let min_lag = 2 * fs_khz;
        let max_lag = 18 * fs_khz;
        let lag = min_lag + i32::from(self.indices.lag);
        for (k, pitch) in pitch_l[..self.nb_subfr].iter_mut().enumerate() {
            *pitch = limit(lag + offset(k), min_lag, max_lag);
        }
    }

    /// Inverse noise shaping quantization: long- and short-term prediction from the pulses.
    pub(super) fn decode_core(
        &mut self,
        control: &mut FrameControl,
        xq: &mut [i16],
        pulses: &[i16; MAX_FRAME_LENGTH],
    ) {
        let ltp_mem = self.ltp_mem_length();
        let subfr = self.subfr_length();
        let order = self.lpc_order();
        let mut s_ltp = [0i16; MAX_LTP_MEM_LENGTH];
        let mut s_ltp_q15 = [0i32; MAX_LTP_MEM_LENGTH + MAX_FRAME_LENGTH];
        let mut res_q14 = [0i32; MAX_SUB_FRAME_LENGTH];
        let mut s_lpc_q14 = [0i32; MAX_SUB_FRAME_LENGTH + MAX_LPC_ORDER];

        let offset_q10 = i32::from(
            QUANTIZATION_OFFSETS_Q10[self.indices.signal_type.voiced_index()]
                [self.indices.quant_offset_type],
        );
        let nlsf_interpolated = self.indices.nlsf_interp_q2 < 4;

        // The excitation, from the pulses and a pseudorandom sign.
        let mut seed = i32::from(self.indices.seed);
        for (exc, &pulse) in self.exc_q14.iter_mut().zip(pulses).take(xq.len()) {
            seed = rand(seed);
            let mut value = i32::from(pulse) << 14;
            if value > 0 {
                value -= QUANT_LEVEL_ADJUST_Q10 << 4;
            } else if value < 0 {
                value += QUANT_LEVEL_ADJUST_Q10 << 4;
            }
            value += offset_q10 << 4;
            if seed < 0 {
                value = -value;
            }
            *exc = value;
            seed = seed.wrapping_add(pulse.into());
        }

        s_lpc_q14[..MAX_LPC_ORDER].copy_from_slice(&self.slpc_q14_buf);
        let mut ltp_index = ltp_mem;
        for k in 0..self.nb_subfr {
            let a_q12 = control.pred_coef_q12[k >> 1];
            let gain_q16 = control.gains_q16[k];
            let gain_q10 = gain_q16 >> 6;
            let mut inv_gain_q31 = inverse32_varq(gain_q16, 47);

            let gain_adj_q16 = if gain_q16 != self.prev_gain_q16 {
                let adj = div32_varq(self.prev_gain_q16, gain_q16, 16);
                for s in &mut s_lpc_q14[..MAX_LPC_ORDER] {
                    *s = smulww(adj, *s);
                }
                adj
            } else {
                1 << 16
            };
            self.prev_gain_q16 = gain_q16;

            let b_q14 = &mut control.ltp_coef_q14[k * LTP_ORDER..(k + 1) * LTP_ORDER];
            let mut signal_type = self.indices.signal_type;
            // Avoid an abrupt transition from voiced concealment to unvoiced decoding.
            if self.loss_cnt != 0
                && self.prev_signal_type == SignalType::Voiced
                && signal_type != SignalType::Voiced
                && k < MAX_NB_SUBFR / 2
            {
                b_q14.fill(0);
                b_q14[LTP_ORDER / 2] = 4096;
                signal_type = SignalType::Voiced;
                control.pitch_l[k] = self.lag_prev;
            }

            let exc = &self.exc_q14[k * subfr..(k + 1) * subfr];
            let res: &[i32] = if signal_type == SignalType::Voiced {
                let lag = control.pitch_l[k] as usize;
                if k == 0 || (k == 2 && nlsf_interpolated) {
                    // Rewhiten the history with the new coefficients.
                    let start = ltp_mem - lag - order - LTP_ORDER / 2;
                    if k == 2 {
                        self.out_buf[ltp_mem..ltp_mem + 2 * subfr]
                            .copy_from_slice(&xq[..2 * subfr]);
                    }
                    lpc::analysis_filter(
                        &mut s_ltp[start..ltp_mem],
                        &self.out_buf[start + k * subfr..k * subfr + ltp_mem],
                        &a_q12[..order],
                    );
                    // The rewhitened history is unscaled.
                    if k == 0 {
                        // Scale the LTP down to reduce the dependency between packets.
                        inv_gain_q31 = smulwb(inv_gain_q31, control.ltp_scale_q14) << 2;
                    }
                    for i in 0..lag + LTP_ORDER / 2 {
                        s_ltp_q15[ltp_index - i - 1] =
                            smulwb(inv_gain_q31, s_ltp[ltp_mem - i - 1].into());
                    }
                } else if gain_adj_q16 != 1 << 16 {
                    for s in &mut s_ltp_q15[ltp_index - lag - LTP_ORDER / 2..ltp_index] {
                        *s = smulww(gain_adj_q16, *s);
                    }
                }

                // Long-term prediction.
                for (i, res) in res_q14[..subfr].iter_mut().enumerate() {
                    let center = ltp_index - lag + LTP_ORDER / 2;
                    // Starting at 2 avoids a bias, as silk_SMLAWB rounds toward minus infinity.
                    let mut pred_q13 = 2;
                    for (j, &b) in b_q14.iter().enumerate() {
                        pred_q13 = smlawb(pred_q13, s_ltp_q15[center - j], b.into());
                    }
                    *res = exc[i] + (pred_q13 << 1);
                    s_ltp_q15[ltp_index] = *res << 1;
                    ltp_index += 1;
                }
                &res_q14[..subfr]
            } else {
                exc
            };

            let out = &mut xq[k * subfr..(k + 1) * subfr];
            match order {
                10 => short_term_prediction::<10>(res, &a_q12, &mut s_lpc_q14, out, gain_q10),
                MAX_LPC_ORDER => short_term_prediction::<MAX_LPC_ORDER>(
                    res,
                    &a_q12,
                    &mut s_lpc_q14,
                    out,
                    gain_q10,
                ),
                order => unreachable!("LPC order {order}"),
            }
            s_lpc_q14.copy_within(subfr..subfr + MAX_LPC_ORDER, 0);
        }
        self.slpc_q14_buf
            .copy_from_slice(&s_lpc_q14[..MAX_LPC_ORDER]);
    }
}

/// Short-term prediction: synthesize `out` from the residual `res` through the order `ORDER`
/// filter `a_q12`, from the history at the end of `s_lpc_q14[..MAX_LPC_ORDER]` on.
fn short_term_prediction<const ORDER: usize>(
    res: &[i32],
    a_q12: &[i16; MAX_LPC_ORDER],
    s_lpc_q14: &mut [i32; MAX_SUB_FRAME_LENGTH + MAX_LPC_ORDER],
    out: &mut [i16],
    gain_q10: i32,
) {
    let a_q12: &[i16; ORDER] = a_q12[..ORDER].try_into().expect("ORDER coefficients");
    for (i, (&res, out)) in res.iter().zip(out).enumerate() {
        let history: &[i32; ORDER] = s_lpc_q14[MAX_LPC_ORDER + i - ORDER..MAX_LPC_ORDER + i]
            .try_into()
            .expect("ORDER samples");
        let mut pred_q10 = (ORDER >> 1) as i32;
        for (&s, &a) in history.iter().rev().zip(a_q12) {
            pred_q10 = smlawb(pred_q10, s, a.into());
        }
        let s = add_sat32(res, lshift_sat32(pred_q10, 4));
        s_lpc_q14[MAX_LPC_ORDER + i] = s;
        *out = sat16(rshift_round(smulww(s, gain_q10), 8));
    }
}

/// Dequantize gain indices, uniform on a log scale, tracking the previous index.
pub(super) fn gains_dequant(
    gains_q16: &mut [i32],
    indices: &[i8],
    prev: &mut i8,
    conditional: bool,
) {
    for (k, (gain, &index)) in gains_q16.iter_mut().zip(indices).enumerate() {
        let mut level = i32::from(*prev);
        if k == 0 && !conditional {
            // The index may not fall more than 16 steps (about 21.8 dB).
            level = i32::from(index).max(level - 16);
        } else {
            let delta = i32::from(index) + MIN_DELTA_GAIN_QUANT;
            // Large increases take double steps, so the top level stays reachable.
            let threshold = 2 * MAX_DELTA_GAIN_QUANT - N_LEVELS_QGAIN + level;
            if delta > threshold {
                level += (delta << 1) - threshold;
            } else {
                level += delta;
            }
        }
        *prev = level.clamp(0, N_LEVELS_QGAIN - 1) as i8;
        *gain = log2lin((smulwb(GAIN_INV_SCALE_Q16, (*prev).into()) + GAIN_OFFSET).min(3967));
    }
}

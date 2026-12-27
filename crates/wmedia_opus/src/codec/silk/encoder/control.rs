// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Encoder configuration, from silk/control_codec.c, control_SNR.c,
//! control_audio_bandwidth.c, check_control_input.c, and HP_variable_cutoff.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::channel::SignalType;
use super::super::fixed::{lin2log, smlawb, smulbb, smulwb};
use super::super::resampler::Resampler;
use super::super::{Error, MAX_LPC_ORDER, MAX_NB_SUBFR};
use super::filters::TRANSITION_FRAMES;
use super::{
    Channel, Config, Control, LA_SHAPE_MS, MAX_DEL_DEC_STATES, ShapeState, X_BUF_LENGTH, dsp, nsq,
};

/// `MIN_LPC_ORDER`: the prediction order below 16 kHz.
const MIN_LPC_ORDER: usize = 10;
/// `SILK_FIX_CONST( VARIABLE_HP_MIN_CUTOFF_HZ, 16 )`.
pub(super) const VARIABLE_HP_MIN_CUTOFF_Q16: i32 = 60 << 16;
const VARIABLE_HP_MIN_CUTOFF_HZ: i32 = 60;
const VARIABLE_HP_MAX_CUTOFF_HZ: i32 = 100;
/// `SILK_FIX_CONST( VARIABLE_HP_MAX_DELTA_FREQ, 7 )`, for 0.4.
const VARIABLE_HP_MAX_DELTA_FREQ_Q7: i32 = 51;
/// `SILK_FIX_CONST( VARIABLE_HP_SMTH_COEF1, 16 )`, for 0.1.
const VARIABLE_HP_SMTH_COEF1_Q16: i32 = 6554;
/// `SILK_FIX_CONST( WARPING_MULTIPLIER, 16 )`, for 0.015.
const WARPING_MULTIPLIER_Q16: i32 = 983;
/// `SILK_FIX_CONST( 0.2, 16 )`.
const LOSS_TO_GAIN_INCREASE_Q16: i32 = 13107;
/// The 20 ms of input history pitch analysis keeps, plus the shaping look-ahead, at 48 kHz.
const MAX_API_BUF_SAMPLES: usize = (2 * 20 + LA_SHAPE_MS) * 48;

/// SNR targets divided by 21 per 400 bps above 4 kb/s, for 8 kHz.
const TARGET_RATE_NB_21: [u8; 107] = [
    0, 15, 39, 52, 61, 68, 74, 79, 84, 88, 92, 95, 99, 102, 105, 108, 111, 114, 117, 119, 122, 124,
    126, 129, 131, 133, 135, 137, 139, 142, 143, 145, 147, 149, 151, 153, 155, 157, 158, 160, 162,
    163, 165, 167, 168, 170, 171, 173, 174, 176, 177, 179, 180, 182, 183, 185, 186, 187, 189, 190,
    192, 193, 194, 196, 197, 199, 200, 201, 203, 204, 205, 207, 208, 209, 211, 212, 213, 215, 216,
    217, 219, 220, 221, 223, 224, 225, 227, 228, 230, 231, 232, 234, 235, 236, 238, 239, 241, 242,
    243, 245, 246, 248, 249, 250, 252, 253, 255,
];

/// SNR targets divided by 21 per 400 bps above 4 kb/s, for 12 kHz.
const TARGET_RATE_MB_21: [u8; 155] = [
    0, 0, 28, 43, 52, 59, 65, 70, 74, 78, 81, 85, 87, 90, 93, 95, 98, 100, 102, 105, 107, 109, 111,
    113, 115, 116, 118, 120, 122, 123, 125, 127, 128, 130, 131, 133, 134, 136, 137, 138, 140, 141,
    143, 144, 145, 147, 148, 149, 151, 152, 153, 154, 156, 157, 158, 159, 160, 162, 163, 164, 165,
    166, 167, 168, 169, 171, 172, 173, 174, 175, 176, 177, 178, 179, 180, 181, 182, 183, 184, 185,
    186, 187, 188, 188, 189, 190, 191, 192, 193, 194, 195, 196, 197, 198, 199, 200, 201, 202, 203,
    203, 204, 205, 206, 207, 208, 209, 210, 211, 212, 213, 214, 214, 215, 216, 217, 218, 219, 220,
    221, 222, 223, 224, 224, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 235, 236, 236, 237,
    238, 239, 240, 241, 242, 243, 244, 245, 246, 247, 248, 249, 250, 251, 252, 253, 254, 255,
];

/// SNR targets divided by 21 per 400 bps above 4 kb/s, for 16 kHz.
const TARGET_RATE_WB_21: [u8; 191] = [
    0, 0, 0, 8, 29, 41, 49, 56, 62, 66, 70, 74, 77, 80, 83, 86, 88, 91, 93, 95, 97, 99, 101, 103,
    105, 107, 108, 110, 112, 113, 115, 116, 118, 119, 121, 122, 123, 125, 126, 127, 129, 130, 131,
    132, 134, 135, 136, 137, 138, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152,
    153, 154, 156, 157, 158, 159, 159, 160, 161, 162, 163, 164, 165, 166, 167, 168, 169, 170, 171,
    171, 172, 173, 174, 175, 176, 177, 177, 178, 179, 180, 181, 181, 182, 183, 184, 185, 185, 186,
    187, 188, 189, 189, 190, 191, 192, 192, 193, 194, 195, 195, 196, 197, 198, 198, 199, 200, 200,
    201, 202, 203, 203, 204, 205, 206, 206, 207, 208, 209, 209, 210, 211, 211, 212, 213, 214, 214,
    215, 216, 216, 217, 218, 219, 219, 220, 221, 221, 222, 223, 224, 224, 225, 226, 226, 227, 228,
    229, 229, 230, 231, 232, 232, 233, 234, 234, 235, 236, 237, 237, 238, 239, 240, 240, 241, 242,
    243, 243, 244, 245, 246, 246, 247, 248, 249, 249, 250, 251, 252, 253, 255,
];

/// `check_control_input`: reject control values the encoder does not support.
pub(super) fn check_control_input(control: &Control) -> Result<(), Error> {
    let internal = |hz: i32| [8000, 12000, 16000].contains(&hz);
    if ![8000, 12000, 16000, 24000, 32000, 44100, 48000].contains(&control.api_sample_rate)
        || !internal(control.desired_internal_sample_rate)
        || !internal(control.max_internal_sample_rate)
        || !internal(control.min_internal_sample_rate)
        || control.min_internal_sample_rate > control.desired_internal_sample_rate
        || control.max_internal_sample_rate < control.desired_internal_sample_rate
        || control.min_internal_sample_rate > control.max_internal_sample_rate
        || ![10, 20, 40, 60].contains(&control.payload_size_ms)
        || !(0..=100).contains(&control.packet_loss_percentage)
        || !(1..=2).contains(&control.api_channels)
        || !(1..=2).contains(&control.internal_channels)
        || control.internal_channels > control.api_channels
        || !(0..=10).contains(&control.complexity)
    {
        return Err(Error::BadArg);
    }
    Ok(())
}

/// `silk_control_encoder`: apply `control` to one channel, fully only at the start of a packet.
pub(super) fn control_encoder(
    ch: &mut Channel,
    control: &mut Control,
    allow_bw_switch: bool,
    force_fs_khz: usize,
) -> Result<(), Error> {
    ch.use_dtx = control.use_dtx;
    ch.use_cbr = control.use_cbr;
    ch.api_fs_hz = control.api_sample_rate;
    ch.max_internal_fs_hz = control.max_internal_sample_rate;
    ch.min_internal_fs_hz = control.min_internal_sample_rate;
    ch.desired_internal_fs_hz = control.desired_internal_sample_rate;
    ch.allow_bandwidth_switch = allow_bw_switch;

    if ch.controlled_since_last_payload && !ch.prefill {
        if ch.api_fs_hz != ch.prev_api_fs_hz && ch.config.fs_khz > 0 {
            // The API rate changed in the middle of a packet.
            setup_resamplers(ch, ch.config.fs_khz)?;
        }
        return Ok(());
    }

    // No frames of this packet are coded yet.
    let mut fs_khz = control_audio_bandwidth(ch, control);
    if force_fs_khz != 0 {
        fs_khz = force_fs_khz;
    }
    setup_resamplers(ch, fs_khz)?;
    setup_fs(ch, fs_khz, control.payload_size_ms);
    setup_complexity(&mut ch.config, control.complexity);
    ch.packet_loss_perc = control.packet_loss_percentage;
    setup_lbrr(ch, control);
    ch.controlled_since_last_payload = true;
    Ok(())
}

/// `silk_resampler_init`: a resampler between an API rate and an internal rate, in the
/// direction `for_encoder` names, or [`Error::BadArg`] for a rate SILK does not resample.
fn new_resampler(in_hz: i32, out_hz: i32, for_encoder: bool) -> Result<Resampler, Error> {
    let (api_hz, internal_hz) = if for_encoder {
        (in_hz, out_hz)
    } else {
        (out_hz, in_hz)
    };
    // check_control_input accepts 32 and 44.1 kHz, but the resampler rejects them.
    if ![8000, 12000, 16000, 24000, 48000].contains(&api_hz)
        || ![8000, 12000, 16000].contains(&internal_hz)
    {
        return Err(Error::BadArg);
    }
    Ok(Resampler::new(in_hz, out_hz, for_encoder))
}

/// `silk_setup_resamplers`: prepare the input resampler for the internal rate `fs_khz`,
/// carrying the buffered analysis history over a rate change.
fn setup_resamplers(ch: &mut Channel, fs_khz: usize) -> Result<(), Error> {
    if ch.config.fs_khz != fs_khz || ch.prev_api_fs_hz != ch.api_fs_hz {
        if ch.config.fs_khz == 0 {
            ch.resampler = Some(new_resampler(ch.api_fs_hz, fs_khz as i32 * 1000, true)?);
        } else {
            let buf_length_ms = ((ch.config.nb_subfr * 5) << 1) + LA_SHAPE_MS;
            let old_buf_samples = buf_length_ms * ch.config.fs_khz;
            let new_buf_samples = buf_length_ms * fs_khz;
            let mut x_buf_fix = [0i16; X_BUF_LENGTH];
            dsp::float2short(
                &mut x_buf_fix[..old_buf_samples],
                &ch.x_buf[..old_buf_samples],
            );

            // Resample the history up to the API rate, then down to the new internal rate.
            let mut temp =
                new_resampler(smulbb(ch.config.fs_khz as i32, 1000), ch.api_fs_hz, false)?;
            let api_buf_samples = buf_length_ms * (ch.api_fs_hz / 1000) as usize;
            let mut x_buf_api = [0i16; MAX_API_BUF_SAMPLES];
            temp.process(
                &mut x_buf_api[..api_buf_samples],
                &x_buf_fix[..old_buf_samples],
            );

            let resampler = ch.resampler.insert(new_resampler(
                ch.api_fs_hz,
                smulbb(fs_khz as i32, 1000),
                true,
            )?);
            resampler.process(
                &mut x_buf_fix[..new_buf_samples],
                &x_buf_api[..api_buf_samples],
            );
            dsp::short2float(
                &mut ch.x_buf[..new_buf_samples],
                &x_buf_fix[..new_buf_samples],
            );
        }
    }
    ch.prev_api_fs_hz = ch.api_fs_hz;
    Ok(())
}

/// `silk_setup_fs`: set the packet size and internal rate, resetting the state the rate
/// shapes when it changes. `packet_size_ms` is one [`check_control_input`] accepts.
pub(super) fn setup_fs(ch: &mut Channel, fs_khz: usize, packet_size_ms: i32) {
    let config = &mut ch.config;
    if packet_size_ms != config.packet_size_ms {
        if packet_size_ms <= 10 {
            config.n_frames_per_packet = 1;
            config.nb_subfr = if packet_size_ms == 10 { 2 } else { 1 };
            config.frame_length = packet_size_ms as usize * fs_khz;
            config.pitch_lpc_win_length = super::FIND_PITCH_LPC_WIN_MS_2_SF * fs_khz;
        } else {
            config.n_frames_per_packet = packet_size_ms as usize / 20;
            config.nb_subfr = MAX_NB_SUBFR;
            config.frame_length = 20 * fs_khz;
            config.pitch_lpc_win_length = super::FIND_PITCH_LPC_WIN_MS * fs_khz;
        }
        config.packet_size_ms = packet_size_ms;
        // Trigger a new SNR computation.
        ch.target_rate_bps = 0;
    }

    debug_assert!(matches!(fs_khz, 8 | 12 | 16));
    debug_assert!(matches!(config.nb_subfr, 2 | 4));
    if config.fs_khz != fs_khz {
        ch.shape = ShapeState::default();
        ch.nsq = nsq::State::new();
        ch.prev_nlsfq_q15 = [0; MAX_LPC_ORDER];
        ch.lp.in_lp_state = [0; 2];
        ch.input_buf_ix = 0;
        ch.n_frames_encoded = 0;
        ch.target_rate_bps = 0;

        ch.prev_lag = 100;
        ch.first_frame_after_reset = true;
        ch.shape.last_gain_index = 10;
        ch.nsq.lag_prev = 100;
        ch.nsq.prev_gain_q16 = 65536;
        ch.prev_signal_type = SignalType::Inactive;

        config.fs_khz = fs_khz;
        config.predict_lpc_order = if fs_khz == 16 {
            MAX_LPC_ORDER
        } else {
            MIN_LPC_ORDER
        };
        config.subfr_length = 5 * fs_khz;
        config.frame_length = config.subfr_length * config.nb_subfr;
        config.ltp_mem_length = 20 * fs_khz;
        config.la_pitch = super::LA_PITCH_MS * fs_khz;
        config.max_pitch_lag = 18 * fs_khz;
        config.pitch_lpc_win_length = if config.nb_subfr == MAX_NB_SUBFR {
            super::FIND_PITCH_LPC_WIN_MS * fs_khz
        } else {
            super::FIND_PITCH_LPC_WIN_MS_2_SF * fs_khz
        };
    }
    debug_assert_eq!(config.subfr_length * config.nb_subfr, config.frame_length);
}

/// `silk_setup_complexity`: the analysis and quantization effort for `complexity`, 0 to 10.
pub(super) fn setup_complexity(config: &mut Config, complexity: i32) {
    debug_assert!((0..=10).contains(&complexity));
    // Pitch complexity, threshold, pitch LPC order, shaping order, shaping look-ahead in ms,
    // delayed-decision states, NLSF interpolation, NLSF survivors, and warping.
    let (
        pe,
        threshold_q16,
        pe_order,
        shaping_order,
        la_shape_ms,
        states,
        interpolate,
        survivors,
        warping,
    ) = match complexity {
        ..1 => (0, 52429, 6, 12, 3, 1, false, 2, false),
        1 => (1, 49807, 8, 14, 5, 1, false, 3, false),
        2 => (0, 52429, 6, 12, 3, 2, false, 2, false),
        3 => (1, 49807, 8, 14, 5, 2, false, 4, false),
        4..6 => (1, 48497, 10, 16, 5, 2, true, 6, true),
        6..8 => (1, 47186, 12, 20, 5, 3, true, 8, true),
        _ => (2, 45875, 16, 24, 5, MAX_DEL_DEC_STATES, true, 16, true),
    };
    config.pitch_estimation_complexity = pe;
    config.pitch_estimation_threshold_q16 = threshold_q16;
    // No higher than the prediction order.
    config.pitch_estimation_lpc_order = pe_order.min(config.predict_lpc_order);
    config.shaping_lpc_order = shaping_order;
    config.la_shape = la_shape_ms * config.fs_khz;
    config.n_states_delayed_decision = states;
    config.use_interpolated_nlsfs = interpolate;
    config.nlsf_msvq_survivors = survivors;
    config.warping_q16 = if warping {
        config.fs_khz as i32 * WARPING_MULTIPLIER_Q16
    } else {
        0
    };
    config.shape_win_length = 5 * config.fs_khz + 2 * config.la_shape;
    config.complexity = complexity;
}

/// `silk_setup_LBRR`: whether this packet codes redundancy, and how much coarser.
fn setup_lbrr(ch: &mut Channel, control: &Control) {
    let lbrr_in_previous_packet = ch.lbrr_enabled;
    ch.lbrr_enabled = control.lbrr_coded;
    if ch.lbrr_enabled {
        ch.lbrr_gain_increases = if lbrr_in_previous_packet {
            (7 - smulwb(ch.packet_loss_perc, LOSS_TO_GAIN_INCREASE_Q16)).max(3)
        } else {
            // The previous packet had no redundancy, so it was coded at a higher rate.
            7
        };
    }
}

/// `silk_control_SNR`: set the target rate and the quantizer's SNR for it.
pub(super) fn control_snr(ch: &mut Channel, target_rate_bps: i32) {
    ch.target_rate_bps = target_rate_bps;
    let mut target_rate_bps = target_rate_bps;
    if ch.config.nb_subfr == 2 {
        target_rate_bps -= 2000 + ch.config.fs_khz as i32 / 16;
    }
    let table: &[u8] = match ch.config.fs_khz {
        8 => &TARGET_RATE_NB_21,
        12 => &TARGET_RATE_MB_21,
        _ => &TARGET_RATE_WB_21,
    };
    let id = ((target_rate_bps + 200) / 400 - 10).min(table.len() as i32 - 1);
    ch.snr_db_q7 = if id <= 0 {
        0
    } else {
        i32::from(table[id as usize]) * 21
    };
}

/// `silk_control_audio_bandwidth`: the internal rate in kHz, stepping the bandwidth switching
/// state machine.
pub(super) fn control_audio_bandwidth(ch: &mut Channel, control: &mut Control) -> usize {
    let mut orig_khz = ch.config.fs_khz as i32;
    // A bandwidth switching reset remembers the rate before it.
    if orig_khz == 0 {
        orig_khz = ch.lp.saved_fs_khz;
    }
    let mut fs_khz = orig_khz;
    let mut fs_hz = smulbb(fs_khz, 1000);
    if fs_hz == 0 {
        // Just initialized.
        fs_hz = ch.desired_internal_fs_hz.min(ch.api_fs_hz);
        fs_khz = fs_hz / 1000;
    } else if fs_hz > ch.api_fs_hz || fs_hz > ch.max_internal_fs_hz || fs_hz < ch.min_internal_fs_hz
    {
        // Never above the API rate or the maximum, nor below the minimum.
        fs_hz = ch
            .api_fs_hz
            .min(ch.max_internal_fs_hz)
            .max(ch.min_internal_fs_hz);
        fs_khz = fs_hz / 1000;
    } else {
        let lp = &mut ch.lp;
        if lp.transition_frame_no >= TRANSITION_FRAMES {
            // The transition is over.
            lp.mode = 0;
        }
        if ch.allow_bandwidth_switch || control.opus_can_switch {
            if smulbb(orig_khz, 1000) > ch.desired_internal_fs_hz {
                // Switch down.
                if lp.mode == 0 {
                    lp.transition_frame_no = TRANSITION_FRAMES;
                    lp.in_lp_state = [0; 2];
                }
                if control.opus_can_switch {
                    lp.mode = 0;
                    fs_khz = if orig_khz == 16 { 12 } else { 8 };
                } else if lp.transition_frame_no <= 0 {
                    control.switch_ready = true;
                    // Make room for redundancy.
                    control.max_bits -= control.max_bits * 5 / (control.payload_size_ms + 5);
                } else {
                    // Down, at double speed.
                    lp.mode = -2;
                }
            } else if smulbb(orig_khz, 1000) < ch.desired_internal_fs_hz {
                // Switch up.
                if control.opus_can_switch {
                    fs_khz = if orig_khz == 8 { 12 } else { 16 };
                    lp.transition_frame_no = 0;
                    lp.in_lp_state = [0; 2];
                    lp.mode = 1;
                } else if lp.mode == 0 {
                    control.switch_ready = true;
                    // Make room for redundancy.
                    control.max_bits -= control.max_bits * 5 / (control.payload_size_ms + 5);
                } else {
                    lp.mode = 1;
                }
            } else if lp.mode < 0 {
                lp.mode = 1;
            }
        }
    }
    fs_khz as usize
}

/// `silk_HP_variable_cutoff`: track the low end of the pitch range in the first channel, for
/// the Opus layer's high-pass filter.
pub(super) fn hp_variable_cutoff(ch: &mut Channel) {
    if ch.prev_signal_type != SignalType::Voiced {
        return;
    }
    // The difference in the log domain.
    let pitch_freq_hz_q16 = ((ch.config.fs_khz as i32 * 1000) << 16) / ch.prev_lag;
    let mut pitch_freq_log_q7 = lin2log(pitch_freq_hz_q16) - (16 << 7);

    // Adjust by quality.
    let quality_q15 = ch.input_quality_bands_q15[0];
    pitch_freq_log_q7 = smlawb(
        pitch_freq_log_q7,
        smulwb(-quality_q15 << 2, quality_q15),
        pitch_freq_log_q7 - (lin2log(VARIABLE_HP_MIN_CUTOFF_Q16) - (16 << 7)),
    );

    let mut delta_freq_q7 = pitch_freq_log_q7 - (ch.variable_hp_smth1_q15 >> 8);
    if delta_freq_q7 < 0 {
        // Smooth less when falling, to track close to the minimum.
        delta_freq_q7 *= 3;
    }
    // Limit the impact of pitch estimation outliers.
    delta_freq_q7 = delta_freq_q7.clamp(
        -VARIABLE_HP_MAX_DELTA_FREQ_Q7,
        VARIABLE_HP_MAX_DELTA_FREQ_Q7,
    );

    ch.variable_hp_smth1_q15 = smlawb(
        ch.variable_hp_smth1_q15,
        smulbb(ch.speech_activity_q8, delta_freq_q7),
        VARIABLE_HP_SMTH_COEF1_Q16,
    );
    ch.variable_hp_smth1_q15 = ch.variable_hp_smth1_q15.clamp(
        lin2log(VARIABLE_HP_MIN_CUTOFF_HZ) << 8,
        lin2log(VARIABLE_HP_MAX_CUTOFF_HZ) << 8,
    );
}

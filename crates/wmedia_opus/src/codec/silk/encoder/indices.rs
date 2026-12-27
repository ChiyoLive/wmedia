// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Side information encoding, from silk/encode_indices.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::MAX_NB_SUBFR;
use super::super::channel::{Indices, SignalType};
use super::super::tables::{
    DELTA_GAIN_ICDF, GAIN_ICDF, LTP_GAIN_ICDF_0, LTP_GAIN_ICDF_1, LTP_GAIN_ICDF_2,
    LTP_PER_INDEX_ICDF, LTP_SCALE_ICDF, NLSF_EXT_ICDF, NLSF_INTERPOLATION_FACTOR_ICDF,
    PITCH_DELTA_ICDF, PITCH_LAG_ICDF, TYPE_OFFSET_NO_VAD_ICDF, TYPE_OFFSET_VAD_ICDF, UNIFORM4_ICDF,
    UNIFORM8_ICDF,
};
use super::{Coding, Config, EcPrev, range};

use super::super::nlsf::QUANT_MAX_AMPLITUDE as NLSF_QUANT_MAX_AMPLITUDE;

/// An index C keeps signed but codes as a symbol.
fn symbol(index: impl Into<i32>) -> usize {
    usize::try_from(index.into()).expect("coded indices are nonnegative")
}

/// `silk_encode_indices`: encode a frame's (or a redundant frame's) side information,
/// conditioned on and updating `prev`.
pub(super) fn encode(
    range: &mut range::Encoder<'_>,
    indices: &Indices,
    config: &Config,
    prev: &mut EcPrev,
    coding: Coding,
) {
    // Signal type and quantizer offset. Redundant frames are never inactive, so the type alone
    // picks the table C picks with its `encode_LBRR` flag.
    let type_offset = 2 * indices.signal_type as usize + indices.quant_offset_type;
    debug_assert!(type_offset < 6);
    if type_offset >= 2 {
        range.icdf(type_offset - 2, &TYPE_OFFSET_VAD_ICDF, 8);
    } else {
        range.icdf(type_offset, &TYPE_OFFSET_NO_VAD_ICDF, 8);
    }

    // Gains: the first conditionally or in two stages (the 3 bits above the 3 low bits), the
    // rest as deltas.
    let gain0 = symbol(indices.gains[0]);
    if coding == Coding::Conditional {
        range.icdf(gain0, &DELTA_GAIN_ICDF, 8);
    } else {
        range.icdf(gain0 >> 3, &GAIN_ICDF[indices.signal_type as usize], 8);
        range.icdf(gain0 & 7, &UNIFORM8_ICDF, 8);
    }
    for &gain in &indices.gains[1..config.nb_subfr] {
        range.icdf(symbol(gain), &DELTA_GAIN_ICDF, 8);
    }

    // NLSFs, each residual escaping past the amplitude the codebook covers.
    let codebook = config.codebook();
    let first = symbol(indices.nlsf[0]);
    range.icdf(
        first,
        &codebook.cb1_icdf[indices.signal_type.voiced_index() * codebook.vectors..],
        8,
    );
    let (ec_ix, _) = codebook.unpack(first);
    debug_assert_eq!(codebook.order, config.predict_lpc_order);
    for (&ec, &index) in ec_ix[..codebook.order].iter().zip(&indices.nlsf[1..]) {
        let index = i32::from(index);
        let ec_icdf = &codebook.ec_icdf[ec..];
        if index >= NLSF_QUANT_MAX_AMPLITUDE {
            range.icdf(symbol(2 * NLSF_QUANT_MAX_AMPLITUDE), ec_icdf, 8);
            range.icdf(symbol(index - NLSF_QUANT_MAX_AMPLITUDE), &NLSF_EXT_ICDF, 8);
        } else if index <= -NLSF_QUANT_MAX_AMPLITUDE {
            range.icdf(0, ec_icdf, 8);
            range.icdf(symbol(-index - NLSF_QUANT_MAX_AMPLITUDE), &NLSF_EXT_ICDF, 8);
        } else {
            range.icdf(symbol(index + NLSF_QUANT_MAX_AMPLITUDE), ec_icdf, 8);
        }
    }
    if config.nb_subfr == MAX_NB_SUBFR {
        range.icdf(
            symbol(indices.nlsf_interp_q2),
            &NLSF_INTERPOLATION_FACTOR_ICDF,
            8,
        );
    }

    if indices.signal_type == SignalType::Voiced {
        // Pitch lag, as a delta from the previous frame's when it is close enough.
        let mut encode_absolute = true;
        if coding == Coding::Conditional && prev.signal_type == SignalType::Voiced {
            let mut delta = i32::from(indices.lag) - i32::from(prev.lag_index);
            if !(-8..=11).contains(&delta) {
                delta = 0;
            } else {
                delta += 9;
                encode_absolute = false;
            }
            range.icdf(symbol(delta), &PITCH_DELTA_ICDF, 8);
        }
        if encode_absolute {
            let half_khz = (config.fs_khz >> 1) as i32;
            let lag = i32::from(indices.lag);
            let high_bits = lag / half_khz;
            let low_bits = lag - high_bits * half_khz;
            range.icdf(symbol(high_bits), &PITCH_LAG_ICDF, 8);
            range.icdf(symbol(low_bits), config.pitch_lag_low_bits_icdf(), 8);
        }
        prev.lag_index = indices.lag;

        range.icdf(symbol(indices.contour), config.pitch_contour_icdf(), 8);

        // LTP gains.
        range.icdf(indices.per_index, &LTP_PER_INDEX_ICDF, 8);
        let gain_icdf: &[u8] = match indices.per_index {
            0 => &LTP_GAIN_ICDF_0,
            1 => &LTP_GAIN_ICDF_1,
            _ => &LTP_GAIN_ICDF_2,
        };
        for &ltp in &indices.ltp[..config.nb_subfr] {
            range.icdf(symbol(ltp), gain_icdf, 8);
        }

        if coding == Coding::Independent {
            range.icdf(indices.ltp_scale, &LTP_SCALE_ICDF, 8);
        }
        debug_assert!(coding == Coding::Independent || indices.ltp_scale == 0);
    }

    prev.signal_type = indices.signal_type;

    range.icdf(symbol(indices.seed), &UNIFORM4_ICDF, 8);
}

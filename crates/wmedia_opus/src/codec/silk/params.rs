// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! What the encoder and the decoder store about a frame, with silk_gains_dequant from
//! gain_quant.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::fixed::*;
use super::{MAX_LPC_ORDER, MAX_NB_SUBFR};

/// `QUANT_LEVEL_ADJUST_Q10`.
pub(super) const QUANT_LEVEL_ADJUST_Q10: i32 = 80;
/// `SILK_FIX_CONST(0.5 / STEREO_QUANT_SUB_STEPS, 16)`.
pub(super) const HALF_SUB_STEP_Q16: i32 = 6554;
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

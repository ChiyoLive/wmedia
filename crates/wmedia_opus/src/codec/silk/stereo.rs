// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Mid/side stereo decoding, from silk/stereo_decode_pred.c and stereo_MS_to_LR.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::fixed::{rshift_round, sat16, smlabb, smlawb, smulbb, smulwb};
use super::range;
use super::tables::{
    STEREO_ONLY_CODE_MID_ICDF, STEREO_PRED_JOINT_ICDF, STEREO_PRED_QUANT_Q13, UNIFORM3_ICDF,
    UNIFORM5_ICDF,
};
use super::{MAX_FRAME_LENGTH, Rate, Stereo};

/// `SILK_FIX_CONST(0.5 / STEREO_QUANT_SUB_STEPS, 16)`.
pub(super) const HALF_SUB_STEP_Q16: i32 = 6554;
/// How long the predictors interpolate from the previous frame's.
const INTERP_LEN_MS: usize = 8;

/// Decode the mid/side predictors.
pub(super) fn decode_pred(range: &mut range::Decoder<'_>) -> [i32; 2] {
    let joint = range.icdf(&STEREO_PRED_JOINT_ICDF, 8);
    let mut ix = [[0usize; 3]; 2];
    ix[0][2] = joint / 5;
    ix[1][2] = joint - 5 * ix[0][2];
    for row in &mut ix {
        row[0] = range.icdf(&UNIFORM3_ICDF, 8);
        row[1] = range.icdf(&UNIFORM5_ICDF, 8);
    }
    let mut pred_q13 = [0i32; 2];
    for (pred, row) in pred_q13.iter_mut().zip(&mut ix) {
        row[0] += 3 * row[2];
        let low_q13 = i32::from(STEREO_PRED_QUANT_Q13[row[0]]);
        let step_q13 = smulwb(
            i32::from(STEREO_PRED_QUANT_Q13[row[0] + 1]) - low_q13,
            HALF_SUB_STEP_Q16,
        );
        *pred = smlabb(low_q13, step_q13, 2 * row[1] as i32 + 1);
    }
    // Subtracting the second from the first helps when applying them.
    pred_q13[0] -= pred_q13[1];
    pred_q13
}

/// Decode whether only the mid channel is coded.
pub(super) fn decode_mid_only(range: &mut range::Decoder<'_>) -> bool {
    range.icdf(&STEREO_ONLY_CODE_MID_ICDF, 8) != 0
}

/// Convert mid/side to left/right in place, each frame preceded by two samples of history.
pub(super) fn ms_to_lr(
    state: &mut Stereo,
    mid: &mut [i16; MAX_FRAME_LENGTH + 2],
    side: &mut [i16; MAX_FRAME_LENGTH + 2],
    pred_q13: &[i32; 2],
    rate: Rate,
    frame_length: usize,
) {
    mid[..2].copy_from_slice(&state.mid);
    side[..2].copy_from_slice(&state.side);
    state
        .mid
        .copy_from_slice(&mid[frame_length..frame_length + 2]);
    state
        .side
        .copy_from_slice(&side[frame_length..frame_length + 2]);

    // Interpolate the predictors, adding the prediction to the side channel.
    let interp_len = INTERP_LEN_MS * rate.khz();
    let mut pred0_q13 = i32::from(state.pred_prev_q13[0]);
    let mut pred1_q13 = i32::from(state.pred_prev_q13[1]);
    let denom_q16 = (1 << 16) / interp_len as i32;
    let delta0_q13 = rshift_round(
        smulbb(pred_q13[0] - i32::from(state.pred_prev_q13[0]), denom_q16),
        16,
    );
    let delta1_q13 = rshift_round(
        smulbb(pred_q13[1] - i32::from(state.pred_prev_q13[1]), denom_q16),
        16,
    );
    for n in 0..frame_length {
        if n < interp_len {
            pred0_q13 += delta0_q13;
            pred1_q13 += delta1_q13;
        } else if n == interp_len {
            pred0_q13 = pred_q13[0];
            pred1_q13 = pred_q13[1];
        }
        let x1 = |i: usize| i32::from(mid[n + i]);
        let sum = ((x1(0) + x1(2)) + (x1(1) << 1)) << 9;
        let sum = smlawb(i32::from(side[n + 1]) << 8, sum, pred0_q13);
        let sum = smlawb(sum, x1(1) << 11, pred1_q13);
        side[n + 1] = sat16(rshift_round(sum, 8));
    }
    state.pred_prev_q13 = [pred_q13[0] as i16, pred_q13[1] as i16];

    for n in 1..=frame_length {
        let (m, s) = (i32::from(mid[n]), i32::from(side[n]));
        mid[n] = sat16(m + s);
        side[n] = sat16(m - s);
    }
}

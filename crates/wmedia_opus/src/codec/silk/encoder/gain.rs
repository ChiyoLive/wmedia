// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Gain quantization, from silk/gain_quant.c's encoder half.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::channel::{
    GAIN_INV_SCALE_Q16 as INV_SCALE_Q16, GAIN_OFFSET as OFFSET, MAX_DELTA_GAIN_QUANT,
    MIN_DELTA_GAIN_QUANT, N_LEVELS_QGAIN,
};
use super::super::fixed::{limit, lin2log, log2lin, smulwb};

/// `SCALE_Q16`, for 64 levels from 2 to 88 dB.
const SCALE_Q16: i32 = 2251;

/// `silk_gains_quant`: quantize each subframe's gain in `gain_q16` (in place, to the
/// dequantized gain) into `ind`, tracking the previous index `prev_ind`.
pub(super) fn quantize(ind: &mut [i8], gain_q16: &mut [i32], prev_ind: &mut i8, conditional: bool) {
    for (k, (ind, gain)) in ind.iter_mut().zip(gain_q16.iter_mut()).enumerate() {
        // Convert to log scale, scale, floor().
        *ind = smulwb(SCALE_Q16, lin2log(*gain) - OFFSET) as i8;

        // Round towards the previous quantized gain (hysteresis).
        if *ind < *prev_ind {
            *ind += 1;
        }
        *ind = limit((*ind).into(), 0, N_LEVELS_QGAIN - 1) as i8;

        let prev = i32::from(*prev_ind);
        if k == 0 && !conditional {
            // Full index.
            *ind = limit(
                (*ind).into(),
                prev + MIN_DELTA_GAIN_QUANT,
                N_LEVELS_QGAIN - 1,
            ) as i8;
            *prev_ind = *ind;
        } else {
            // Delta index.
            let mut delta = i32::from(*ind) - prev;

            // Large increases take double steps, so the top level stays reachable.
            let threshold = 2 * MAX_DELTA_GAIN_QUANT - N_LEVELS_QGAIN + prev;
            if delta > threshold {
                delta = threshold + ((delta - threshold + 1) >> 1);
            }
            delta = limit(delta, MIN_DELTA_GAIN_QUANT, MAX_DELTA_GAIN_QUANT);

            // Accumulate deltas.
            *prev_ind = if delta > threshold {
                (prev + (delta << 1) - threshold).min(N_LEVELS_QGAIN - 1) as i8
            } else {
                (prev + delta) as i8
            };

            // Shift to make nonnegative.
            *ind = (delta - MIN_DELTA_GAIN_QUANT) as i8;
        }

        // Scale and convert to linear scale; 3967 is 31 in Q7.
        *gain = log2lin((smulwb(INV_SCALE_Q16, (*prev_ind).into()) + OFFSET).min(3967));
    }
}

/// `silk_gains_ID`: a unique identifier of a gain index vector.
pub(super) fn id(ind: &[i8]) -> i32 {
    ind.iter().fold(0, |id, &ind| i32::from(ind) + (id << 8))
}

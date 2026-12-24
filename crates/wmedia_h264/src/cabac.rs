//! Context models and tables of CABAC (ITU-T H.264 §9.3) for progressive
//! 4:2:0. The arithmetic coders are part of the encoder and the decoder.
//!
//! A model holds pStateIdx in its high bits and valMPS in the lowest one.
//! Contexts 0 to 275 have their index in the standard. Those of the 8×8
//! transform, 399 to 435, follow directly as 276 to 312.
mod tables;

/// Number of context models.
pub const CONTEXTS: usize = 313;

/// Interval of the less probable symbol by pStateIdx and by bits 6 and 7 of
/// the current range.
pub const LPS: [[u8; 4]; 64] = tables::LPS;

/// Next model by the current model and the observed bin.
pub const TRANSITION: [[u8; 2]; 128] = {
    let mut next = [[0; 2]; 128];
    let mut i = 0;
    while i < 128 {
        let state = i >> 1;
        let mps = i & 1;
        next[i][mps] = 2 * tables::NEXT[state][1] + mps as u8;
        next[i][1 - mps] = 2 * tables::NEXT[state][0] + (mps ^ (state == 0) as usize) as u8;
        i += 1;
    }
    next
};

/// ctxIdxInc of significant_coeff_flag by scan position in an 8×8 block.
pub const SIGNIFICANT_8X8: [u8; 63] = [
    0, 1, 2, 3, 4, 5, 5, 4, 4, 3, 3, 4, 4, 4, 5, 5, 4, 4, 4, 4, 3, 3, 6, 7, 7, 7, 8, 9, 10, 9, 8,
    7, 7, 6, 11, 12, 13, 11, 6, 7, 8, 9, 14, 10, 9, 8, 6, 11, 12, 13, 11, 6, 9, 14, 10, 9, 11, 12,
    13, 11, 14, 10, 12,
];

/// ctxIdxInc of last_significant_coeff_flag by scan position in an 8×8 block.
pub const LAST_8X8: [u8; 63] = {
    let mut last = [0; 63];
    let mut i = 1;
    while i < 63 {
        last[i] = match i {
            0..=15 => 1,
            16..=31 => 2,
            32..=39 => 3,
            40..=47 => 4,
            48..=51 => 5,
            52..=55 => 6,
            56..=59 => 7,
            _ => 8,
        };
        i += 1;
    }
    last
};

/// Models at the start of a slice. `init` is cabac_init_idc from 0 to 2, or
/// `None` in I slices. `qp` is the luma QP of the slice.
pub fn models(init: Option<u8>, qp: u8) -> [u8; CONTEXTS] {
    let table = match init {
        None => &tables::INIT_I,
        Some(0) => &tables::INIT_P0,
        Some(1) => &tables::INIT_P1,
        Some(_) => &tables::INIT_P2,
    };
    table.map(|[m, n]| {
        let p = (((i32::from(m) * i32::from(qp.min(51))) >> 4) + i32::from(n)).clamp(1, 126) as u8;
        if p <= 63 {
            (63 - p) * 2
        } else {
            (p - 64) * 2 + 1
        }
    })
}

#[test]
fn transition_preserves_mps_except_for_a_state_zero_miss() {
    for (model, next) in TRANSITION.into_iter().enumerate() {
        let (state, mps) = (model >> 1, model & 1);
        for bit in 0..2 {
            let hit = bit == mps;
            assert_eq!(next[bit] >> 1, tables::NEXT[state][usize::from(hit)]);
            assert_eq!(
                usize::from(next[bit] & 1),
                mps ^ usize::from(!hit && state == 0)
            );
        }
    }
}

// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! The low-pass filter that smooths bandwidth switches, from silk/LP_variable_cutoff.c and
//! biquad_alt.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::fixed::{limit, rshift_round, sat16, smlawb, smulwb};

/// `TRANSITION_NB`: the filter's MA order plus one.
const TRANSITION_NB: usize = 3;
/// `TRANSITION_NA`: the filter's AR order.
const TRANSITION_NA: usize = 2;
/// `TRANSITION_INT_NUM`: the filters to interpolate between.
const TRANSITION_INT_NUM: usize = 5;
/// `TRANSITION_FRAMES`: 5120 ms of 20 ms frames.
pub(super) const TRANSITION_FRAMES: i32 = 256;

/// `silk_Transition_LP_B_Q28`: the elliptic filters' MA coefficients, from high to low cutoff.
const TRANSITION_LP_B_Q28: [[i32; TRANSITION_NB]; TRANSITION_INT_NUM] = [
    [250767114, 501534038, 250767114],
    [209867381, 419732057, 209867381],
    [170987846, 341967853, 170987846],
    [131531482, 263046905, 131531482],
    [89306658, 178584282, 89306658],
];
/// `silk_Transition_LP_A_Q28`: the elliptic filters' AR coefficients.
const TRANSITION_LP_A_Q28: [[i32; TRANSITION_NA]; TRANSITION_INT_NUM] = [
    [506393414, 239854379],
    [411067935, 169683996],
    [306733530, 116694253],
    [185807084, 77959395],
    [35497197, 57401098],
];

/// `silk_LP_state`.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct LpState {
    pub in_lp_state: [i32; 2],
    /// Mapped to a cutoff frequency.
    pub transition_frame_no: i32,
    /// Below 0 switches down, above 0 switches up, 0 does nothing.
    pub mode: i32,
    /// The rate before a bandwidth switching reset, or 0.
    pub saved_fs_khz: i32,
}

impl LpState {
    /// `silk_LP_variable_cutoff`: low-pass `frame` in place while a transition runs.
    pub fn filter(&mut self, frame: &mut [i16]) {
        debug_assert!((0..=TRANSITION_FRAMES).contains(&self.transition_frame_no));
        if self.mode == 0 {
            return;
        }
        // The index and fraction to interpolate the filters with: 64 frames per step.
        let mut fac_q16 = (TRANSITION_FRAMES - self.transition_frame_no) << (16 - 6);
        let ind = (fac_q16 >> 16) as usize;
        fac_q16 -= (ind as i32) << 16;
        debug_assert!(ind < TRANSITION_INT_NUM);
        let (b_q28, a_q28) = interpolate_filter_taps(ind, fac_q16);

        self.transition_frame_no =
            limit(self.transition_frame_no + self.mode, 0, TRANSITION_FRAMES);
        biquad_alt_stride1(frame, &b_q28, &a_q28, &mut self.in_lp_state);
    }
}

/// `silk_LP_interpolate_filter_taps`: the filter `fac_q16` of the way from filter `ind` to the next.
fn interpolate_filter_taps(
    ind: usize,
    fac_q16: i32,
) -> ([i32; TRANSITION_NB], [i32; TRANSITION_NA]) {
    if ind >= TRANSITION_INT_NUM - 1 {
        return (
            TRANSITION_LP_B_Q28[TRANSITION_INT_NUM - 1],
            TRANSITION_LP_A_Q28[TRANSITION_INT_NUM - 1],
        );
    }
    if fac_q16 <= 0 {
        return (TRANSITION_LP_B_Q28[ind], TRANSITION_LP_A_Q28[ind]);
    }
    // Interpolate from the nearer filter, so the factor fits 16 bits.
    let interpolate = |from: &[i32], to: &[i32], i: usize| {
        if fac_q16 < 32768 {
            smlawb(from[i], to[i] - from[i], fac_q16)
        } else {
            smlawb(to[i], to[i] - from[i], fac_q16 - (1 << 16))
        }
    };
    let (b_from, b_to) = (&TRANSITION_LP_B_Q28[ind], &TRANSITION_LP_B_Q28[ind + 1]);
    let (a_from, a_to) = (&TRANSITION_LP_A_Q28[ind], &TRANSITION_LP_A_Q28[ind + 1]);
    (
        std::array::from_fn(|i| interpolate(b_from, b_to, i)),
        std::array::from_fn(|i| interpolate(a_from, a_to, i)),
    )
}

/// `silk_biquad_alt_stride1`: filter `x` in place with a direct form II transposed biquad.
fn biquad_alt_stride1(x: &mut [i16], b_q28: &[i32; 3], a_q28: &[i32; 2], s: &mut [i32; 2]) {
    // Negate the AR coefficients and split them into 14-bit halves.
    let a0_l_q28 = (-a_q28[0]) & 0x3fff;
    let a0_u_q28 = (-a_q28[0]) >> 14;
    let a1_l_q28 = (-a_q28[1]) & 0x3fff;
    let a1_u_q28 = (-a_q28[1]) >> 14;
    for x in x {
        // The state is in Q12.
        let inval = i32::from(*x);
        let out32_q14 = smlawb(s[0], b_q28[0], inval) << 2;

        s[0] = s[1] + rshift_round(smulwb(out32_q14, a0_l_q28), 14);
        s[0] = smlawb(s[0], out32_q14, a0_u_q28);
        s[0] = smlawb(s[0], b_q28[1], inval);

        s[1] = rshift_round(smulwb(out32_q14, a1_l_q28), 14);
        s[1] = smlawb(s[1], out32_q14, a1_u_q28);
        s[1] = smlawb(s[1], b_q28[2], inval);

        *x = sat16((out32_q14 + (1 << 14) - 1) >> 14);
    }
}

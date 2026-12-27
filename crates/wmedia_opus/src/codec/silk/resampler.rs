// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! The resamplers between SILK's internal rate and the API rate, in either direction, from
//! silk/resampler.c, resampler_private_up2_HQ.c, resampler_private_IIR_FIR.c,
//! resampler_private_down_FIR.c, resampler_private_AR2.c, and resampler_rom.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::fixed::{rshift_round, sat16, smlabb, smlawb, smulbb, smulwb, smulww};

/// Input samples per batch: 10 ms.
const BATCH_MS: usize = 10;
/// The highest input rate, 48 kHz.
const MAX_IN_KHZ: usize = 48;
/// The largest batch that upsamples, 10 ms at 16 kHz.
const MAX_UP_BATCH: usize = BATCH_MS * 16;
/// The largest batch that downsamples, 10 ms at 48 kHz.
const MAX_DOWN_BATCH: usize = BATCH_MS * MAX_IN_KHZ;
const ORDER_FIR_12: usize = 8;
const DOWN_ORDER_FIR0: usize = 18;
const DOWN_ORDER_FIR1: usize = 24;
const DOWN_ORDER_FIR2: usize = 36;
const MAX_DOWN_ORDER: usize = DOWN_ORDER_FIR2;

const UP2_HQ_0: [i32; 3] = [1746, 14986, 39083 - 65536];
const UP2_HQ_1: [i32; 3] = [6854, 25769, 55542 - 65536];

/// 3:4 downsampling: two AR2 coefficients, then 3 phases of FIR coefficients.
const COEFS_3_4: [i16; 2 + 3 * DOWN_ORDER_FIR0 / 2] = [
    -20694, -13867, -49, 64, 17, -157, 353, -496, 163, 11047, 22205, -39, 6, 91, -170, 186, 23,
    -896, 6336, 19928, -19, -36, 102, -89, -24, 328, -951, 2568, 15909,
];
/// 2:3 downsampling: two AR2 coefficients, then 2 phases of FIR coefficients.
const COEFS_2_3: [i16; 2 + 2 * DOWN_ORDER_FIR0 / 2] = [
    -14457, -14019, 64, 128, -122, 36, 310, -768, 584, 9267, 17733, 12, 128, 18, -142, 288, -117,
    -865, 4123, 14459,
];
/// 1:2 downsampling: two AR2 coefficients, then half of a symmetric FIR.
const COEFS_1_2: [i16; 2 + DOWN_ORDER_FIR1 / 2] = [
    616, -14323, -10, 39, 58, -46, -84, 120, 184, -315, -541, 1284, 5380, 9024,
];

/// 1:3 downsampling: two AR2 coefficients, then half of a symmetric FIR.
const COEFS_1_3: [i16; 2 + DOWN_ORDER_FIR2 / 2] = [
    16102, -15162, -13, 0, 20, 26, 5, -31, -43, -4, 65, 90, 7, -157, -248, -44, 593, 1583, 2612,
    3271,
];
/// 1:4 downsampling: two AR2 coefficients, then half of a symmetric FIR.
const COEFS_1_4: [i16; 2 + DOWN_ORDER_FIR2 / 2] = [
    22500, -15099, 3, -14, -20, -15, 2, 25, 37, 25, -16, -71, -107, -79, 50, 292, 623, 982, 1288,
    1464,
];
/// 1:6 downsampling: two AR2 coefficients, then half of a symmetric FIR.
const COEFS_1_6: [i16; 2 + DOWN_ORDER_FIR2 / 2] = [
    27540, -15257, 17, 12, 8, 1, -10, -22, -30, -32, -22, 3, 44, 100, 168, 243, 317, 381, 429, 455,
];

/// Interpolation fractions of 1/24, 3/24, ..., 23/24.
const FRAC_FIR_12: [[i16; ORDER_FIR_12 / 2]; 12] = [
    [189, -600, 617, 30567],
    [117, -159, -1070, 29704],
    [52, 221, -2392, 28276],
    [-4, 529, -3350, 26341],
    [-48, 758, -3956, 23973],
    [-80, 905, -4235, 21254],
    [-99, 972, -4222, 18278],
    [-107, 967, -3957, 15143],
    [-103, 896, -3487, 11950],
    [-91, 773, -2865, 8798],
    [-71, 611, -2143, 5784],
    [-46, 425, -1375, 2996],
];

/// The method a rate pair resamples with.
#[derive(Clone, Debug)]
enum Method {
    Copy,
    /// Allpass-based 2x upsampling.
    Up2,
    /// 2x upsampling followed by FIR interpolation.
    IirFir {
        fir: [i16; ORDER_FIR_12],
    },
    /// An AR2 filter followed by FIR interpolation.
    DownFir {
        fir: [i32; MAX_DOWN_ORDER],
        order: usize,
        fracs: usize,
        coefs: &'static [i16],
    },
}

/// Resampling state between one rate and another: `silk_resampler_state_struct`.
#[derive(Clone, Debug)]
pub(super) struct Resampler {
    iir: [i32; 6],
    delay: [i16; MAX_IN_KHZ],
    method: Method,
    batch: usize,
    inv_ratio_q16: i32,
    in_khz: usize,
    out_khz: usize,
    input_delay: usize,
}

impl Resampler {
    /// `silk_resampler_init`: a resampler from `in_hz` to `out_hz`. The encoder's goes from 8, 12,
    /// 16, 24, or 48 kHz to 8, 12, or 16 kHz, the decoder's the other way.
    pub fn new(in_hz: i32, out_hz: i32, for_encoder: bool) -> Self {
        // Delay compensation equalizing the total delay across rate pairs, by input then output.
        const DELAY_ENC: [[u8; 3]; 5] = [[6, 0, 3], [0, 7, 3], [0, 1, 10], [0, 2, 6], [18, 10, 12]];
        const DELAY_DEC: [[u8; 5]; 3] = [[4, 0, 2, 0, 0], [0, 9, 4, 7, 4], [0, 3, 12, 7, 7]];
        let rate_id = |hz: i32| match hz {
            8000 => 0,
            12000 => 1,
            16000 => 2,
            24000 => 3,
            48000 => 4,
            _ => panic!("{hz} Hz is not a rate SILK resamples"),
        };
        let (internal_hz, api_hz) = if for_encoder {
            (out_hz, in_hz)
        } else {
            (in_hz, out_hz)
        };
        assert!(
            matches!(internal_hz, 8000 | 12000 | 16000),
            "{internal_hz} Hz is not an internal SILK rate"
        );
        let input_delay = if for_encoder {
            DELAY_ENC[rate_id(api_hz)][rate_id(internal_hz)]
        } else {
            DELAY_DEC[rate_id(internal_hz)][rate_id(api_hz)]
        };

        let mut up2x = 0;
        let method = if out_hz > in_hz {
            if out_hz == in_hz * 2 {
                Method::Up2
            } else {
                up2x = 1;
                Method::IirFir {
                    fir: [0; ORDER_FIR_12],
                }
            }
        } else if out_hz < in_hz {
            let (order, fracs, coefs): (usize, usize, &'static [i16]) = if out_hz * 4 == in_hz * 3 {
                (DOWN_ORDER_FIR0, 3, &COEFS_3_4)
            } else if out_hz * 3 == in_hz * 2 {
                (DOWN_ORDER_FIR0, 2, &COEFS_2_3)
            } else if out_hz * 2 == in_hz {
                (DOWN_ORDER_FIR1, 1, &COEFS_1_2)
            } else if out_hz * 3 == in_hz {
                (DOWN_ORDER_FIR2, 1, &COEFS_1_3)
            } else if out_hz * 4 == in_hz {
                (DOWN_ORDER_FIR2, 1, &COEFS_1_4)
            } else if out_hz * 6 == in_hz {
                (DOWN_ORDER_FIR2, 1, &COEFS_1_6)
            } else {
                unreachable!("every downsampling ratio between valid rates has a filter")
            };
            Method::DownFir {
                fir: [0; MAX_DOWN_ORDER],
                order,
                fracs,
                coefs,
            }
        } else {
            Method::Copy
        };

        let mut inv_ratio_q16 = ((in_hz << (14 + up2x)) / out_hz) << 2;
        // Round the ratio up.
        while smulww(inv_ratio_q16, out_hz) < in_hz << up2x {
            inv_ratio_q16 += 1;
        }
        let in_khz = in_hz as usize / 1000;
        Self {
            iir: [0; 6],
            delay: [0; MAX_IN_KHZ],
            method,
            batch: in_khz * BATCH_MS,
            inv_ratio_q16,
            in_khz,
            out_khz: out_hz as usize / 1000,
            input_delay: input_delay.into(),
        }
    }

    /// Resample `input`, at least 1 ms, into `out`.
    pub fn process(&mut self, out: &mut [i16], input: &[i16]) {
        let in_khz = self.in_khz;
        debug_assert!(input.len() >= in_khz && self.input_delay <= in_khz);
        let fresh = in_khz - self.input_delay;
        self.delay[self.input_delay..in_khz].copy_from_slice(&input[..fresh]);
        let delay = self.delay;
        let (head, tail) = out.split_at_mut(self.out_khz);
        let rest = &input[fresh..input.len() - self.input_delay];
        // The first millisecond comes from the delay buffer, then the rest of the input.
        match &mut self.method {
            Method::Copy => {
                head.copy_from_slice(&delay[..in_khz]);
                tail[..rest.len()].copy_from_slice(rest);
            }
            Method::Up2 => {
                up2_hq(&mut self.iir, head, &delay[..in_khz]);
                up2_hq(&mut self.iir, tail, rest);
            }
            Method::IirFir { fir } => {
                iir_fir(
                    &mut self.iir,
                    fir,
                    self.batch,
                    self.inv_ratio_q16,
                    head,
                    &delay[..in_khz],
                );
                iir_fir(
                    &mut self.iir,
                    fir,
                    self.batch,
                    self.inv_ratio_q16,
                    tail,
                    rest,
                );
            }
            Method::DownFir {
                fir,
                order,
                fracs,
                coefs,
            } => {
                let filter = DownFir {
                    order: *order,
                    fracs: *fracs,
                    coefs,
                    batch: self.batch,
                    inv_ratio_q16: self.inv_ratio_q16,
                };
                filter.run(&mut self.iir, fir, head, &delay[..in_khz]);
                filter.run(&mut self.iir, fir, tail, rest);
            }
        }
        self.delay[..self.input_delay].copy_from_slice(&input[input.len() - self.input_delay..]);
    }
}

/// Upsample by 2 with allpass filters, writing `2 * input.len()` samples.
fn up2_hq(s: &mut [i32; 6], out: &mut [i16], input: &[i16]) {
    for (&x, out) in input.iter().zip(out.as_chunks_mut::<2>().0) {
        let x = i32::from(x) << 10;
        out[0] = allpass_chain(&mut s[..3], x, &UP2_HQ_0);
        out[1] = allpass_chain(&mut s[3..], x, &UP2_HQ_1);
    }
}

/// Three first-order allpass sections, in Q10, the last with a coefficient above 0.5.
fn allpass_chain(s: &mut [i32], x: i32, coefs: &[i32; 3]) -> i16 {
    let y = x - s[0];
    let t = smulwb(y, coefs[0]);
    let out1 = s[0] + t;
    s[0] = x + t;

    let y = out1 - s[1];
    let t = smulwb(y, coefs[1]);
    let out2 = s[1] + t;
    s[1] = out1 + t;

    let y = out2 - s[2];
    let t = smlawb(y, y, coefs[2]);
    let out1 = s[2] + t;
    s[2] = out2 + t;

    sat16(rshift_round(out1, 10))
}

/// Upsample by 2, then interpolate with a 12-phase FIR, returning the samples written.
fn iir_fir(
    iir: &mut [i32; 6],
    fir: &mut [i16; ORDER_FIR_12],
    batch: usize,
    increment_q16: i32,
    out: &mut [i16],
    mut input: &[i16],
) -> usize {
    let mut buf = [0i16; 2 * MAX_UP_BATCH + ORDER_FIR_12];
    buf[..ORDER_FIR_12].copy_from_slice(fir);
    let mut written = 0;
    let mut count;
    loop {
        count = input.len().min(batch);
        up2_hq(iir, &mut buf[ORDER_FIR_12..], &input[..count]);
        let max_index_q16 = (count as i32) << (16 + 1);
        let mut index_q16 = 0;
        while index_q16 < max_index_q16 {
            let phase = smulwb(index_q16 & 0xffff, 12) as usize;
            let start = (index_q16 >> 16) as usize;
            let x: &[i16; 8] = buf[start..start + 8].try_into().expect("8 samples");
            let near = &FRAC_FIR_12[phase];
            let far = &FRAC_FIR_12[11 - phase];
            let mut res_q15 = smulbb(x[0].into(), near[0].into());
            res_q15 = smlabb(res_q15, x[1].into(), near[1].into());
            res_q15 = smlabb(res_q15, x[2].into(), near[2].into());
            res_q15 = smlabb(res_q15, x[3].into(), near[3].into());
            res_q15 = smlabb(res_q15, x[4].into(), far[3].into());
            res_q15 = smlabb(res_q15, x[5].into(), far[2].into());
            res_q15 = smlabb(res_q15, x[6].into(), far[1].into());
            res_q15 = smlabb(res_q15, x[7].into(), far[0].into());
            out[written] = sat16(rshift_round(res_q15, 15));
            written += 1;
            index_q16 += increment_q16;
        }
        input = &input[count..];
        if input.is_empty() {
            break;
        }
        buf.copy_within(count << 1..(count << 1) + ORDER_FIR_12, 0);
    }
    fir.copy_from_slice(&buf[count << 1..(count << 1) + ORDER_FIR_12]);
    written
}

/// An AR2 filter followed by polyphase FIR downsampling.
struct DownFir<'c> {
    order: usize,
    fracs: usize,
    coefs: &'c [i16],
    batch: usize,
    inv_ratio_q16: i32,
}

impl DownFir<'_> {
    fn run(
        &self,
        iir: &mut [i32; 6],
        fir: &mut [i32; MAX_DOWN_ORDER],
        out: &mut [i16],
        mut input: &[i16],
    ) {
        let order = self.order;
        let mut buf = [0i32; MAX_DOWN_BATCH + MAX_DOWN_ORDER];
        buf[..order].copy_from_slice(&fir[..order]);
        let fir_coefs = &self.coefs[2..];
        let mut written = 0;
        let mut count;
        loop {
            count = input.len().min(self.batch);
            ar2(
                (&mut iir[..2]).try_into().expect("two AR2 states"),
                &mut buf[order..order + count],
                &input[..count],
                [self.coefs[0], self.coefs[1]],
            );
            let max_index_q16 = (count as i32) << 16;
            let mut index_q16 = 0;
            while index_q16 < max_index_q16 {
                let x = &buf[(index_q16 >> 16) as usize..];
                let res_q6 = match order {
                    DOWN_ORDER_FIR0 => {
                        let phase = smulwb(index_q16 & 0xffff, self.fracs as i32) as usize;
                        let x = &x[..DOWN_ORDER_FIR0];
                        let phases = fir_coefs.as_chunks::<{ DOWN_ORDER_FIR0 / 2 }>().0;
                        let near = &phases[phase];
                        let far = &phases[self.fracs - 1 - phase];
                        let mut res = smulwb(x[0], near[0].into());
                        for j in 1..9 {
                            res = smlawb(res, x[j], near[j].into());
                        }
                        for j in 0..9 {
                            res = smlawb(res, x[17 - j], far[j].into());
                        }
                        res
                    }
                    // The 1:2, 1:3, 1:4, and 1:6 filters are symmetric.
                    DOWN_ORDER_FIR1 => symmetric::<DOWN_ORDER_FIR1>(x, fir_coefs),
                    DOWN_ORDER_FIR2 => symmetric::<DOWN_ORDER_FIR2>(x, fir_coefs),
                    _ => unreachable!("unknown FIR order"),
                };
                out[written] = sat16(rshift_round(res_q6, 6));
                written += 1;
                index_q16 += self.inv_ratio_q16;
            }
            input = &input[count..];
            if input.len() > 1 {
                buf.copy_within(count..count + order, 0);
            } else {
                break;
            }
        }
        fir[..order].copy_from_slice(&buf[count..count + order]);
    }
}

/// Fix the tap count so the compiler can unroll the symmetric pairs and check both slices once.
fn symmetric<const ORDER: usize>(x: &[i32], coefs: &[i16]) -> i32 {
    let x = &x[..ORDER];
    let coefs = &coefs[..ORDER / 2];
    let mut res = 0;
    for j in 0..ORDER / 2 {
        res = smlawb(res, x[j] + x[ORDER - 1 - j], coefs[j].into());
    }
    res
}

/// A second-order AR filter, writing Q8.
pub(super) fn ar2(s: &mut [i32; 2], out_q8: &mut [i32], input: &[i16], a_q14: [i16; 2]) {
    for (out, &x) in out_q8.iter_mut().zip(input) {
        let out32 = s[0] + (i32::from(x) << 8);
        *out = out32;
        let out32 = out32 << 2;
        s[0] = smlawb(s[1], out32, a_q14[0].into());
        s[1] = smulwb(out32, a_q14[1].into());
    }
}

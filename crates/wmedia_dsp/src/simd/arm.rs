//! NEON.
use super::{Bytes, Words};
use std::arch::aarch64::*;

#[derive(Clone, Copy)]
pub(crate) struct X16(uint8x16_t);
#[derive(Clone, Copy)]
pub(crate) struct W8(int16x8_t);

// SAFETY of everything here: the module says which functions may use the
// operations. Loads and stores check the length of the slice.

// Rounding, and an offset that keeps all sums in range.
const ROUND: i16 = 64 - (1 << 14);

impl Bytes for X16 {
    const LANES: usize = 16;
    type Words = W8;
    type Taps = int16x8_t;

    #[inline(always)]
    fn splat(v: u8) -> Self {
        unsafe { Self(vdupq_n_u8(v)) }
    }
    #[inline(always)]
    fn load(s: &[u8]) -> Self {
        unsafe {
            let s = &s[..16];
            Self(vld1q_u8(s.as_ptr()))
        }
    }
    #[inline(always)]
    fn store(self, s: &mut [u8]) {
        unsafe {
            let s = &mut s[..16];
            vst1q_u8(s.as_mut_ptr(), self.0)
        }
    }
    #[inline(always)]
    fn load_part<const N: usize>(s: &[u8]) -> Self {
        unsafe {
            let s = &s[..N];
            let zero = vdup_n_u8(0);
            Self(match N {
                4 => {
                    let four = vdup_n_u32(s.as_ptr().cast::<u32>().read_unaligned());
                    vcombine_u8(vreinterpret_u8_u32(vset_lane_u32::<1>(0, four)), zero)
                }
                8 => vcombine_u8(vld1_u8(s.as_ptr()), zero),
                16 => vld1q_u8(s.as_ptr()),
                _ => unreachable!(),
            })
        }
    }
    #[inline(always)]
    fn store_part<const N: usize>(self, s: &mut [u8]) {
        unsafe {
            let s = &mut s[..N];
            match N {
                4 => s
                    .as_mut_ptr()
                    .cast::<u32>()
                    .write_unaligned(vgetq_lane_u32::<0>(vreinterpretq_u32_u8(self.0))),
                8 => vst1_u8(s.as_mut_ptr(), vget_low_u8(self.0)),
                16 => vst1q_u8(s.as_mut_ptr(), self.0),
                _ => unreachable!(),
            }
        }
    }
    #[inline(always)]
    fn and(self, other: Self) -> Self {
        unsafe { Self(vandq_u8(self.0, other.0)) }
    }
    #[inline(always)]
    fn or(self, other: Self) -> Self {
        unsafe { Self(vorrq_u8(self.0, other.0)) }
    }
    #[inline(always)]
    fn xor(self, other: Self) -> Self {
        unsafe { Self(veorq_u8(self.0, other.0)) }
    }
    #[inline(always)]
    fn equals(self, other: Self) -> Self {
        unsafe { Self(vceqq_u8(self.0, other.0)) }
    }
    #[inline(always)]
    fn max(self, other: Self) -> Self {
        unsafe { Self(vmaxq_u8(self.0, other.0)) }
    }
    #[inline(always)]
    fn min(self, other: Self) -> Self {
        unsafe { Self(vminq_u8(self.0, other.0)) }
    }
    #[inline(always)]
    fn average(self, other: Self) -> Self {
        unsafe { Self(vrhaddq_u8(self.0, other.0)) }
    }
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        unsafe { Self(vqaddq_u8(self.0, other.0)) }
    }
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        unsafe { Self(vqsubq_u8(self.0, other.0)) }
    }
    #[inline(always)]
    fn unless(self, mask: Self) -> Self {
        unsafe { Self(vbicq_u8(self.0, mask.0)) }
    }
    #[inline(always)]
    fn add_signed(self, other: Self) -> Self {
        unsafe {
            let (a, b) = (vreinterpretq_s8_u8(self.0), vreinterpretq_s8_u8(other.0));
            Self(vreinterpretq_u8_s8(vqaddq_s8(a, b)))
        }
    }
    #[inline(always)]
    fn sub_signed(self, other: Self) -> Self {
        unsafe {
            let (a, b) = (vreinterpretq_s8_u8(self.0), vreinterpretq_s8_u8(other.0));
            Self(vreinterpretq_u8_s8(vqsubq_s8(a, b)))
        }
    }
    #[inline(always)]
    fn halve(self) -> Self {
        unsafe { Self(vshrq_n_u8::<1>(self.0)) }
    }
    #[inline(always)]
    fn eighth_signed(self) -> Self {
        unsafe {
            let v = vshrq_n_s8::<3>(vreinterpretq_s8_u8(self.0));
            Self(vreinterpretq_u8_s8(v))
        }
    }
    #[inline(always)]
    fn is_zero(self) -> bool {
        unsafe { vmaxvq_u8(self.0) == 0 }
    }
    #[inline(always)]
    fn zip(self, other: Self) -> [Self; 2] {
        unsafe {
            [
                Self(vzip1q_u8(self.0, other.0)),
                Self(vzip2q_u8(self.0, other.0)),
            ]
        }
    }
    #[inline(always)]
    fn lows(self, other: Self) -> Self {
        unsafe {
            Self(vreinterpretq_u8_u64(vzip1q_u64(
                vreinterpretq_u64_u8(self.0),
                vreinterpretq_u64_u8(other.0),
            )))
        }
    }
    #[inline(always)]
    fn highs(self, other: Self) -> Self {
        unsafe {
            Self(vreinterpretq_u8_u64(vzip2q_u64(
                vreinterpretq_u64_u8(self.0),
                vreinterpretq_u64_u8(other.0),
            )))
        }
    }
    #[inline(always)]
    fn widen(self) -> [W8; 2] {
        unsafe {
            [
                W8(vreinterpretq_s16_u16(vmovl_u8(vget_low_u8(self.0)))),
                W8(vreinterpretq_s16_u16(vmovl_high_u8(self.0))),
            ]
        }
    }
    #[inline(always)]
    fn widen_signed(self) -> [W8; 2] {
        unsafe {
            let v = vreinterpretq_s8_u8(self.0);
            [W8(vmovl_s8(vget_low_s8(v))), W8(vmovl_high_s8(v))]
        }
    }
    #[inline(always)]
    fn pack([a, b]: [W8; 2]) -> Self {
        unsafe { Self(vcombine_u8(vqmovun_s16(a.0), vqmovun_s16(b.0))) }
    }
    #[inline(always)]
    fn pack_signed([a, b]: [W8; 2]) -> Self {
        unsafe {
            let v = vcombine_s8(vqmovn_s16(a.0), vqmovn_s16(b.0));
            Self(vreinterpretq_u8_s8(v))
        }
    }
    #[inline(always)]
    fn taps(taps: &[i16; 8]) -> int16x8_t {
        unsafe { vld1q_s16(taps.as_ptr()) }
    }
    #[inline(always)]
    fn filter(rows: [Self; 8], taps: int16x8_t) -> Self {
        // SAFETY: as above.
        unsafe {
            let mut sums = [vdupq_n_s16(ROUND); 2];
            macro_rules! add {
                ($($i:literal)*) => {
                    $(
                        let [low, high] = rows[$i].widen();
                        sums[0] = vmlaq_laneq_s16::<$i>(sums[0], low.0, taps);
                        sums[1] = vmlaq_laneq_s16::<$i>(sums[1], high.0, taps);
                    )*
                };
            }
            add!(0 1 2 3 4 5 6 7);
            let [low, high] = sums.map(|v| W8(vshrq_n_s16::<7>(v)));
            Self::pack_signed([low, high]).xor(Self::splat(128))
        }
    }
}

impl Words for W8 {
    const LANES: usize = 8;

    #[inline(always)]
    fn splat(v: i16) -> Self {
        unsafe { Self(vdupq_n_s16(v)) }
    }
    #[inline(always)]
    fn load(s: &[i16]) -> Self {
        unsafe {
            let s = &s[..8];
            Self(vld1q_s16(s.as_ptr()))
        }
    }
    #[inline(always)]
    fn store(self, s: &mut [i16]) {
        unsafe {
            let s = &mut s[..8];
            vst1q_s16(s.as_mut_ptr(), self.0)
        }
    }
    #[inline(always)]
    fn load_four(s: &[i16]) -> Self {
        unsafe {
            let s = &s[..4];
            Self(vcombine_s16(vld1_s16(s.as_ptr()), vdup_n_s16(0)))
        }
    }
    #[inline(always)]
    fn load_bytes(s: &[u8]) -> Self {
        X16::load_part::<8>(s).widen()[0]
    }
    #[inline(always)]
    fn store_bytes(self, s: &mut [u8]) {
        X16::pack([self; 2]).store_part::<8>(s);
    }
    #[inline(always)]
    fn load_four_bytes(s: &[u8]) -> Self {
        X16::load_part::<4>(s).widen()[0]
    }
    #[inline(always)]
    fn store_four_bytes(self, s: &mut [u8]) {
        X16::pack([self; 2]).store_part::<4>(s);
    }
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        unsafe { Self(vaddq_s16(self.0, other.0)) }
    }
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        unsafe { Self(vsubq_s16(self.0, other.0)) }
    }
    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        unsafe { Self(vmulq_s16(self.0, other.0)) }
    }
    #[inline(always)]
    fn mul_high(self, other: Self) -> Self {
        unsafe {
            let low = vmull_s16(vget_low_s16(self.0), vget_low_s16(other.0));
            let high = vmull_high_s16(self.0, other.0);
            Self(vuzp2q_s16(
                vreinterpretq_s16_s32(low),
                vreinterpretq_s16_s32(high),
            ))
        }
    }
    #[inline(always)]
    fn shr<const N: i32>(self) -> Self {
        unsafe { Self(vshlq_s16(self.0, vdupq_n_s16(-N as i16))) }
    }
    #[inline(always)]
    fn shl<const N: i32>(self) -> Self {
        unsafe { Self(vshlq_s16(self.0, vdupq_n_s16(N as i16))) }
    }
    #[inline(always)]
    fn zip(self, other: Self) -> [Self; 2] {
        unsafe {
            [
                Self(vzip1q_s16(self.0, other.0)),
                Self(vzip2q_s16(self.0, other.0)),
            ]
        }
    }
    #[inline(always)]
    fn lows(self, other: Self) -> Self {
        unsafe { Self(vcombine_s16(vget_low_s16(self.0), vget_low_s16(other.0))) }
    }
    #[inline(always)]
    fn highs(self, other: Self) -> Self {
        unsafe { Self(vcombine_s16(vget_high_s16(self.0), vget_high_s16(other.0))) }
    }
    #[inline(always)]
    fn scale(self, a: i16) -> Self {
        unsafe { Self(vqrdmulhq_n_s16(self.0, 2 * a)) }
    }
    #[inline(always)]
    fn mix(self, a: i16, other: Self, b: i16) -> Self {
        narrow(products(self, a, other, b))
    }
    #[inline(always)]
    fn mix_two([x, y, z, w]: [Self; 4], [a, b, c, d]: [i16; 4]) -> [Self; 2] {
        let first = products(x, a, y, b);
        let second = products(z, c, w, d);
        // SAFETY: as above.
        unsafe {
            [
                narrow([
                    vaddq_s32(first[0], second[0]),
                    vaddq_s32(first[1], second[1]),
                ]),
                narrow([
                    vsubq_s32(first[0], second[0]),
                    vsubq_s32(first[1], second[1]),
                ]),
            ]
        }
    }
}

#[inline(always)]
fn products(x: W8, a: i16, y: W8, b: i16) -> [int32x4_t; 2] {
    // SAFETY: as above.
    unsafe {
        let low = vmull_n_s16(vget_low_s16(x.0), a);
        let high = vmull_high_n_s16(x.0, a);
        [
            vmlal_n_s16(low, vget_low_s16(y.0), b),
            vmlal_high_n_s16(high, y.0, b),
        ]
    }
}

// The sum with the rounding wraps as in the other implementations.
#[inline(always)]
fn narrow([low, high]: [int32x4_t; 2]) -> W8 {
    // SAFETY: as above.
    unsafe {
        let round = vdupq_n_s32(1 << 13);
        W8(vcombine_s16(
            vqshrn_n_s32::<14>(vaddq_s32(low, round)),
            vqshrn_n_s32::<14>(vaddq_s32(high, round)),
        ))
    }
}

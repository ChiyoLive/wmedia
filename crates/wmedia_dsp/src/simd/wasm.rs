//! WebAssembly with 128-bit vectors.
use super::{Bytes, Words};
use std::arch::wasm32::*;

#[derive(Clone, Copy)]
pub(crate) struct X16(v128);
#[derive(Clone, Copy)]
pub(crate) struct W8(v128);

// SAFETY of everything here: the module says which functions may use the
// operations. Loads and stores check the length of the slice.

// Rounding, and an offset that keeps all sums in range.
const ROUND: i16 = 64 - (1 << 14);

impl Bytes for X16 {
    const LANES: usize = 16;
    type Words = W8;
    type Taps = [v128; 8];

    #[inline(always)]
    fn splat(v: u8) -> Self {
        unsafe { Self(u8x16_splat(v)) }
    }
    #[inline(always)]
    fn load(s: &[u8]) -> Self {
        unsafe {
            let s = &s[..16];
            Self(v128_load(s.as_ptr().cast()))
        }
    }
    #[inline(always)]
    fn store(self, s: &mut [u8]) {
        unsafe {
            let s = &mut s[..16];
            v128_store(s.as_mut_ptr().cast(), self.0)
        }
    }
    #[inline(always)]
    fn load_part<const N: usize>(s: &[u8]) -> Self {
        unsafe {
            let s = &s[..N];
            Self(match N {
                4 => v128_load32_zero(s.as_ptr().cast()),
                8 => v128_load64_zero(s.as_ptr().cast()),
                16 => v128_load(s.as_ptr().cast()),
                _ => unreachable!(),
            })
        }
    }
    #[inline(always)]
    fn store_part<const N: usize>(self, s: &mut [u8]) {
        unsafe {
            let s = &mut s[..N];
            match N {
                4 => v128_store32_lane::<0>(self.0, s.as_mut_ptr().cast()),
                8 => v128_store64_lane::<0>(self.0, s.as_mut_ptr().cast()),
                16 => v128_store(s.as_mut_ptr().cast(), self.0),
                _ => unreachable!(),
            }
        }
    }
    #[inline(always)]
    fn and(self, other: Self) -> Self {
        unsafe { Self(v128_and(self.0, other.0)) }
    }
    #[inline(always)]
    fn or(self, other: Self) -> Self {
        unsafe { Self(v128_or(self.0, other.0)) }
    }
    #[inline(always)]
    fn xor(self, other: Self) -> Self {
        unsafe { Self(v128_xor(self.0, other.0)) }
    }
    #[inline(always)]
    fn unless(self, mask: Self) -> Self {
        unsafe { Self(v128_andnot(self.0, mask.0)) }
    }
    #[inline(always)]
    fn equals(self, other: Self) -> Self {
        unsafe { Self(u8x16_eq(self.0, other.0)) }
    }
    #[inline(always)]
    fn max(self, other: Self) -> Self {
        unsafe { Self(u8x16_max(self.0, other.0)) }
    }
    #[inline(always)]
    fn min(self, other: Self) -> Self {
        unsafe { Self(u8x16_min(self.0, other.0)) }
    }
    #[inline(always)]
    fn average(self, other: Self) -> Self {
        unsafe { Self(u8x16_avgr(self.0, other.0)) }
    }
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        unsafe { Self(u8x16_add_sat(self.0, other.0)) }
    }
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        unsafe { Self(u8x16_sub_sat(self.0, other.0)) }
    }
    #[inline(always)]
    fn add_signed(self, other: Self) -> Self {
        unsafe { Self(i8x16_add_sat(self.0, other.0)) }
    }
    #[inline(always)]
    fn sub_signed(self, other: Self) -> Self {
        unsafe { Self(i8x16_sub_sat(self.0, other.0)) }
    }
    #[inline(always)]
    fn halve(self) -> Self {
        unsafe { Self(u8x16_shr(self.0, 1)) }
    }
    #[inline(always)]
    fn eighth_signed(self) -> Self {
        unsafe { Self(i8x16_shr(self.0, 3)) }
    }
    #[inline(always)]
    fn is_zero(self) -> bool {
        unsafe { !v128_any_true(self.0) }
    }
    #[inline(always)]
    fn zip(self, other: Self) -> [Self; 2] {
        unsafe {
            [
                Self(i8x16_shuffle::<
                    0,
                    16,
                    1,
                    17,
                    2,
                    18,
                    3,
                    19,
                    4,
                    20,
                    5,
                    21,
                    6,
                    22,
                    7,
                    23,
                >(self.0, other.0)),
                Self(i8x16_shuffle::<
                    8,
                    24,
                    9,
                    25,
                    10,
                    26,
                    11,
                    27,
                    12,
                    28,
                    13,
                    29,
                    14,
                    30,
                    15,
                    31,
                >(self.0, other.0)),
            ]
        }
    }
    #[inline(always)]
    fn lows(self, other: Self) -> Self {
        unsafe { Self(i64x2_shuffle::<0, 2>(self.0, other.0)) }
    }
    #[inline(always)]
    fn highs(self, other: Self) -> Self {
        unsafe { Self(i64x2_shuffle::<1, 3>(self.0, other.0)) }
    }
    #[inline(always)]
    fn widen(self) -> [W8; 2] {
        unsafe {
            [
                W8(u16x8_extend_low_u8x16(self.0)),
                W8(u16x8_extend_high_u8x16(self.0)),
            ]
        }
    }
    #[inline(always)]
    fn widen_signed(self) -> [W8; 2] {
        unsafe {
            [
                W8(i16x8_extend_low_i8x16(self.0)),
                W8(i16x8_extend_high_i8x16(self.0)),
            ]
        }
    }
    #[inline(always)]
    fn pack([a, b]: [W8; 2]) -> Self {
        unsafe { Self(u8x16_narrow_i16x8(a.0, b.0)) }
    }
    #[inline(always)]
    fn pack_signed([a, b]: [W8; 2]) -> Self {
        unsafe { Self(i8x16_narrow_i16x8(a.0, b.0)) }
    }
    #[inline(always)]
    fn taps(taps: &[i16; 8]) -> [v128; 8] {
        unsafe { taps.map(|v| i16x8_splat(v)) }
    }
    #[inline(always)]
    fn filter(rows: [Self; 8], taps: [v128; 8]) -> Self {
        // SAFETY: as above.
        unsafe {
            let round = i16x8_splat(ROUND);
            let (mut low, mut high) = (round, round);
            let mut i = 0;
            while i < 8 {
                let [a, b] = rows[i].widen();
                low = i16x8_add(low, i16x8_mul(a.0, taps[i]));
                high = i16x8_add(high, i16x8_mul(b.0, taps[i]));
                i += 1;
            }
            let packed = i8x16_narrow_i16x8(i16x8_shr(low, 7), i16x8_shr(high, 7));
            Self(v128_xor(packed, u8x16_splat(128)))
        }
    }
}

impl Words for W8 {
    const LANES: usize = 8;

    #[inline(always)]
    fn splat(v: i16) -> Self {
        unsafe { Self(i16x8_splat(v)) }
    }
    #[inline(always)]
    fn load(s: &[i16]) -> Self {
        unsafe {
            let s = &s[..8];
            Self(v128_load(s.as_ptr().cast()))
        }
    }
    #[inline(always)]
    fn store(self, s: &mut [i16]) {
        unsafe {
            let s = &mut s[..8];
            v128_store(s.as_mut_ptr().cast(), self.0)
        }
    }
    #[inline(always)]
    fn load_four(s: &[i16]) -> Self {
        unsafe {
            let s = &s[..4];
            Self(v128_load64_zero(s.as_ptr().cast()))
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
        unsafe { Self(i16x8_add(self.0, other.0)) }
    }
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        unsafe { Self(i16x8_sub(self.0, other.0)) }
    }
    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        unsafe { Self(i16x8_mul(self.0, other.0)) }
    }
    #[inline(always)]
    fn mul_high(self, other: Self) -> Self {
        unsafe {
            let low = i32x4_extmul_low_i16x8(self.0, other.0);
            let high = i32x4_extmul_high_i16x8(self.0, other.0);
            Self(i16x8_narrow_i32x4(i32x4_shr(low, 16), i32x4_shr(high, 16)))
        }
    }
    #[inline(always)]
    fn shr<const N: i32>(self) -> Self {
        unsafe { Self(i16x8_shr(self.0, N as u32)) }
    }
    #[inline(always)]
    fn shl<const N: i32>(self) -> Self {
        unsafe { Self(i16x8_shl(self.0, N as u32)) }
    }
    #[inline(always)]
    fn zip(self, other: Self) -> [Self; 2] {
        unsafe {
            [
                Self(i16x8_shuffle::<0, 8, 1, 9, 2, 10, 3, 11>(self.0, other.0)),
                Self(i16x8_shuffle::<4, 12, 5, 13, 6, 14, 7, 15>(self.0, other.0)),
            ]
        }
    }
    #[inline(always)]
    fn lows(self, other: Self) -> Self {
        unsafe { Self(i64x2_shuffle::<0, 2>(self.0, other.0)) }
    }
    #[inline(always)]
    fn highs(self, other: Self) -> Self {
        unsafe { Self(i64x2_shuffle::<1, 3>(self.0, other.0)) }
    }
    #[inline(always)]
    fn scale(self, a: i16) -> Self {
        unsafe { Self(i16x8_q15mulr_sat(self.0, i16x8_splat(2 * a))) }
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
                    i32x4_add(first[0], second[0]),
                    i32x4_add(first[1], second[1]),
                ]),
                narrow([
                    i32x4_sub(first[0], second[0]),
                    i32x4_sub(first[1], second[1]),
                ]),
            ]
        }
    }
}

#[inline(always)]
fn products(x: W8, a: i16, y: W8, b: i16) -> [v128; 2] {
    // SAFETY: as above.
    unsafe {
        let factors = i32x4_splat(i32::from(a as u16) | i32::from(b) << 16);
        x.zip(y).map(|v| i32x4_dot_i16x8(v.0, factors))
    }
}

#[inline(always)]
fn narrow([low, high]: [v128; 2]) -> W8 {
    // SAFETY: as above.
    unsafe {
        let round = i32x4_splat(1 << 13);
        W8(i16x8_narrow_i32x4(
            i32x4_shr(i32x4_add(low, round), 14),
            i32x4_shr(i32x4_add(high, round), 14),
        ))
    }
}

//! AVX2.
use super::{Bytes, Words, shuffle};
use std::arch::x86_64::*;

#[derive(Clone, Copy)]
pub(crate) struct X16(__m128i);
#[derive(Clone, Copy)]
pub(crate) struct X32(__m256i);
#[derive(Clone, Copy)]
pub(crate) struct W8(__m128i);
#[derive(Clone, Copy)]
pub(crate) struct W16(__m256i);

// SAFETY of everything here: the module says which functions may use the
// operations. Loads and stores check the length of the slice.

// Two taps for each pair of bytes.
#[inline(always)]
fn pair(taps: &[i16; 8], i: usize) -> i16 {
    i16::from_le_bytes([taps[2 * i] as u8, taps[2 * i + 1] as u8])
}

// Rounding, and an offset that keeps all sums in range.
const ROUND: i16 = 64 - (1 << 14);

macro_rules! bytes {
    ($words:ident, $lanes:literal,
     $set1:ident, $set1w:ident, $loadu:ident, $storeu:ident, $lo:ident, $hi:ident,
     $and:ident $or:ident $xor:ident $andnot:ident $cmpeq:ident $max:ident $min:ident $avg:ident
     $adds:ident $subs:ident $addss:ident $subss:ident
     $srl:ident $sra:ident $packus:ident $packs:ident $maddubs:ident $addw:ident
     $movemask:ident $zero:ident) => {
        #[inline(always)]
        fn splat(v: u8) -> Self {
            unsafe { Self($set1(v as i8)) }
        }
        #[inline(always)]
        fn load(s: &[u8]) -> Self {
            let s = &s[..$lanes];
            unsafe { Self($loadu(s.as_ptr().cast())) }
        }
        #[inline(always)]
        fn store(self, s: &mut [u8]) {
            let s = &mut s[..$lanes];
            unsafe { $storeu(s.as_mut_ptr().cast(), self.0) }
        }
        #[inline(always)]
        fn and(self, other: Self) -> Self {
            unsafe { Self($and(self.0, other.0)) }
        }
        #[inline(always)]
        fn or(self, other: Self) -> Self {
            unsafe { Self($or(self.0, other.0)) }
        }
        #[inline(always)]
        fn xor(self, other: Self) -> Self {
            unsafe { Self($xor(self.0, other.0)) }
        }
        #[inline(always)]
        fn unless(self, mask: Self) -> Self {
            unsafe { Self($andnot(mask.0, self.0)) }
        }
        #[inline(always)]
        fn equals(self, other: Self) -> Self {
            unsafe { Self($cmpeq(self.0, other.0)) }
        }
        #[inline(always)]
        fn max(self, other: Self) -> Self {
            unsafe { Self($max(self.0, other.0)) }
        }
        #[inline(always)]
        fn min(self, other: Self) -> Self {
            unsafe { Self($min(self.0, other.0)) }
        }
        #[inline(always)]
        fn average(self, other: Self) -> Self {
            unsafe { Self($avg(self.0, other.0)) }
        }
        #[inline(always)]
        fn add(self, other: Self) -> Self {
            unsafe { Self($adds(self.0, other.0)) }
        }
        #[inline(always)]
        fn sub(self, other: Self) -> Self {
            unsafe { Self($subs(self.0, other.0)) }
        }
        #[inline(always)]
        fn add_signed(self, other: Self) -> Self {
            unsafe { Self($addss(self.0, other.0)) }
        }
        #[inline(always)]
        fn sub_signed(self, other: Self) -> Self {
            unsafe { Self($subss(self.0, other.0)) }
        }
        #[inline(always)]
        fn halve(self) -> Self {
            unsafe { Self($and($srl::<1>(self.0), $set1(0x7f))) }
        }
        #[inline(always)]
        fn eighth_signed(self) -> Self {
            unsafe {
                let zero = $zero();
                let halves = [$lo(zero, self.0), $hi(zero, self.0)];
                let [a, b] = halves.map(|v| $sra::<11>(v));
                Self($packs(a, b))
            }
        }
        #[inline(always)]
        fn is_zero(self) -> bool {
            unsafe { $movemask($cmpeq(self.0, $zero())) == (u32::MAX >> (32 - $lanes)) as i32 }
        }
        #[inline(always)]
        fn widen(self) -> [$words; 2] {
            unsafe {
                let zero = $zero();
                [$words($lo(self.0, zero)), $words($hi(self.0, zero))]
            }
        }
        #[inline(always)]
        fn widen_signed(self) -> [$words; 2] {
            unsafe {
                let zero = $zero();
                [
                    $words($sra::<8>($lo(zero, self.0))),
                    $words($sra::<8>($hi(zero, self.0))),
                ]
            }
        }
        #[inline(always)]
        fn pack([a, b]: [$words; 2]) -> Self {
            unsafe { Self($packus(a.0, b.0)) }
        }
        #[inline(always)]
        fn pack_signed([a, b]: [$words; 2]) -> Self {
            unsafe { Self($packs(a.0, b.0)) }
        }
        #[inline(always)]
        fn taps(taps: &[i16; 8]) -> Self::Taps {
            unsafe {
                [
                    $set1w(pair(taps, 0)),
                    $set1w(pair(taps, 1)),
                    $set1w(pair(taps, 2)),
                    $set1w(pair(taps, 3)),
                ]
            }
        }
        #[inline(always)]
        fn filter(rows: [Self; 8], taps: Self::Taps) -> Self {
            unsafe {
                let round = $set1w(ROUND);
                let (mut low, mut high) = (round, round);
                let mut i = 0;
                while i < 4 {
                    let (a, b) = (rows[2 * i].0, rows[2 * i + 1].0);
                    low = $addw(low, $maddubs($lo(a, b), taps[i]));
                    high = $addw(high, $maddubs($hi(a, b), taps[i]));
                    i += 1;
                }
                let packed = $packs($sra::<7>(low), $sra::<7>(high));
                Self($xor(packed, $set1(-128)))
            }
        }
    };
}

impl Bytes for X16 {
    const LANES: usize = 16;
    type Words = W8;
    type Taps = [__m128i; 4];

    bytes!(W8, 16,
        _mm_set1_epi8, _mm_set1_epi16, _mm_loadu_si128, _mm_storeu_si128,
        _mm_unpacklo_epi8, _mm_unpackhi_epi8,
        _mm_and_si128 _mm_or_si128 _mm_xor_si128 _mm_andnot_si128 _mm_cmpeq_epi8
        _mm_max_epu8 _mm_min_epu8 _mm_avg_epu8
        _mm_adds_epu8 _mm_subs_epu8 _mm_adds_epi8 _mm_subs_epi8
        _mm_srli_epi16 _mm_srai_epi16 _mm_packus_epi16 _mm_packs_epi16 _mm_maddubs_epi16
        _mm_add_epi16 _mm_movemask_epi8 _mm_setzero_si128);

    #[inline(always)]
    fn load_part<const N: usize>(s: &[u8]) -> Self {
        let s = &s[..N];
        unsafe {
            Self(match N {
                4 => _mm_cvtsi32_si128(s.as_ptr().cast::<i32>().read_unaligned()),
                8 => _mm_loadl_epi64(s.as_ptr().cast()),
                16 => _mm_loadu_si128(s.as_ptr().cast()),
                _ => unreachable!(),
            })
        }
    }
    #[inline(always)]
    fn store_part<const N: usize>(self, s: &mut [u8]) {
        let s = &mut s[..N];
        unsafe {
            match N {
                4 => s
                    .as_mut_ptr()
                    .cast::<i32>()
                    .write_unaligned(_mm_cvtsi128_si32(self.0)),
                8 => _mm_storel_epi64(s.as_mut_ptr().cast(), self.0),
                16 => _mm_storeu_si128(s.as_mut_ptr().cast(), self.0),
                _ => unreachable!(),
            }
        }
    }
    #[inline(always)]
    fn lows(self, other: Self) -> Self {
        unsafe { Self(_mm_unpacklo_epi64(self.0, other.0)) }
    }
    #[inline(always)]
    fn highs(self, other: Self) -> Self {
        unsafe { Self(_mm_unpackhi_epi64(self.0, other.0)) }
    }
    #[inline(always)]
    fn zip(self, other: Self) -> [Self; 2] {
        unsafe {
            [
                Self(_mm_unpacklo_epi8(self.0, other.0)),
                Self(_mm_unpackhi_epi8(self.0, other.0)),
            ]
        }
    }
}

impl Bytes for X32 {
    const LANES: usize = 32;
    type Words = W16;
    type Taps = [__m256i; 4];

    bytes!(W16, 32,
        _mm256_set1_epi8, _mm256_set1_epi16, _mm256_loadu_si256, _mm256_storeu_si256,
        _mm256_unpacklo_epi8, _mm256_unpackhi_epi8,
        _mm256_and_si256 _mm256_or_si256 _mm256_xor_si256 _mm256_andnot_si256 _mm256_cmpeq_epi8
        _mm256_max_epu8 _mm256_min_epu8 _mm256_avg_epu8
        _mm256_adds_epu8 _mm256_subs_epu8 _mm256_adds_epi8 _mm256_subs_epi8
        _mm256_srli_epi16 _mm256_srai_epi16 _mm256_packus_epi16 _mm256_packs_epi16
        _mm256_maddubs_epi16 _mm256_add_epi16 _mm256_movemask_epi8 _mm256_setzero_si256);

    #[inline(always)]
    fn load_part<const N: usize>(s: &[u8]) -> Self {
        unsafe { Self(_mm256_zextsi128_si256(X16::load_part::<N>(s).0)) }
    }
    #[inline(always)]
    fn store_part<const N: usize>(self, s: &mut [u8]) {
        unsafe { X16(_mm256_castsi256_si128(self.0)).store_part::<N>(s) }
    }
    #[inline(always)]
    fn lows(self, other: Self) -> Self {
        unsafe { Self(_mm256_permute2x128_si256::<0x20>(self.0, other.0)) }
    }
    #[inline(always)]
    fn highs(self, other: Self) -> Self {
        unsafe { Self(_mm256_permute2x128_si256::<0x31>(self.0, other.0)) }
    }
    #[inline(always)]
    fn zip(self, other: Self) -> [Self; 2] {
        unsafe {
            let low = _mm256_unpacklo_epi8(self.0, other.0);
            let high = _mm256_unpackhi_epi8(self.0, other.0);
            [
                Self(_mm256_permute2x128_si256::<0x20>(low, high)),
                Self(_mm256_permute2x128_si256::<0x31>(low, high)),
            ]
        }
    }
}

// Two factors for each pair of numbers.
#[inline(always)]
fn factors(a: i16, b: i16) -> i32 {
    i32::from(a as u16) | i32::from(b) << 16
}

macro_rules! words {
    ($lanes:literal, $set1:ident, $set1d:ident, $loadu:ident, $storeu:ident,
     $add:ident $sub:ident $mullo:ident $mulhi:ident $sra:ident $sll:ident
     $lo:ident $hi:ident $madd:ident $addd:ident $subd:ident $srad:ident $packs:ident $mulhrs:ident) => {
        const LANES: usize = $lanes;
        #[inline(always)]
        fn splat(v: i16) -> Self {
            unsafe { Self($set1(v)) }
        }
        #[inline(always)]
        fn load(s: &[i16]) -> Self {
            let s = &s[..$lanes];
            unsafe { Self($loadu(s.as_ptr().cast())) }
        }
        #[inline(always)]
        fn store(self, s: &mut [i16]) {
            let s = &mut s[..$lanes];
            unsafe { $storeu(s.as_mut_ptr().cast(), self.0) }
        }
        #[inline(always)]
        fn add(self, other: Self) -> Self {
            unsafe { Self($add(self.0, other.0)) }
        }
        #[inline(always)]
        fn sub(self, other: Self) -> Self {
            unsafe { Self($sub(self.0, other.0)) }
        }
        #[inline(always)]
        fn mul(self, other: Self) -> Self {
            unsafe { Self($mullo(self.0, other.0)) }
        }
        #[inline(always)]
        fn mul_high(self, other: Self) -> Self {
            unsafe { Self($mulhi(self.0, other.0)) }
        }
        #[inline(always)]
        fn shr<const N: i32>(self) -> Self {
            unsafe { Self($sra::<N>(self.0)) }
        }
        #[inline(always)]
        fn shl<const N: i32>(self) -> Self {
            unsafe { Self($sll::<N>(self.0)) }
        }
        #[inline(always)]
        fn scale(self, a: i16) -> Self {
            unsafe { Self($mulhrs(self.0, $set1(2 * a))) }
        }
        #[inline(always)]
        fn mix(self, a: i16, other: Self, b: i16) -> Self {
            unsafe {
                let factors = $set1d(factors(a, b));
                let round = $set1d(1 << 13);
                let low = $madd($lo(self.0, other.0), factors);
                let high = $madd($hi(self.0, other.0), factors);
                Self($packs(
                    $srad::<14>($addd(low, round)),
                    $srad::<14>($addd(high, round)),
                ))
            }
        }
        #[inline(always)]
        fn mix_two([x, y, z, w]: [Self; 4], [a, b, c, d]: [i16; 4]) -> [Self; 2] {
            unsafe {
                let first = $set1d(factors(a, b));
                let second = $set1d(factors(c, d));
                let round = $set1d(1 << 13);
                let low = [
                    $addd($madd($lo(x.0, y.0), first), round),
                    $madd($lo(z.0, w.0), second),
                ];
                let high = [
                    $addd($madd($hi(x.0, y.0), first), round),
                    $madd($hi(z.0, w.0), second),
                ];
                [
                    Self($packs(
                        $srad::<14>($addd(low[0], low[1])),
                        $srad::<14>($addd(high[0], high[1])),
                    )),
                    Self($packs(
                        $srad::<14>($subd(low[0], low[1])),
                        $srad::<14>($subd(high[0], high[1])),
                    )),
                ]
            }
        }
    };
}

impl Words for W8 {
    words!(8, _mm_set1_epi16, _mm_set1_epi32, _mm_loadu_si128, _mm_storeu_si128,
        _mm_add_epi16 _mm_sub_epi16 _mm_mullo_epi16 _mm_mulhi_epi16 _mm_srai_epi16 _mm_slli_epi16
        _mm_unpacklo_epi16 _mm_unpackhi_epi16 _mm_madd_epi16 _mm_add_epi32 _mm_sub_epi32
        _mm_srai_epi32 _mm_packs_epi32 _mm_mulhrs_epi16);

    #[inline(always)]
    fn load_four(s: &[i16]) -> Self {
        let s = &s[..4];
        unsafe { Self(_mm_loadl_epi64(s.as_ptr().cast())) }
    }
    #[inline(always)]
    fn load_bytes(s: &[u8]) -> Self {
        unsafe { Self(_mm_cvtepu8_epi16(X16::load_part::<8>(s).0)) }
    }
    #[inline(always)]
    fn store_bytes(self, s: &mut [u8]) {
        unsafe { X16(_mm_packus_epi16(self.0, self.0)).store_part::<8>(s) }
    }
    #[inline(always)]
    fn load_four_bytes(s: &[u8]) -> Self {
        unsafe { Self(_mm_cvtepu8_epi16(X16::load_part::<4>(s).0)) }
    }
    #[inline(always)]
    fn store_four_bytes(self, s: &mut [u8]) {
        unsafe { X16(_mm_packus_epi16(self.0, self.0)).store_part::<4>(s) }
    }
    #[inline(always)]
    fn zip(self, other: Self) -> [Self; 2] {
        unsafe {
            [
                Self(_mm_unpacklo_epi16(self.0, other.0)),
                Self(_mm_unpackhi_epi16(self.0, other.0)),
            ]
        }
    }
    #[inline(always)]
    fn lows(self, other: Self) -> Self {
        unsafe { Self(_mm_unpacklo_epi64(self.0, other.0)) }
    }
    #[inline(always)]
    fn highs(self, other: Self) -> Self {
        unsafe { Self(_mm_unpackhi_epi64(self.0, other.0)) }
    }
}

impl Words for W16 {
    words!(16, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_loadu_si256, _mm256_storeu_si256,
        _mm256_add_epi16 _mm256_sub_epi16 _mm256_mullo_epi16 _mm256_mulhi_epi16
        _mm256_srai_epi16 _mm256_slli_epi16
        _mm256_unpacklo_epi16 _mm256_unpackhi_epi16 _mm256_madd_epi16 _mm256_add_epi32
        _mm256_sub_epi32 _mm256_srai_epi32 _mm256_packs_epi32 _mm256_mulhrs_epi16);

    #[inline(always)]
    fn load_four(s: &[i16]) -> Self {
        unsafe { Self(_mm256_zextsi128_si256(W8::load_four(s).0)) }
    }
    #[inline(always)]
    fn load_bytes(s: &[u8]) -> Self {
        unsafe { Self(_mm256_cvtepu8_epi16(X16::load(s).0)) }
    }
    #[inline(always)]
    fn store_bytes(self, s: &mut [u8]) {
        W16::halves(self).store(s);
    }
    #[inline(always)]
    fn load_four_bytes(s: &[u8]) -> Self {
        unsafe { Self(_mm256_cvtepu8_epi16(X16::load_part::<4>(s).0)) }
    }
    #[inline(always)]
    fn store_four_bytes(self, s: &mut [u8]) {
        W16::halves(self).store_part::<4>(s);
    }
    #[inline(always)]
    fn zip(self, other: Self) -> [Self; 2] {
        unsafe {
            let low = _mm256_unpacklo_epi16(self.0, other.0);
            let high = _mm256_unpackhi_epi16(self.0, other.0);
            [
                Self(_mm256_permute2x128_si256::<0x20>(low, high)),
                Self(_mm256_permute2x128_si256::<0x31>(low, high)),
            ]
        }
    }
    #[inline(always)]
    fn lows(self, other: Self) -> Self {
        unsafe { Self(_mm256_permute2x128_si256::<0x20>(self.0, other.0)) }
    }
    #[inline(always)]
    fn highs(self, other: Self) -> Self {
        unsafe { Self(_mm256_permute2x128_si256::<0x31>(self.0, other.0)) }
    }
    #[inline(always)]
    fn transpose(v: &mut [Self]) {
        // Within the lanes, then between them.
        let zip = |a: Self, b: Self| unsafe {
            [
                Self(_mm256_unpacklo_epi16(a.0, b.0)),
                Self(_mm256_unpackhi_epi16(a.0, b.0)),
            ]
        };
        let (upper, lower) = v.split_at_mut(8);
        shuffle(upper, zip, 3);
        shuffle(&mut lower[..8], zip, 3);
        let mut i = 0;
        while i < 8 {
            let (a, b) = (upper[i], lower[i]);
            upper[i] = a.lows(b);
            lower[i] = a.highs(b);
            i += 1;
        }
    }
}

impl W16 {
    #[inline(always)]
    fn halves(self) -> X16 {
        unsafe {
            X16(_mm_packus_epi16(
                _mm256_castsi256_si128(self.0),
                _mm256_extracti128_si256::<1>(self.0),
            ))
        }
    }
}

//! Vectors for kernels that are written once for all instruction sets.
//!
//! The operations are methods without a target feature, but use instructions
//! that need one. Only call them from functions that enable it, and inline
//! everything in between. Those functions are the entry points in the tables
//! of kernels, which are only handed out if the processor has the instructions.
#![allow(unsafe_code, unused_unsafe)]
#![allow(dead_code)]

#[cfg(feature = "vp8")]
use crate::vp8::Vp8Fns;
#[cfg(feature = "vp9")]
use crate::vp9::Vp9Fns;

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod arm;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod wasm;
#[cfg(target_arch = "x86_64")]
mod x86;

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
pub(crate) use arm::{X16, X16 as Widest};
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub(crate) use wasm::{X16, X16 as Widest};
#[cfg(target_arch = "x86_64")]
pub(crate) use x86::{X16, X32 as Widest};

// Every target that has vectors.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little"),
    all(target_arch = "wasm32", target_feature = "simd128")
))]
mod kernels;

#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little"),
    all(target_arch = "wasm32", target_feature = "simd128")
))]
fn available() -> bool {
    #[cfg(target_arch = "x86_64")]
    return std::is_x86_feature_detected!("avx2");
    #[cfg(target_arch = "aarch64")]
    return std::arch::is_aarch64_feature_detected!("neon");
    #[cfg(target_arch = "wasm32")]
    return true;
}

/// A vector of unsigned bytes. Some operations treat them as signed.
pub(crate) trait Bytes: Copy {
    const LANES: usize;
    /// Half as many numbers of 16 bits.
    type Words: Words;
    /// A filter with eight taps.
    type Taps: Copy;

    fn splat(v: u8) -> Self;
    fn load(s: &[u8]) -> Self;
    fn store(self, s: &mut [u8]);
    /// The first `N` of 4, 8 or 16 lanes. The others become zero.
    fn load_part<const N: usize>(s: &[u8]) -> Self;
    fn store_part<const N: usize>(self, s: &mut [u8]);

    fn and(self, other: Self) -> Self;
    fn or(self, other: Self) -> Self;
    fn xor(self, other: Self) -> Self;
    /// `self` where the mask is zero.
    fn unless(self, mask: Self) -> Self;
    fn equals(self, other: Self) -> Self;
    fn max(self, other: Self) -> Self;
    fn min(self, other: Self) -> Self;
    fn average(self, other: Self) -> Self;
    /// Saturating arithmetic.
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    fn add_signed(self, other: Self) -> Self;
    fn sub_signed(self, other: Self) -> Self;
    fn halve(self) -> Self;
    /// Divide signed numbers by eight, rounded down.
    fn eighth_signed(self) -> Self;
    fn is_zero(self) -> bool;

    /// Interleave the lanes, first those of the lower halves.
    fn zip(self, other: Self) -> [Self; 2];
    /// The lower halves of both.
    fn lows(self, other: Self) -> Self;
    /// The upper halves of both.
    fn highs(self, other: Self) -> Self;
    /// Two vectors that [pack](Bytes::pack) puts together again.
    fn widen(self) -> [Self::Words; 2];
    fn widen_signed(self) -> [Self::Words; 2];
    fn pack(words: [Self::Words; 2]) -> Self;
    fn pack_signed(words: [Self::Words; 2]) -> Self;

    /// The sum of two neighbors never is above 128.
    fn taps(taps: &[i16; 8]) -> Self::Taps;
    /// Filter with rounding and a division by 128.
    fn filter(rows: [Self; 8], taps: Self::Taps) -> Self;

    #[inline(always)]
    fn difference(self, other: Self) -> Self {
        self.sub(other).or(other.sub(self))
    }
    #[inline(always)]
    fn select(self, other: Self, mask: Self) -> Self {
        self.unless(mask).or(other.and(mask))
    }
}

/// A vector of signed numbers of 16 bits.
pub(crate) trait Words: Copy {
    const LANES: usize;

    fn splat(v: i16) -> Self;
    fn load(s: &[i16]) -> Self;
    fn store(self, s: &mut [i16]);
    /// The first four lanes. The others become zero.
    fn load_four(s: &[i16]) -> Self;
    /// From as many bytes.
    fn load_bytes(s: &[u8]) -> Self;
    fn store_bytes(self, s: &mut [u8]);
    /// The same with the first four lanes.
    fn load_four_bytes(s: &[u8]) -> Self;
    fn store_four_bytes(self, s: &mut [u8]);

    /// Wrapping arithmetic.
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    fn mul(self, other: Self) -> Self;
    /// The upper half of the product.
    fn mul_high(self, other: Self) -> Self;
    fn shr<const N: i32>(self) -> Self;
    fn shl<const N: i32>(self) -> Self;

    fn zip(self, other: Self) -> [Self; 2];
    /// The lower halves of both.
    fn lows(self, other: Self) -> Self;
    /// The upper halves of both.
    fn highs(self, other: Self) -> Self;
    /// Swap the rows and columns of as many vectors as there are lanes.
    #[inline(always)]
    fn transpose(v: &mut [Self]) {
        shuffle(v, Self::zip, Self::LANES.trailing_zeros());
    }

    /// `self * a`, divided by 2¹⁴ with rounding. `a` is below 2¹⁴.
    fn scale(self, a: i16) -> Self;
    /// `self * a + other * b`, divided by 2¹⁴ with rounding and saturation.
    fn mix(self, a: i16, other: Self, b: i16) -> Self;
    /// Sum and difference of `x * a + y * b` and `z * c + w * d`, likewise.
    fn mix_two(pairs: [Self; 4], factors: [i16; 4]) -> [Self; 2];
}

/// Interleave the first with the second half of the vectors, `passes` times.
/// With 2ⁿ rows of numbers, that many passes make rows of their columns.
#[inline(always)]
pub(crate) fn shuffle<V: Copy>(v: &mut [V], zip: impl Fn(V, V) -> [V; 2] + Copy, passes: u32) {
    let half = v.len() / 2;
    let mut old = [v[0]; 16];
    let mut pass = 0;
    while pass < passes {
        old[..v.len()].copy_from_slice(v);
        let mut i = 0;
        while i < half {
            [v[2 * i], v[2 * i + 1]] = zip(old[i], old[i + half]);
            i += 1;
        }
        pass += 1;
    }
}

/// VP8 kernels for this processor.
#[cfg(feature = "vp8")]
pub(crate) fn vp8() -> Option<&'static Vp8Fns> {
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little"),
        all(target_arch = "wasm32", target_feature = "simd128")
    ))]
    if available() {
        return Some(&kernels::vp8::TABLE);
    }
    None
}

/// VP9 kernels for this processor and 8 and 10 bits.
#[cfg(feature = "vp9")]
pub(crate) fn vp9() -> Option<(&'static Vp9Fns<u8>, &'static Vp9Fns<u16>)> {
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little"),
        all(target_arch = "wasm32", target_feature = "simd128")
    ))]
    if available() {
        return Some((&kernels::vp9::EIGHT, &kernels::vp9::TEN));
    }
    None
}

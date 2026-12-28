//! Chroma rows with unaligned input and no required tail padding.
#![allow(unsafe_code)]
use super::{U, WIDTH};
use fearless_simd::{Level, Simd, SimdBase, dispatch};

/// Chroma layout implementation, selected once per converter.
#[derive(Clone, Copy)]
pub struct Layout {
    level: Level,
    #[cfg(target_arch = "x86_64")]
    native_pack: bool,
}

impl Layout {
    /// Use only the common vector implementation at the selected level.
    pub fn portable() -> Self {
        Self::new(Level::new())
    }

    /// Choose a library backend explicitly, including fallback in tests.
    pub fn new(level: Level) -> Self {
        Self {
            level,
            #[cfg(target_arch = "x86_64")]
            native_pack: false,
        }
    }

    /// Enable measured platform specializations when available.
    pub fn detect() -> Self {
        Self {
            level: Level::new(),
            #[cfg(target_arch = "x86_64")]
            native_pack: std::is_x86_feature_detected!("avx2"),
        }
    }

    /// Selected library level for UV layout.
    pub fn level(self) -> Level {
        self.level
    }

    /// Chroma pairs in each full block.
    pub fn width(self) -> usize {
        WIDTH
    }

    /// Interleave equal lengths of Cb and Cr. Reject inconsistent lengths before writing.
    pub fn pack(self, u: &[u8], v: &[u8], uv: &mut [u8]) -> bool {
        if u.len() != v.len() || u.len().checked_mul(2) != Some(uv.len()) {
            return false;
        }
        #[cfg(target_arch = "x86_64")]
        if self.native_pack {
            // SAFETY: Only detect enables this path after checking AVX2. The
            // function operates on full chunks of the validated slices.
            unsafe { simd::pack(u, v, uv) };
        } else {
            dispatch!(self.level, s => interleave(s, u, v, uv));
        }
        #[cfg(not(target_arch = "x86_64"))]
        dispatch!(self.level, s => interleave(s, u, v, uv));
        let n = u.len() / WIDTH * WIDTH;
        for (i, pair) in uv[2 * n..].as_chunks_mut::<2>().0.iter_mut().enumerate() {
            pair.copy_from_slice(&[u[n + i], v[n + i]]);
        }
        true
    }

    /// Deinterleave Cb and Cr. Reject inconsistent lengths before writing.
    pub fn split(self, uv: &[u8], u: &mut [u8], v: &mut [u8]) -> bool {
        if u.len() != v.len() || u.len().checked_mul(2) != Some(uv.len()) {
            return false;
        }
        dispatch!(self.level, s => deinterleave(s, uv, u, v));
        let n = u.len() / WIDTH * WIDTH;
        for (i, pair) in uv[2 * n..].as_chunks::<2>().0.iter().enumerate() {
            u[n + i] = pair[0];
            v[n + i] = pair[1];
        }
        true
    }
}

#[inline(always)]
fn interleave<S: Simd>(s: S, u: &[u8], v: &[u8], uv: &mut [u8]) {
    for ((a, b), dst) in u
        .as_chunks::<WIDTH>()
        .0
        .iter()
        .zip(v.as_chunks::<WIDTH>().0)
        .zip(uv.as_chunks_mut::<{ 2 * WIDTH }>().0)
    {
        let (lo, hi) = U::from_slice(s, a).interleave(U::from_slice(s, b));
        lo.store_slice(&mut dst[..WIDTH]);
        hi.store_slice(&mut dst[WIDTH..]);
    }
}

#[inline(always)]
fn deinterleave<S: Simd>(s: S, uv: &[u8], u: &mut [u8], v: &mut [u8]) {
    for ((a, b), src) in u
        .as_chunks_mut::<WIDTH>()
        .0
        .iter_mut()
        .zip(v.as_chunks_mut::<WIDTH>().0)
        .zip(uv.as_chunks::<{ 2 * WIDTH }>().0)
    {
        let (lo, hi) =
            U::from_slice(s, &src[..WIDTH]).deinterleave(U::from_slice(s, &src[WIDTH..]));
        lo.store_slice(a);
        hi.store_slice(b);
    }
}

#[cfg(target_arch = "x86_64")]
mod simd {
    use std::arch::x86_64::*;

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn pack(u: &[u8], v: &[u8], uv: &mut [u8]) {
        for ((u, v), uv) in u
            .as_chunks::<32>()
            .0
            .iter()
            .zip(v.as_chunks::<32>().0)
            .zip(uv.as_chunks_mut::<64>().0)
        {
            // SAFETY: Each input is a full 32-byte chunk. The two unaligned stores cover one 64-byte chunk.
            unsafe {
                let a = _mm256_loadu_si256(u.as_ptr().cast());
                let b = _mm256_loadu_si256(v.as_ptr().cast());
                let lo = _mm256_unpacklo_epi8(a, b);
                let hi = _mm256_unpackhi_epi8(a, b);
                _mm256_storeu_si256(
                    uv.as_mut_ptr().cast(),
                    _mm256_permute2x128_si256::<0x20>(lo, hi),
                );
                _mm256_storeu_si256(
                    uv.as_mut_ptr().add(32).cast(),
                    _mm256_permute2x128_si256::<0x31>(lo, hi),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unaligned_chroma_and_short_rows() {
        let mut seed = 479u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 20) as u8
        };
        for n in (0..131).chain([319, 959, 960, 1921]) {
            let u: Vec<_> = (0..n + 3).map(|_| next()).collect();
            let v: Vec<_> = (0..n + 1).map(|_| next()).collect();
            let mut reference = vec![201; 2 * n + 2];
            let mut out = reference.clone();
            let fast = Layout::detect();
            assert!(Layout::portable().pack(&u[3..], &v[1..], &mut reference[1..1 + 2 * n]));
            assert!(fast.pack(&u[3..], &v[1..], &mut out[1..1 + 2 * n]));
            assert_eq!(out, reference);
            let (mut a, mut b) = (vec![27; n + 3], vec![131; n + 2]);
            assert!(fast.split(&out[1..1 + 2 * n], &mut a[3..], &mut b[1..1 + n]));
            assert_eq!(a[3..], u[3..]);
            assert_eq!(b[1..1 + n], v[1..]);
            assert_eq!((a[2], b[0], b[n + 1]), (27, 131, 131));
            assert!(!fast.pack(&u, &v, &mut out));
            assert!(!fast.split(&out, &mut a, &mut b));
            assert_eq!(out, reference);
        }
    }
}

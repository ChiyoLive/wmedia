//! Chroma rows with unaligned input and no required tail padding.
#![allow(unsafe_code)]

/// Layout kernels selected once per converter.
#[derive(Clone, Copy)]
pub struct Layout {
    width: usize,
}

impl Layout {
    /// Use the portable reference.
    pub fn scalar() -> Self {
        Self { width: 1 }
    }

    /// Use AVX2 or NEON when available.
    pub fn detect() -> Self {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") {
            return Self { width: 32 };
        }
        #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
        if std::arch::is_aarch64_feature_detected!("neon") {
            return Self { width: 16 };
        }
        Self::scalar()
    }

    /// Chroma pairs in the widest operation, one for portable code.
    pub fn width(self) -> usize {
        self.width
    }

    /// Interleave equal lengths of Cb and Cr. Returns false for inconsistent lengths.
    pub fn pack(self, u: &[u8], v: &[u8], uv: &mut [u8]) -> bool {
        if u.len() != v.len() || u.len().checked_mul(2) != Some(uv.len()) {
            return false;
        }
        let n = u.len() / self.width * self.width;
        #[cfg(any(
            target_arch = "x86_64",
            all(target_arch = "aarch64", target_endian = "little")
        ))]
        if self.width > 1 {
            // SAFETY: detect checked the CPU. The checked lengths cover n full-width samples.
            unsafe { simd::pack(&u[..n], &v[..n], &mut uv[..2 * n]) };
        }
        let start = if self.width > 1 { n } else { 0 };
        for ((&u, &v), pair) in u[start..]
            .iter()
            .zip(&v[start..])
            .zip(uv[2 * start..].as_chunks_mut::<2>().0)
        {
            pair.copy_from_slice(&[u, v]);
        }
        true
    }

    /// Deinterleave Cb and Cr. Returns false for inconsistent lengths.
    pub fn split(self, uv: &[u8], u: &mut [u8], v: &mut [u8]) -> bool {
        if u.len() != v.len() || u.len().checked_mul(2) != Some(uv.len()) {
            return false;
        }
        let n = u.len() / self.width * self.width;
        #[cfg(any(
            target_arch = "x86_64",
            all(target_arch = "aarch64", target_endian = "little")
        ))]
        if self.width > 1 {
            // SAFETY: Each output has n writable samples. Input has 2n. detect checked the CPU.
            unsafe { simd::split(&uv[..2 * n], &mut u[..n], &mut v[..n]) };
        }
        let start = if self.width > 1 { n } else { 0 };
        for ((u, v), pair) in u[start..]
            .iter_mut()
            .zip(&mut v[start..])
            .zip(uv[2 * start..].as_chunks::<2>().0)
        {
            *u = pair[0];
            *v = pair[1];
        }
        true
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

    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn split(uv: &[u8], u: &mut [u8], v: &mut [u8]) {
        for ((u, v), uv) in u
            .as_chunks_mut::<32>()
            .0
            .iter_mut()
            .zip(v.as_chunks_mut::<32>().0)
            .zip(uv.as_chunks::<64>().0)
        {
            // SAFETY: Two unaligned loads read exactly 64 bytes. The disjoint outputs hold 32 bytes each.
            unsafe {
                let a = _mm256_loadu_si256(uv.as_ptr().cast());
                let b = _mm256_loadu_si256(uv.as_ptr().add(32).cast());
                let mask = _mm256_set1_epi16(255);
                let us = _mm256_packus_epi16(_mm256_and_si256(a, mask), _mm256_and_si256(b, mask));
                let vs = _mm256_packus_epi16(_mm256_srli_epi16::<8>(a), _mm256_srli_epi16::<8>(b));
                _mm256_storeu_si256(u.as_mut_ptr().cast(), _mm256_permute4x64_epi64::<0xd8>(us));
                _mm256_storeu_si256(v.as_mut_ptr().cast(), _mm256_permute4x64_epi64::<0xd8>(vs));
            }
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod simd {
    use std::arch::aarch64::*;

    #[target_feature(enable = "neon")]
    pub(super) unsafe fn pack(u: &[u8], v: &[u8], uv: &mut [u8]) {
        for ((u, v), uv) in u
            .as_chunks::<16>()
            .0
            .iter()
            .zip(v.as_chunks::<16>().0)
            .zip(uv.as_chunks_mut::<32>().0)
        {
            // SAFETY: Full unaligned 16-byte loads and one interleaved 32-byte store.
            unsafe {
                vst2q_u8(
                    uv.as_mut_ptr(),
                    uint8x16x2_t(vld1q_u8(u.as_ptr()), vld1q_u8(v.as_ptr())),
                );
            }
        }
    }

    #[target_feature(enable = "neon")]
    pub(super) unsafe fn split(uv: &[u8], u: &mut [u8], v: &mut [u8]) {
        for ((u, v), uv) in u
            .as_chunks_mut::<16>()
            .0
            .iter_mut()
            .zip(v.as_chunks_mut::<16>().0)
            .zip(uv.as_chunks::<32>().0)
        {
            // SAFETY: One unaligned 32-byte load and two disjoint 16-byte stores.
            unsafe {
                let pair = vld2q_u8(uv.as_ptr());
                vst1q_u8(u.as_mut_ptr(), pair.0);
                vst1q_u8(v.as_mut_ptr(), pair.1);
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
            assert!(Layout::scalar().pack(&u[3..], &v[1..], &mut reference[1..1 + 2 * n]));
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

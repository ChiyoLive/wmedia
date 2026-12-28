//! Interleave full 32-pair blocks. Dispatch handles any remainder.
use std::arch::x86_64::*;

const _: () = assert!(crate::pixel::types::WIDTH == 32);

/// Only detection can construct this token.
#[derive(Clone, Copy)]
pub(in crate::pixel) struct Avx2(());

impl Avx2 {
    pub(in crate::pixel) fn detect() -> Option<Self> {
        std::is_x86_feature_detected!("avx2").then_some(Self(()))
    }

    #[inline]
    pub(in crate::pixel) fn pack(self, u: &[u8], v: &[u8], uv: &mut [u8]) {
        // SAFETY: This token witnesses AVX2 support. The kernel iterates
        // over complete chunks of the three slices only.
        unsafe { pack(u, v, uv) }
    }
}

#[target_feature(enable = "avx2")]
unsafe fn pack(u: &[u8], v: &[u8], uv: &mut [u8]) {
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

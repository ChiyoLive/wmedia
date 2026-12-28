//! Same lag partition and two overlapping sums as opus::correlate.
#[cfg(target_arch = "aarch64")]
use std::arch::aarch64::*;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

macro_rules! vectors {
    ($name:ident, $width:literal, $zero:ident, $load:ident, $splat:ident, $mul:ident, $add:ident, $store:ident) => {
        #[inline(always)]
        unsafe fn $name<const K: usize>(x: &[f32], y: &[f32], out: &mut [f32]) {
            let n = K * $width;
            let offset = out.len() - n;
            // SAFETY: The caller selected this ISA. Each window covers K complete
            // vectors, including the last unaligned window at the right edge.
            unsafe {
                let mut lo = [$zero(0.0); K];
                let mut hi = lo;
                for (&a, (l, r)) in x.iter().zip(y.windows(n).zip(y[offset..].windows(n))) {
                    let v = $splat(a);
                    for k in 0..K {
                        lo[k] = $add(lo[k], $mul($load(l.as_ptr().add(k * $width)), v));
                        hi[k] = $add(hi[k], $mul($load(r.as_ptr().add(k * $width)), v));
                    }
                }
                let dst = out.as_mut_ptr();
                for k in 0..K {
                    $store(dst.add(k * $width), lo[k]);
                    $store(dst.add(offset + k * $width), hi[k]);
                }
            }
        }
    };
}

#[cfg(target_arch = "x86_64")]
vectors!(
    pair4,
    4,
    _mm_set1_ps,
    _mm_loadu_ps,
    _mm_set1_ps,
    _mm_mul_ps,
    _mm_add_ps,
    _mm_storeu_ps
);
#[cfg(target_arch = "x86_64")]
vectors!(
    wide,
    8,
    _mm256_set1_ps,
    _mm256_loadu_ps,
    _mm256_set1_ps,
    _mm256_mul_ps,
    _mm256_add_ps,
    _mm256_storeu_ps
);
#[cfg(target_arch = "aarch64")]
vectors!(
    pair4,
    4,
    vdupq_n_f32,
    vld1q_f32,
    vdupq_n_f32,
    vmulq_f32,
    vaddq_f32,
    vst1q_f32
);
#[cfg(target_arch = "aarch64")]
use pair4 as wide;

#[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2"))]
pub unsafe fn hand(x: &[f32], y: &[f32], out: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    const K: usize = 1;
    #[cfg(target_arch = "aarch64")]
    const K: usize = 2;
    let (blocks, rest) = out.as_chunks_mut::<32>();
    // SAFETY: The caller checked the ISA and the input extent. Each output
    // slice holds at least one full group of the specified width.
    unsafe {
        for (i, dst) in blocks.iter_mut().enumerate() {
            wide::<{ 2 * K }>(x, &y[i * 32..], dst);
        }
        let y = &y[blocks.len() * 32..];
        match rest.len() {
            0..=3 => {
                crate::opus::scalar_blocks::<1>(x, y, rest, 0);
            }
            4..=8 => pair4::<1>(x, y, rest),
            9..=16 => wide::<K>(x, y, rest),
            _ => wide::<{ 2 * K }>(x, y, rest),
        }
    }
}

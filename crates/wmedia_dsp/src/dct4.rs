//! Split real and imaginary samples for a DCT-IV of length 2N. Each
//! rotation table has N entries of [cosine, sine], including any scale.
#![allow(unsafe_code)]

mod plan;
pub use plan::Dct4;

/// Backend selected once when preparing the transform.
#[derive(Clone, Copy)]
pub struct Rotations {
    #[cfg(target_arch = "x86_64")]
    avx2: bool,
}

impl Rotations {
    /// Use the portable implementation on any machine.
    pub fn scalar() -> Self {
        Self {
            #[cfg(target_arch = "x86_64")]
            avx2: false,
        }
    }

    /// Use AVX2 when the CPU and operating system support it.
    pub fn detect() -> Self {
        Self {
            #[cfg(target_arch = "x86_64")]
            avx2: std::is_x86_feature_detected!("avx2"),
        }
    }

    /// Pair even samples with reversed odd samples and rotate into the FFT input.
    /// Panics unless x has 2N samples, the other slices N, and N is divisible by 8.
    #[cfg_attr(not(target_arch = "x86_64"), inline(always))]
    pub fn pre(self, x: &[f32], w: &[[f32; 2]], re: &mut [f32], im: &mut [f32]) {
        check(x, w, re, im);
        #[cfg(target_arch = "x86_64")]
        if self.avx2 {
            // SAFETY: Only detect can enable this backend after checking AVX2.
            return unsafe { avx2::pre(x, w, re, im) };
        }
        let x = x.as_chunks::<8>().0;
        let input = x.iter().zip(x.iter().rev());
        let re = re.as_chunks_mut::<4>().0;
        let im = im.as_chunks_mut::<4>().0;
        for (((front, back), w), (re, im)) in
            input.zip(w.as_chunks::<4>().0).zip(re.iter_mut().zip(im))
        {
            for i in 0..4 {
                let (a, b) = (front[2 * i], back[7 - 2 * i]);
                let [c, s] = w[i];
                re[i] = a * c - b * s;
                im[i] = a * s + b * c;
            }
        }
    }

    /// Rotate FFT outputs and interleave the real and reversed negated imaginary parts.
    /// Panics for the same length errors as [Self::pre].
    #[cfg_attr(not(target_arch = "x86_64"), inline(always))]
    pub fn post(self, re: &[f32], im: &[f32], w: &[[f32; 2]], x: &mut [f32]) {
        check(x, w, re, im);
        #[cfg(target_arch = "x86_64")]
        if self.avx2 {
            // SAFETY: Only detect can enable this backend after checking AVX2.
            return unsafe { avx2::post(re, im, w, x) };
        }
        let w = w.as_chunks::<4>().0;
        let re = re.as_chunks::<4>().0;
        let im = im.as_chunks::<4>().0;
        for (k, dst) in x.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let mirror = w.len() - 1 - k;
            let (r, j, f) = (re[k], im[k], w[k]);
            let (mr, mj, mw) = (re[mirror], im[mirror], w[mirror]);
            for i in 0..4 {
                let t = 3 - i;
                dst[2 * i] = r[i] * f[i][0] - j[i] * f[i][1];
                dst[2 * i + 1] = -(mr[t] * mw[t][1] + mj[t] * mw[t][0]);
            }
        }
    }
}

fn check(x: &[f32], w: &[[f32; 2]], re: &[f32], im: &[f32]) {
    assert!(w.len().is_multiple_of(8));
    assert_eq!(x.len(), w.len() * 2);
    assert_eq!(re.len(), w.len());
    assert_eq!(im.len(), w.len());
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::*;

    #[target_feature(enable = "avx2")]
    fn split(x: &[f32; 16]) -> (__m256, __m256) {
        // SAFETY: Two unaligned reads cover exactly the 16 samples.
        let (a, b) = unsafe {
            (
                _mm256_loadu_ps(x.as_ptr()),
                _mm256_loadu_ps(x.as_ptr().add(8)),
            )
        };
        // The shuffle works within 128-bit halves. Exchange the middle
        // two pairs to restore sample order.
        let order = |v| _mm256_castpd_ps(_mm256_permute4x64_pd::<0xd8>(_mm256_castps_pd(v)));
        (
            order(_mm256_shuffle_ps::<0x88>(a, b)),
            order(_mm256_shuffle_ps::<0xdd>(a, b)),
        )
    }

    #[target_feature(enable = "avx2")]
    fn reverse(x: __m256) -> __m256 {
        _mm256_permutevar8x32_ps(x, _mm256_setr_epi32(7, 6, 5, 4, 3, 2, 1, 0))
    }

    #[target_feature(enable = "avx2")]
    pub(super) fn pre(x: &[f32], w: &[[f32; 2]], re: &mut [f32], im: &mut [f32]) {
        let x = x.as_chunks::<16>().0;
        let w = w.as_flattened().as_chunks::<16>().0;
        let re = re.as_chunks_mut::<8>().0;
        let im = im.as_chunks_mut::<8>().0;
        for (k, (r, j)) in re.iter_mut().zip(im).enumerate() {
            let a = split(&x[k]).0;
            let b = reverse(split(&x[x.len() - 1 - k]).1);
            let (c, s) = split(&w[k]);
            // SAFETY: The two destinations are separate complete vectors.
            unsafe {
                _mm256_storeu_ps(
                    r.as_mut_ptr(),
                    _mm256_sub_ps(_mm256_mul_ps(a, c), _mm256_mul_ps(b, s)),
                );
                _mm256_storeu_ps(
                    j.as_mut_ptr(),
                    _mm256_add_ps(_mm256_mul_ps(a, s), _mm256_mul_ps(b, c)),
                );
            }
        }
    }

    #[target_feature(enable = "avx2")]
    fn interleave(a: __m256, b: __m256, dst: &mut [f32; 16]) {
        let b = reverse(_mm256_xor_ps(b, _mm256_set1_ps(-0.)));
        let lo = _mm256_unpacklo_ps(a, b);
        let hi = _mm256_unpackhi_ps(a, b);
        // SAFETY: The two unaligned stores cover exactly 16 samples.
        unsafe {
            _mm256_storeu_ps(dst.as_mut_ptr(), _mm256_permute2f128_ps::<0x20>(lo, hi));
            _mm256_storeu_ps(
                dst.as_mut_ptr().add(8),
                _mm256_permute2f128_ps::<0x31>(lo, hi),
            );
        }
    }

    #[target_feature(enable = "avx2")]
    pub(super) fn post(re: &[f32], im: &[f32], w: &[[f32; 2]], x: &mut [f32]) {
        let w = w.as_flattened().as_chunks::<16>().0;
        let re = re.as_chunks::<8>().0;
        let im = im.as_chunks::<8>().0;
        let x = x.as_chunks_mut::<16>().0;
        let rotate = |k: usize| {
            let (c, s) = split(&w[k]);
            // SAFETY: Each row holds eight consecutive samples.
            let (r, j) = unsafe {
                (
                    _mm256_loadu_ps(re[k].as_ptr()),
                    _mm256_loadu_ps(im[k].as_ptr()),
                )
            };
            (
                _mm256_sub_ps(_mm256_mul_ps(r, c), _mm256_mul_ps(j, s)),
                _mm256_add_ps(_mm256_mul_ps(r, s), _mm256_mul_ps(j, c)),
            )
        };
        // The real output at one end and the imaginary output at the
        // other share inputs and weights. Load them only once.
        for k in 0..x.len() / 2 {
            let m = x.len() - 1 - k;
            let (a, b) = rotate(k);
            let (c, d) = rotate(m);
            interleave(a, d, &mut x[k]);
            interleave(c, b, &mut x[m]);
        }
        if x.len() % 2 == 1 {
            let mid = x.len() / 2;
            let (a, b) = rotate(mid);
            interleave(a, b, &mut x[mid]);
        }
    }
}

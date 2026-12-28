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
fn pre(x: &[f32], w: &[[f32; 2]], re: &mut [f32], im: &mut [f32]) {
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
fn post(re: &[f32], im: &[f32], w: &[[f32; 2]], x: &mut [f32]) {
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

/// The only way to construct this token checks for AVX2.
#[derive(Clone, Copy)]
pub(in crate::dct4) struct Avx2(());

impl Avx2 {
    pub(in crate::dct4) fn detect() -> Option<Self> {
        std::is_x86_feature_detected!("avx2").then_some(Self(()))
    }

    #[inline]
    pub(in crate::dct4) fn pre(self, x: &[f32], w: &[[f32; 2]], re: &mut [f32], im: &mut [f32]) {
        // SAFETY: The token proves AVX2 support. All loads and stores use complete chunks.
        unsafe { pre(x, w, re, im) }
    }

    #[inline]
    pub(in crate::dct4) fn post(self, re: &[f32], im: &[f32], w: &[[f32; 2]], x: &mut [f32]) {
        // SAFETY: The token proves AVX2 support. All loads and stores use complete chunks.
        unsafe { post(re, im, w, x) }
    }
}

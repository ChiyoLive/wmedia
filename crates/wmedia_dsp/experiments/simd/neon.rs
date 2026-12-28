//! Experimental NEON control with the same mirror pairing as the AVX2 kernel.
use std::arch::aarch64::*;

#[inline(always)]
fn reverse(x: float32x4_t) -> float32x4_t {
    // SAFETY: This module is only compiled for the AArch64 NEON baseline.
    unsafe {
        let x = vrev64q_f32(x);
        vextq_f32::<2>(x, x)
    }
}

#[inline(always)]
fn rotate(a: float32x4_t, b: float32x4_t, w: &[f32; 8]) -> (float32x4_t, float32x4_t) {
    // SAFETY: NEON is enabled and w contains four complete cosine/sine pairs.
    unsafe {
        let float32x4x2_t(c, d) = vld2q_f32(w.as_ptr());
        (
            vsubq_f32(vmulq_f32(a, c), vmulq_f32(b, d)),
            vaddq_f32(vmulq_f32(a, d), vmulq_f32(b, c)),
        )
    }
}

pub fn pre(x: &[f32], w: &[[f32; 2]], re: &mut [f32], im: &mut [f32]) {
    let x = x.as_chunks::<8>().0;
    let w = w.as_flattened().as_chunks::<8>().0;
    for (k, (r, j)) in re
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(im.as_chunks_mut::<4>().0)
        .enumerate()
    {
        // SAFETY: Each NEON load reads eight samples, each store writes four.
        unsafe {
            let a = vld2q_f32(x[k].as_ptr()).0;
            let b = reverse(vld2q_f32(x[x.len() - 1 - k].as_ptr()).1);
            let (real, imag) = rotate(a, b, &w[k]);
            vst1q_f32(r.as_mut_ptr(), real);
            vst1q_f32(j.as_mut_ptr(), imag);
        }
    }
}

pub fn post(re: &[f32], im: &[f32], w: &[[f32; 2]], x: &mut [f32]) {
    let w = w.as_flattened().as_chunks::<8>().0;
    let re = re.as_chunks::<4>().0;
    let im = im.as_chunks::<4>().0;
    let x = x.as_chunks_mut::<8>().0;
    // SAFETY: The two NEON loads each read a whole four-element array.
    let one =
        |k: usize| unsafe { rotate(vld1q_f32(re[k].as_ptr()), vld1q_f32(im[k].as_ptr()), &w[k]) };
    // SAFETY: The interleaved NEON store fills exactly eight elements.
    let put = |a, b, dst: &mut [f32; 8]| unsafe {
        vst2q_f32(dst.as_mut_ptr(), float32x4x2_t(a, reverse(vnegq_f32(b))))
    };
    // The validated rotation count is a multiple of eight.
    for k in 0..x.len() / 2 {
        let m = x.len() - 1 - k;
        let (a, b) = one(k);
        let (c, d) = one(m);
        put(a, d, &mut x[k]);
        put(c, b, &mut x[m]);
    }
}

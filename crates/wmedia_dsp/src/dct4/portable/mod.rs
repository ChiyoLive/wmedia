//! Pair even samples with reversed odd samples for the input rotation.
//! For the output, rotate each pair of opposite blocks once.
mod fft;

#[cfg(not(target_arch = "x86_64"))]
use fearless_simd::f32x4 as F;
#[cfg(target_arch = "x86_64")]
use fearless_simd::f32x8 as F;
use fearless_simd::{Simd, SimdBase};
pub(super) use fft::Fft;

#[cfg(target_arch = "x86_64")]
const N: usize = 8;
#[cfg(not(target_arch = "x86_64"))]
const N: usize = 4;

#[inline(always)]
fn parts<S: Simd>(s: S, src: &[f32; 2 * N]) -> (F<S>, F<S>) {
    F::from_slice(s, &src[..N]).deinterleave(F::from_slice(s, &src[N..]))
}

#[inline(always)]
fn rotate<S: Simd>(a: F<S>, b: F<S>, (c, d): (F<S>, F<S>)) -> (F<S>, F<S>) {
    (a * c - b * d, a * d + b * c)
}

#[inline(always)]
pub(super) fn pre<S: Simd>(s: S, x: &[f32], w: &[[f32; 2]], re: &mut [f32], im: &mut [f32]) {
    let x = x.as_chunks::<{ 2 * N }>().0;
    let w = w.as_flattened().as_chunks::<{ 2 * N }>().0;
    for (k, (r, j)) in re
        .as_chunks_mut::<N>()
        .0
        .iter_mut()
        .zip(im.as_chunks_mut::<N>().0)
        .enumerate()
    {
        let a = parts(s, &x[k]).0;
        let b = parts(s, &x[x.len() - 1 - k]).1.reverse();
        let (real, imag) = rotate(a, b, parts(s, &w[k]));
        real.store_slice(r);
        imag.store_slice(j);
    }
}

#[inline(always)]
fn write<S: Simd>(a: F<S>, b: F<S>, dst: &mut [f32; 2 * N]) {
    let (lo, hi) = a.interleave(-b.reverse());
    lo.store_slice(&mut dst[..N]);
    hi.store_slice(&mut dst[N..]);
}

#[inline(always)]
pub(super) fn post<S: Simd>(s: S, re: &[f32], im: &[f32], w: &[[f32; 2]], x: &mut [f32]) {
    let w = w.as_flattened().as_chunks::<{ 2 * N }>().0;
    let re = re.as_chunks::<N>().0;
    let im = im.as_chunks::<N>().0;
    let x = x.as_chunks_mut::<{ 2 * N }>().0;
    for k in 0..x.len() / 2 {
        let m = x.len() - 1 - k;
        let (a, b) = one(s, re, im, w, k);
        let (c, d) = one(s, re, im, w, m);
        write(a, d, &mut x[k]);
        write(c, b, &mut x[m]);
    }
    if x.len() % 2 == 1 {
        let k = x.len() / 2;
        let (a, b) = one(s, re, im, w, k);
        write(a, b, &mut x[k]);
    }
}

#[inline(always)]
fn one<S: Simd>(
    s: S,
    re: &[[f32; N]],
    im: &[[f32; N]],
    w: &[[f32; 2 * N]],
    k: usize,
) -> (F<S>, F<S>) {
    rotate(
        F::from_slice(s, &re[k]),
        F::from_slice(s, &im[k]),
        parts(s, &w[k]),
    )
}

/// The QMF bank supplies eight independent transforms in each row.
#[inline(always)]
pub(super) fn rotate_lanes<S: Simd>(
    s: S,
    re: &[f32],
    im: &[f32],
    c: f32,
    d: f32,
) -> (fearless_simd::f32x8<S>, fearless_simd::f32x8<S>) {
    let x = fearless_simd::f32x8::from_slice(s, re);
    let y = fearless_simd::f32x8::from_slice(s, im);
    (x * c - y * d, x * d + y * c)
}

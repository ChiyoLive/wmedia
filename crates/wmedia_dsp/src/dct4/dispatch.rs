use super::portable::{self, Fft};
use fearless_simd::{Level, SimdBase, dispatch};
use std::f64::consts::PI;

/// Backend selected once when preparing the transform.
#[derive(Clone, Copy)]
pub struct Rotations {
    pub(super) level: Level,
    #[cfg(target_arch = "x86_64")]
    avx2: Option<super::x86::avx2::Avx2>,
}

impl Rotations {
    /// Use the common vector kernels without any handwritten override.
    pub fn portable() -> Self {
        Self {
            level: Level::new(),
            #[cfg(target_arch = "x86_64")]
            avx2: None,
        }
    }

    /// Use AVX2 rotations when the CPU and operating system support them.
    pub fn detect() -> Self {
        Self {
            level: Level::new(),
            #[cfg(target_arch = "x86_64")]
            avx2: super::x86::avx2::Avx2::detect(),
        }
    }

    /// Pair even samples with reversed odd samples and rotate into the FFT input.
    /// Panics unless x has 2N samples, the other slices N, and N is divisible by 8.
    #[cfg_attr(not(target_arch = "x86_64"), inline(always))]
    pub fn pre(self, x: &[f32], w: &[[f32; 2]], re: &mut [f32], im: &mut [f32]) {
        check(x, w, re, im);
        #[cfg(target_arch = "x86_64")]
        if let Some(avx2) = self.avx2 {
            return avx2.pre(x, w, re, im);
        }
        dispatch!(self.level, s => portable::pre(s, x, w, re, im))
    }

    /// Rotate FFT outputs and interleave the real and reversed negated imaginary parts.
    /// Panics for the same length errors as [Self::pre].
    #[cfg_attr(not(target_arch = "x86_64"), inline(always))]
    pub fn post(self, re: &[f32], im: &[f32], w: &[[f32; 2]], x: &mut [f32]) {
        check(x, w, re, im);
        #[cfg(target_arch = "x86_64")]
        if let Some(avx2) = self.avx2 {
            return avx2.post(re, im, w, x);
        }
        dispatch!(self.level, s => portable::post(s, re, im, w, x))
    }
}

fn check(x: &[f32], w: &[[f32; 2]], re: &[f32], im: &[f32]) {
    assert!(w.len().is_multiple_of(8));
    assert_eq!(x.len(), w.len() * 2);
    assert_eq!(re.len(), w.len());
    assert_eq!(im.len(), w.len());
}

/// DCT-IV with reusable rotations, FFT factors and scratch space.
#[derive(Clone)]
pub struct Dct4 {
    fft: Fft,
    pub(super) rotations: Rotations,
    // Rotation before and after the FFT.
    pre: Vec<[f32; 2]>,
    post: Vec<[f32; 2]>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Dct4 {
    /// `scale` multiplies the unnormalized cosine sum.
    /// Panics unless the length is a power of two from 32 to 4096.
    pub fn new(m: usize, scale: f64) -> Self {
        Self::side_by_side(m, scale, 1)
    }

    /// As in [Self::new], or eight parallel transforms of length 32 or 64.
    /// Panics for other length and lane combinations.
    pub fn side_by_side(m: usize, scale: f64, lanes: usize) -> Self {
        assert!(
            (lanes == 1 && m.is_power_of_two() && (32..=4096).contains(&m))
                || (lanes == 8 && matches!(m, 32 | 64))
        );
        let rotation = |k: usize| {
            let a = -PI * (8 * k + 1) as f64 / (8 * m) as f64;
            (a.cos(), a.sin())
        };
        let single = |(c, s): (f64, f64)| [c as f32, s as f32];
        Self {
            fft: Fft::new(m / 2, lanes),
            rotations: Rotations::detect(),
            pre: (0..m / 2)
                .map(|k| single((scale * rotation(k).0, scale * rotation(k).1)))
                .collect(),
            post: (0..m / 2).map(|k| single(rotation(k))).collect(),
            re: vec![0.; m / 2 * lanes],
            im: vec![0.; m / 2 * lanes],
        }
    }

    /// Eight transforms in place, one for each lane. Panics if the dimensions
    /// differ from those used to construct the plan.
    pub fn run_lanes<const N: usize>(&mut self, x: &mut [[f32; N]]) {
        let m = x.len();
        assert!(N == 8 && m == self.pre.len() * 2 && m * N == self.re.len() * 2);
        dispatch!(self.rotations.level, s => self.lanes(s, x))
    }

    #[inline(always)]
    fn lanes<const N: usize>(&mut self, simd: impl fearless_simd::Simd, x: &mut [[f32; N]]) {
        let m = x.len();
        let rows = self.re.as_chunks_mut::<N>().0.iter_mut();
        let rows = rows.zip(self.im.as_chunks_mut::<N>().0);
        for ((n, &[c, s]), (re, im)) in self.pre.iter().enumerate().zip(rows) {
            let (r, i) = portable::rotate_lanes(simd, &x[2 * n], &x[m - 1 - 2 * n], c, s);
            r.store_slice(re);
            i.store_slice(im);
        }
        self.fft.run(simd, &mut self.re, &mut self.im);
        let rows = self.re.as_chunks::<N>().0.iter();
        let rows = rows.zip(self.im.as_chunks::<N>().0);
        for ((k, &[c, s]), (a, b)) in self.post.iter().enumerate().zip(rows) {
            let (r, i) = portable::rotate_lanes(simd, a, b, c, s);
            r.store_slice(&mut x[2 * k]);
            (-i).store_slice(&mut x[m - 1 - 2 * k]);
        }
    }

    /// Transform in place. Panics unless this is a single-lane plan and
    /// the length matches.
    pub fn run(&mut self, x: &mut [f32]) {
        self.rotations.pre(x, &self.pre, &mut self.re, &mut self.im);
        dispatch!(self.rotations.level, s => self.fft.run(s, &mut self.re, &mut self.im));
        self.rotations.post(&self.re, &self.im, &self.post, x);
    }
}

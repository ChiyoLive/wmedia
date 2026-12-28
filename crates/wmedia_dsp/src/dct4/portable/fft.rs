//! Stockham FFT on groups of four columns. Consecutive lanes belong to
//! independent butterflies, including for eight side-by-side transforms.
use fearless_simd::{Simd, SimdBase, f32x4 as F};
use std::f64::consts::PI;

const WIDTH: usize = 4;
type Rows<const N: usize> = [[f32; N]; 4];

// Stockham transform on split arrays, with four points at a time. It needs no
// bit reversal. Several transforms next to each other, with the same point of
// all of them in a row, are like the later steps of a long one.
#[derive(Clone)]
pub(in crate::dct4) struct Fft {
    // The first pass of a single transform uses four different angles
    // per butterfly. Store the sine and cosine vectors in processing order.
    first: Vec<[[[f32; WIDTH]; 2]; 3]>,
    // Three factors for each group of four points, for each step.
    twiddles: Vec<Vec<[(f32, f32); 3]>>,
    // A last step with two points.
    odd: bool,
    re: Vec<f32>,
    im: Vec<f32>,
}

#[inline(always)]
fn butterfly<S: Simd>(
    simd: S,
    re: Rows<WIDTH>,
    im: Rows<WIDTH>,
    twiddles: [[[f32; WIDTH]; 2]; 3],
) -> [Rows<WIDTH>; 2] {
    let re = re.map(|r| F::from_slice(simd, &r));
    let im = im.map(|r| F::from_slice(simd, &r));
    let (ar, ai) = (re[0] + re[2], im[0] + im[2]);
    let (br, bi) = (re[1] + re[3], im[1] + im[3]);
    let (cr, ci) = (re[0] - re[2], im[0] - im[2]);
    let (dr, di) = (im[1] - im[3], re[3] - re[1]);
    let turn = |n: usize, r: F<S>, i: F<S>| {
        let [c, s] = twiddles[n].map(|v| F::from_slice(simd, &v));
        (r * c - i * s, r * s + i * c)
    };
    let (r1, i1) = turn(0, cr + dr, ci + di);
    let (r2, i2) = turn(1, ar - br, ai - bi);
    let (r3, i3) = turn(2, cr - dr, ci - di);
    [
        [ar + br, r1, r2, r3].map(|v| v.to_array()),
        [ai + bi, i1, i2, i3].map(|v| v.to_array()),
    ]
}

impl Fft {
    pub(in crate::dct4) fn new(n: usize, lanes: usize) -> Self {
        assert!(n.is_power_of_two() && (lanes == 1 || lanes.is_multiple_of(WIDTH)));
        let mut twiddles = Vec::new();
        let mut first = Vec::new();
        let mut left = n;
        while left >= 4 {
            let factor = |p: usize| {
                let a = -2. * PI * p as f64 / left as f64;
                (a.cos() as f32, a.sin() as f32)
            };
            let factors = |p| [factor(p), factor(2 * p), factor(3 * p)];
            if lanes == 1 && left == n {
                assert!(n.is_multiple_of(4 * WIDTH));
                for p in (0..left / 4).step_by(WIDTH) {
                    let w: [_; WIDTH] = std::array::from_fn(|i| factors(p + i));
                    first.push(std::array::from_fn(|k| {
                        [w.map(|t| t[k].0), w.map(|t| t[k].1)]
                    }));
                }
            } else {
                twiddles.push((0..left / 4).map(factors).collect());
            }
            left /= 4;
        }
        Self {
            first,
            twiddles,
            odd: left == 2,
            re: vec![0.; n * lanes],
            im: vec![0.; n * lanes],
        }
    }

    // The first step of a single transform, where the results of a group are
    // next to each other.
    #[inline(always)]
    fn first_step<S: Simd>(&mut self, simd: S, re: &[f32], im: &[f32]) {
        let re = re.as_chunks::<WIDTH>().0;
        let im = im.as_chunks::<WIDTH>().0;
        let quarter = re.len() / 4;
        let out_re = self.re.as_chunks_mut::<{ 4 * WIDTH }>().0;
        let out_im = self.im.as_chunks_mut::<{ 4 * WIDTH }>().0;
        for (p, ((r, j), &w)) in out_re.iter_mut().zip(out_im).zip(&self.first).enumerate() {
            let [real, imag] = butterfly(
                simd,
                std::array::from_fn(|q| re[p + q * quarter]),
                std::array::from_fn(|q| im[p + q * quarter]),
                w,
            );
            for i in 0..WIDTH {
                for q in 0..4 {
                    r[4 * i + q] = real[q][i];
                    j[4 * i + q] = imag[q][i];
                }
            }
        }
    }

    // One row of a group holds STRIDE vectors. Give the compiler the
    // exact row width so every butterfly can read and write whole vectors.
    #[inline(always)]
    fn step<const STRIDE: usize>(&mut self, simd: impl Simd, step: usize, re: &[f32], im: &[f32]) {
        let re = re.as_chunks::<WIDTH>().0.as_chunks::<STRIDE>().0;
        let im = im.as_chunks::<WIDTH>().0.as_chunks::<STRIDE>().0;
        let quarter = re.len() / 4;
        fn groups<const N: usize>(x: &mut [f32]) -> &mut [[[[f32; WIDTH]; N]; 4]] {
            x.as_chunks_mut::<WIDTH>()
                .0
                .as_chunks_mut::<N>()
                .0
                .as_chunks_mut::<4>()
                .0
        }
        let outs = groups::<STRIDE>(&mut self.re)
            .iter_mut()
            .zip(groups::<STRIDE>(&mut self.im));
        for ((p, w), (out_re, out_im)) in self.twiddles[step].iter().enumerate().zip(outs) {
            let w = w.map(|w| [[w.0; WIDTH], [w.1; WIDTH]]);
            let r = [0, 1, 2, 3].map(|q| &re[p + q * quarter]);
            let j = [0, 1, 2, 3].map(|q| &im[p + q * quarter]);
            for i in 0..STRIDE {
                let [real, imag] = butterfly(simd, r.map(|row| row[i]), j.map(|row| row[i]), w);
                for q in 0..4 {
                    out_re[q][i] = real[q];
                    out_im[q][i] = imag[q];
                }
            }
        }
    }

    #[inline(always)]
    pub(in crate::dct4) fn run<S: Simd>(&mut self, simd: S, re: &mut Vec<f32>, im: &mut Vec<f32>) {
        let n = re.len();
        let mut stride = n >> (2 * self.twiddles.len() + usize::from(self.odd));
        if !self.first.is_empty() {
            self.first_step(simd, re, im);
            std::mem::swap(re, &mut self.re);
            std::mem::swap(im, &mut self.im);
        }
        for step in 0..self.twiddles.len() {
            match stride / WIDTH {
                1 => self.step::<1>(simd, step, re, im),
                4 => self.step::<4>(simd, step, re, im),
                16 => self.step::<16>(simd, step, re, im),
                64 => self.step::<64>(simd, step, re, im),
                2 => self.step::<2>(simd, step, re, im),
                8 => self.step::<8>(simd, step, re, im),
                _ => unreachable!("DCT-IV stride"),
            }
            std::mem::swap(re, &mut self.re);
            std::mem::swap(im, &mut self.im);
            stride *= 4;
        }
        if self.odd {
            for x in [re, im] {
                let (a, b) = x.split_at_mut(n / 2);
                for (a, b) in a
                    .as_chunks_mut::<WIDTH>()
                    .0
                    .iter_mut()
                    .zip(b.as_chunks_mut::<WIDTH>().0)
                {
                    let x = F::from_slice(simd, a);
                    let y = F::from_slice(simd, b);
                    (x + y).store_slice(a);
                    (x - y).store_slice(b);
                }
            }
        }
    }
}

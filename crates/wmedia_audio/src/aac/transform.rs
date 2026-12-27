//! Transforms and windows that the encoder and the decoder share.
use std::f64::consts::PI;
use wmedia_dsp::dct4::Rotations;

pub const FRAME: usize = 1024;
pub const SHORT: usize = 128;
// The first short window of a frame starts here.
pub const SHORT_START: usize = 448;

/// Window sequence, numbered as in the bitstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sequence {
    Long = 0,
    Start = 1,
    Short = 2,
    Stop = 3,
}

// Values that are calculated together. Arrays of a fixed size let the
// compiler use vectors.
const WIDTH: usize = 4;

type Rows<const N: usize> = [[f32; N]; 4];

// Stockham transform on split arrays, with four points at a time. It needs no
// bit reversal. Several transforms next to each other, with the same point of
// all of them in a row, are like the later steps of a long one.
#[derive(Clone)]
struct Fft {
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

// Four points of a transform for each of N columns.
#[inline(always)]
fn butterfly<const N: usize>(
    re: Rows<N>,
    im: Rows<N>,
    twiddles: [[[f32; N]; 2]; 3],
) -> [Rows<N>; 2] {
    let mut out = [[[0.; N]; 4]; 2];
    for i in 0..N {
        let (ar, ai) = (re[0][i] + re[2][i], im[0][i] + im[2][i]);
        let (br, bi) = (re[1][i] + re[3][i], im[1][i] + im[3][i]);
        let (cr, ci) = (re[0][i] - re[2][i], im[0][i] - im[2][i]);
        // Turned by a quarter.
        let (dr, di) = (im[1][i] - im[3][i], re[3][i] - re[1][i]);
        let turn = |n: usize, re: f32, im: f32| {
            let [c, s] = [twiddles[n][0][i], twiddles[n][1][i]];
            (re * c - im * s, re * s + im * c)
        };
        (out[0][0][i], out[1][0][i]) = (ar + br, ai + bi);
        (out[0][1][i], out[1][1][i]) = turn(0, cr + dr, ci + di);
        (out[0][2][i], out[1][2][i]) = turn(1, ar - br, ai - bi);
        (out[0][3][i], out[1][3][i]) = turn(2, cr - dr, ci - di);
    }
    out
}

impl Fft {
    fn new(n: usize, lanes: usize) -> Self {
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
    fn first_step(&mut self, re: &[f32], im: &[f32]) {
        let re = re.as_chunks::<WIDTH>().0;
        let im = im.as_chunks::<WIDTH>().0;
        let quarter = re.len() / 4;
        let out_re = self.re.as_chunks_mut::<{ 4 * WIDTH }>().0;
        let out_im = self.im.as_chunks_mut::<{ 4 * WIDTH }>().0;
        for (p, ((r, j), &w)) in out_re.iter_mut().zip(out_im).zip(&self.first).enumerate() {
            let [real, imag] = butterfly(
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
    fn step<const STRIDE: usize>(&mut self, step: usize, re: &[f32], im: &[f32]) {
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
                let [real, imag] = butterfly(r.map(|row| row[i]), j.map(|row| row[i]), w);
                for q in 0..4 {
                    out_re[q][i] = real[q];
                    out_im[q][i] = imag[q];
                }
            }
        }
    }

    fn run(&mut self, re: &mut Vec<f32>, im: &mut Vec<f32>) {
        let n = re.len();
        let mut stride = n >> (2 * self.twiddles.len() + usize::from(self.odd));
        if !self.first.is_empty() {
            self.first_step(re, im);
            std::mem::swap(re, &mut self.re);
            std::mem::swap(im, &mut self.im);
        }
        for step in 0..self.twiddles.len() {
            match stride / WIDTH {
                1 => self.step::<1>(step, re, im),
                4 => self.step::<4>(step, re, im),
                16 => self.step::<16>(step, re, im),
                #[cfg(feature = "he-aac")]
                2 => self.step::<2>(step, re, im),
                #[cfg(feature = "he-aac")]
                8 => self.step::<8>(step, re, im),
                _ => unreachable!("AAC transform stride"),
            }
            std::mem::swap(re, &mut self.re);
            std::mem::swap(im, &mut self.im);
            stride *= 4;
        }
        if self.odd {
            for x in [re, im] {
                let (a, b) = x.split_at_mut(n / 2);
                for (a, b) in a.iter_mut().zip(b) {
                    (*a, *b) = (*a + *b, *a - *b);
                }
            }
        }
    }
}

// Complex numbers times another one. Separate results help the compiler.
#[cfg(feature = "he-aac")]
#[inline(always)]
fn rotate<const N: usize>(re: &[f32; N], im: &[f32; N], c: f32, s: f32) -> [[f32; N]; 2] {
    let mut out = [[0.; N]; 2];
    for i in 0..N {
        out[0][i] = re[i] * c - im[i] * s;
    }
    for i in 0..N {
        out[1][i] = re[i] * s + im[i] * c;
    }
    out
}

/// DCT-IV for AAC long and short blocks or parallel SBR slots.
#[derive(Clone)]
pub struct Dct4 {
    fft: Fft,
    rotations: Rotations,
    // Rotation before and after the FFT.
    pre: Vec<[f32; 2]>,
    post: Vec<[f32; 2]>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Dct4 {
    /// `scale` multiplies the result.
    pub fn new(m: usize, scale: f64) -> Self {
        Self::side_by_side(m, scale, 1)
    }

    /// Number of transforms to process side by side.
    pub fn side_by_side(m: usize, scale: f64, lanes: usize) -> Self {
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

    /// Several transforms in place, one for each lane.
    #[cfg(feature = "he-aac")]
    pub fn run_lanes<const N: usize>(&mut self, x: &mut [[f32; N]]) {
        let m = x.len();
        let rows = self.re.as_chunks_mut::<N>().0.iter_mut();
        let rows = rows.zip(self.im.as_chunks_mut::<N>().0);
        for ((n, &[c, s]), (re, im)) in self.pre.iter().enumerate().zip(rows) {
            [*re, *im] = rotate(&x[2 * n], &x[m - 1 - 2 * n], c, s);
        }
        self.fft.run(&mut self.re, &mut self.im);
        let rows = self.re.as_chunks::<N>().0.iter();
        let rows = rows.zip(self.im.as_chunks::<N>().0);
        for ((k, &[c, s]), (a, b)) in self.post.iter().enumerate().zip(rows) {
            let [a, b] = rotate(a, b, c, s);
            x[2 * k] = a;
            x[m - 1 - 2 * k] = b.map(|v| -v);
        }
    }

    /// Transform in place.
    pub fn run(&mut self, x: &mut [f32]) {
        self.rotations.pre(x, &self.pre, &mut self.re, &mut self.im);
        self.fft.run(&mut self.re, &mut self.im);
        self.rotations.post(&self.re, &self.im, &self.post, x);
    }
}

/// Rising half of a sine window.
pub fn sine_slope(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (PI * (i as f64 + 0.5) / (2 * n) as f64).sin() as f32)
        .collect()
}

// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! The mixed-radix FFT under the MDCT, ported from libopus 1.6.1's celt/kiss_fft.c.
//! Copyright (c) 2003-2004 Mark Borgerding, 2005-2007 Xiph.Org Foundation, and 2008 Gregory Maxwell.

use super::tables::FFT_TWIDDLES;

/// A complex sample.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::codec) struct Cpx {
    pub r: f32,
    pub i: f32,
}

impl Cpx {
    fn add(self, other: Self) -> Self {
        Self {
            r: self.r + other.r,
            i: self.i + other.i,
        }
    }

    fn sub(self, other: Self) -> Self {
        Self {
            r: self.r - other.r,
            i: self.i - other.i,
        }
    }

    fn mul(self, other: Self) -> Self {
        Self {
            r: self.r * other.r - self.i * other.i,
            i: self.r * other.i + self.i * other.r,
        }
    }
}

/// One FFT size's precomputed plan.
#[derive(Debug)]
pub(in crate::codec) struct FftState {
    pub nfft: usize,
    /// The forward transform's normalization, which the encoder's MDCT and tonality analysis apply.
    pub scale: f32,
    pub bitrev: &'static [i16],
}

fn twiddle(index: usize) -> Cpx {
    let [r, i] = FFT_TWIDDLES[index];
    Cpx { r, i }
}

/// libopus's `opus_fft`: the forward transform of `input` into `output`, scaled by
/// `1 / nfft`.
pub(in crate::codec) fn fft(state: &FftState, input: &[Cpx], output: &mut [Cpx]) {
    for (x, &rev) in input[..state.nfft].iter().zip(state.bitrev) {
        output[rev as usize] = Cpx {
            r: x.r * state.scale,
            i: x.i * state.scale,
        };
    }
    fft_impl(state, output);
}

/// Transform `data`, already in bit-reversed order, in place and unnormalized.
pub(super) fn fft_impl(state: &FftState, data: &mut [Cpx]) {
    match state.nfft {
        480 => transform::<480>(data),
        240 => transform::<240>(data),
        120 => transform::<120>(data),
        60 => transform::<60>(data),
        _ => unreachable!("unsupported Opus FFT size"),
    }
}

// The four sizes are 5 × 3 × {4, 8, 16, 32}. Specialize each transform so the
// butterfly widths and twiddle strides are known at compile time.
fn transform<const N: usize>(data: &mut [Cpx]) {
    let data = &mut data[..N];
    let stride = FFT_TWIDDLES.len() / N;
    first_stage(data);
    if matches!(N, 120 | 480) {
        bfly2(data);
    }
    if N >= 240 {
        bfly4(data, 15 * stride, N / 60);
    }
    bfly3(data, 5 * stride, N / 15);
    bfly5(data, stride, N / 5);
}

// The first radix-4 butterflies have unit twiddles.
fn first_stage(data: &mut [Cpx]) {
    for f in data.as_chunks_mut::<4>().0 {
        let scratch0 = f[0].sub(f[2]);
        f[0] = f[0].add(f[2]);
        let scratch1 = f[1].add(f[3]);
        f[2] = f[0].sub(scratch1);
        f[0] = f[0].add(scratch1);
        let scratch1 = f[1].sub(f[3]);
        f[1] = Cpx {
            r: scratch0.r + scratch1.i,
            i: scratch0.i - scratch1.r,
        };
        f[3] = Cpx {
            r: scratch0.r - scratch1.i,
            i: scratch0.i + scratch1.r,
        };
    }
}

fn bfly2(data: &mut [Cpx]) {
    // libopus spells it 0.7071067812f, the same f32.
    let tw = std::f32::consts::FRAC_1_SQRT_2;
    for f in data.as_chunks_mut::<8>().0 {
        let t = f[4];
        f[4] = f[0].sub(t);
        f[0] = f[0].add(t);
        let t = Cpx {
            r: (f[5].r + f[5].i) * tw,
            i: (f[5].i - f[5].r) * tw,
        };
        f[5] = f[1].sub(t);
        f[1] = f[1].add(t);
        let t = Cpx {
            r: f[6].i,
            i: -f[6].r,
        };
        f[6] = f[2].sub(t);
        f[2] = f[2].add(t);
        let t = Cpx {
            r: (f[7].i - f[7].r) * tw,
            i: -(f[7].i + f[7].r) * tw,
        };
        f[7] = f[3].sub(t);
        f[3] = f[3].add(t);
    }
}

#[inline(always)]
fn bfly4(data: &mut [Cpx], fstride: usize, m: usize) {
    let (m2, m3) = (2 * m, 3 * m);
    for data in data.chunks_exact_mut(4 * m) {
        for k in 0..m {
            let scratch0 = data[k + m].mul(twiddle(k * fstride));
            let scratch1 = data[k + m2].mul(twiddle(2 * k * fstride));
            let scratch2 = data[k + m3].mul(twiddle(3 * k * fstride));
            let scratch5 = data[k].sub(scratch1);
            data[k] = data[k].add(scratch1);
            let scratch3 = scratch0.add(scratch2);
            let scratch4 = scratch0.sub(scratch2);
            data[k + m2] = data[k].sub(scratch3);
            data[k] = data[k].add(scratch3);
            data[k + m] = Cpx {
                r: scratch5.r + scratch4.i,
                i: scratch5.i - scratch4.r,
            };
            data[k + m3] = Cpx {
                r: scratch5.r - scratch4.i,
                i: scratch5.i + scratch4.r,
            };
        }
    }
}

#[inline(always)]
fn bfly3(data: &mut [Cpx], fstride: usize, m: usize) {
    let m2 = 2 * m;
    let epi3 = twiddle(fstride * m);
    for data in data.chunks_exact_mut(3 * m) {
        for k in 0..m {
            let scratch1 = data[k + m].mul(twiddle(k * fstride));
            let scratch2 = data[k + m2].mul(twiddle(2 * k * fstride));
            let scratch3 = scratch1.add(scratch2);
            let mut scratch0 = scratch1.sub(scratch2);
            data[k + m] = Cpx {
                r: data[k].r - scratch3.r * 0.5,
                i: data[k].i - scratch3.i * 0.5,
            };
            scratch0.r *= epi3.i;
            scratch0.i *= epi3.i;
            data[k] = data[k].add(scratch3);
            data[k + m2] = Cpx {
                r: data[k + m].r + scratch0.i,
                i: data[k + m].i - scratch0.r,
            };
            data[k + m] = Cpx {
                r: data[k + m].r - scratch0.i,
                i: data[k + m].i + scratch0.r,
            };
        }
    }
}

#[inline(always)]
fn bfly5(data: &mut [Cpx], fstride: usize, m: usize) {
    let ya = twiddle(fstride * m);
    let yb = twiddle(fstride * 2 * m);
    for u in 0..m {
        let (k0, k1, k2, k3, k4) = (u, m + u, 2 * m + u, 3 * m + u, 4 * m + u);
        let scratch0 = data[k0];
        let scratch1 = data[k1].mul(twiddle(u * fstride));
        let scratch2 = data[k2].mul(twiddle(2 * u * fstride));
        let scratch3 = data[k3].mul(twiddle(3 * u * fstride));
        let scratch4 = data[k4].mul(twiddle(4 * u * fstride));
        let scratch7 = scratch1.add(scratch4);
        let scratch10 = scratch1.sub(scratch4);
        let scratch8 = scratch2.add(scratch3);
        let scratch9 = scratch2.sub(scratch3);
        data[k0] = Cpx {
            r: data[k0].r + (scratch7.r + scratch8.r),
            i: data[k0].i + (scratch7.i + scratch8.i),
        };
        let scratch5 = Cpx {
            r: scratch0.r + (scratch7.r * ya.r + scratch8.r * yb.r),
            i: scratch0.i + (scratch7.i * ya.r + scratch8.i * yb.r),
        };
        let scratch6 = Cpx {
            r: scratch10.i * ya.i + scratch9.i * yb.i,
            i: -(scratch10.r * ya.i + scratch9.r * yb.i),
        };
        data[k1] = scratch5.sub(scratch6);
        data[k4] = scratch5.add(scratch6);
        let scratch11 = Cpx {
            r: scratch0.r + (scratch7.r * yb.r + scratch8.r * ya.r),
            i: scratch0.i + (scratch7.i * yb.r + scratch8.i * ya.r),
        };
        let scratch12 = Cpx {
            r: scratch9.i * ya.i - scratch10.i * yb.i,
            i: scratch10.r * yb.i - scratch9.r * ya.i,
        };
        data[k2] = scratch11.add(scratch12);
        data[k3] = scratch11.sub(scratch12);
    }
}

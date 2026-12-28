// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Mixed-radix CELT FFT, from libopus 1.6.1's celt/kiss_fft.c.
//! Copyright (c) 2003-2004 Mark Borgerding, 2005-2007 Xiph.Org Foundation,
//! and 2008 Gregory Maxwell.
use super::super::Complex;
use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, prelude::*};

#[derive(Clone, Copy)]
pub(super) struct Four<S: Simd> {
    pub(super) r: V<S>,
    pub(super) i: V<S>,
}

impl<S: Simd> Four<S> {
    #[inline(always)]
    pub(super) fn read(s: S, src: &[Complex]) -> Self {
        let src = &src[..4];
        Self {
            r: V::from_fn(s, |k| src[k].r),
            i: V::from_fn(s, |k| src[k].i),
        }
    }
    #[inline(always)]
    pub(super) fn write(self, dst: &mut [Complex]) {
        let dst = &mut dst[..4];
        let (re, im) = (self.r.to_array(), self.i.to_array());
        for k in 0..4 {
            dst[k] = Complex { r: re[k], i: im[k] };
        }
    }
    // Between the first and last radix the scratch buffer holds four
    // reals followed by four imaginaries, making both vectors contiguous.
    #[inline(always)]
    fn unpack(s: S, src: &[Complex]) -> Self {
        let [a, b, c, d] = *src.first_chunk::<4>().unwrap();
        Self {
            r: V::from_slice(s, &[a.r, a.i, b.r, b.i]),
            i: V::from_slice(s, &[c.r, c.i, d.r, d.i]),
        }
    }

    #[inline(always)]
    fn pack(self, dst: &mut [Complex]) {
        let [a, b, c, d] = self.r.to_array();
        let [e, f, g, h] = self.i.to_array();
        *dst.first_chunk_mut::<4>().unwrap() = [
            Complex { r: a, i: b },
            Complex { r: c, i: d },
            Complex { r: e, i: f },
            Complex { r: g, i: h },
        ];
    }
    #[inline(always)]
    pub(super) fn scatter(self, dst: &mut [Complex], indices: &[i16]) {
        let (re, im) = (self.r.to_array(), self.i.to_array());
        for k in 0..4 {
            dst[indices[k] as usize] = Complex { r: re[k], i: im[k] };
        }
    }
    #[inline(always)]
    fn add(self, b: Self) -> Self {
        Self {
            r: self.r + b.r,
            i: self.i + b.i,
        }
    }
    #[inline(always)]
    fn sub(self, b: Self) -> Self {
        Self {
            r: self.r - b.r,
            i: self.i - b.i,
        }
    }
    #[inline(always)]
    fn mul(self, b: Self) -> Self {
        Self {
            r: self.r * b.r - self.i * b.i,
            i: self.r * b.i + self.i * b.r,
        }
    }
    #[inline(always)]
    pub(super) fn scaled(self, a: f32) -> Self {
        Self {
            r: self.r * a,
            i: self.i * a,
        }
    }
}

/// Scale and permute four complex inputs at a time into the FFT buffer.
/// The permutation has one index per input and covers whole groups.
pub fn fft_input(data: &mut [Complex], input: &[Complex], order: &[i16], scale: f32) {
    assert!(order.len().is_multiple_of(4) && input.len() >= order.len());
    let s = baseline();
    for (v, index) in input
        .as_chunks::<4>()
        .0
        .iter()
        .zip(order.as_chunks::<4>().0)
    {
        Four::read(s, v).scaled(scale).scatter(data, index);
    }
}

// Prepack the fixed 480-point table once at compile time. Successive
// stages then load both components without striding through a circle.
#[derive(Clone, Copy)]
struct Rotation {
    r: [f32; 4],
    i: [f32; 4],
}

/// Precomputed rotations shared by all four CELT FFT lengths.
pub struct FftRotations {
    four: [[Rotation; 3]; 3],
    three: [[Rotation; 2]; 15],
    five: [[Rotation; 4]; 45],
    epi3: f32,
    roots: [[f32; 2]; 2],
}

impl FftRotations {
    /// Pack the CELT unit circle in the order of the butterflies.
    pub const fn new(table: &[[f32; 2]; 480]) -> Self {
        const fn pack<const T: usize, const N: usize>(
            table: &[[f32; 2]; 480],
            min: usize,
        ) -> [[Rotation; T]; N] {
            let mut result = [[Rotation {
                r: [0.; 4],
                i: [0.; 4],
            }; T]; N];
            // Each longer FFT doubles the groups of this radix.
            // For g groups there are g - min earlier groups.
            let mut groups = min;
            while groups <= N {
                let stride = 480 / ((T + 1) * groups * 4);
                let mut k = 0;
                while k < groups {
                    let mut i = 0;
                    while i < T {
                        let out = &mut result[groups - min + k][i];
                        let mut j = 0;
                        while j < 4 {
                            let [r, im] = table[(4 * k + j) * (i + 1) * stride];
                            out.r[j] = r;
                            out.i[j] = im;
                            j += 1;
                        }
                        i += 1;
                    }
                    k += 1;
                }
                groups *= 2;
            }
            result
        }
        Self {
            four: pack(table, 1),
            three: pack(table, 1),
            five: pack(table, 3),
            epi3: table[160][1],
            roots: [table[96], table[192]],
        }
    }
}

/// In-place, unnormalized FFT on 60, 120, 240 or 480 bit-reversed
/// complex samples. The unit circle table always spans 480 points.
pub fn fft(data: &mut [Complex], twiddles: &FftRotations) {
    let s = baseline();
    match data.len() {
        60 => transform::<60, _>(s, data, twiddles),
        120 => transform::<120, _>(s, data, twiddles),
        240 => transform::<240, _>(s, data, twiddles),
        480 => transform::<480, _>(s, data, twiddles),
        _ => panic!("unsupported Opus FFT length"),
    }
}

fn transform<const N: usize, S: Simd>(s: S, data: &mut [Complex], tw: &FftRotations) {
    let data = &mut data[..N];
    // The first radix-four stage has unit twiddles. Pair the real and
    // imaginary halves of two butterflies in one four-element vector.
    for row in data.as_chunks_mut::<4>().0 {
        let [a, b, c, d] = *row;
        let x = V::from_slice(s, &[a.r, a.i, b.r, b.i]);
        let y = V::from_slice(s, &[c.r, c.i, d.r, d.i]);
        let [ar, ai, br, bi] = (x + y).to_array();
        let [cr, ci, dr, di] = (x - y).to_array();
        let u = V::from_slice(s, &[ar, ai, cr, ci]);
        let v = V::from_slice(s, &[br, bi, di, -dr]);
        let [ar, ai, br, bi] = (u + v).to_array();
        let [cr, ci, dr, di] = (u - v).to_array();
        *row = [
            Complex { r: ar, i: br },
            Complex { r: cr, i: dr },
            Complex { r: ai, i: bi },
            Complex { r: ci, i: di },
        ];
    }
    if N == 120 || N == 480 {
        let w = std::f32::consts::FRAC_1_SQRT_2;
        for row in data.as_chunks_mut::<8>().0 {
            let x = Four::unpack(s, row);
            let y = Four::unpack(s, &row[4..]);
            let [ar, br, cr, dr] = y.r.to_array();
            let [ai, bi, ci, di] = y.i.to_array();
            let t = Four {
                r: V::from_slice(s, &[ar, (br + bi) * w, ci, (di - dr) * w]),
                i: V::from_slice(s, &[ai, (bi - br) * w, -cr, -(di + dr) * w]),
            };
            x.add(t).pack(row);
            x.sub(t).pack(&mut row[4..]);
        }
    }
    // From here on, run four adjacent butterflies together. All supported
    // lengths have a whole number of groups at each radix.
    if N >= 240 {
        let m = N / 60;
        for group in data.chunks_exact_mut(4 * m) {
            for k in (0..m).step_by(4) {
                let [a, b, c, d] = inputs::<4, _>(s, group, k, m, &tw.four[m / 4 - 1 + k / 4]);
                let (u, v) = (a.add(c), a.sub(c));
                let (p, q) = (b.add(d), b.sub(d));
                let t = Four { r: q.i, i: -q.r };
                write(group, k, m, [u.add(p), v.add(t), u.sub(p), v.sub(t)]);
            }
        }
    }
    let m = N / 15;
    let w = tw.epi3;
    for group in data.chunks_exact_mut(3 * m) {
        for k in (0..m).step_by(4) {
            let [a, b, c] = inputs::<3, _>(s, group, k, m, &tw.three[m / 4 - 1 + k / 4]);
            let p = b.add(c);
            let q = b.sub(c).scaled(w);
            let h = a.sub(p.scaled(0.5));
            let t = Four { r: q.i, i: -q.r };
            write(group, k, m, [a.add(p), h.sub(t), h.add(t)]);
        }
    }
    let m = N / 5;
    let [ar, ai] = tw.roots[0];
    let [br, bi] = tw.roots[1];
    for k in (0..m).step_by(4) {
        let [a, b, c, d, e] = inputs::<5, _>(s, data, k, m, &tw.five[m / 4 - 3 + k / 4]);
        let (p, q) = (b.add(e), b.sub(e));
        let (r, t) = (c.add(d), c.sub(d));
        let u = a.add(p.scaled(ar).add(r.scaled(br)));
        let v = a.add(p.scaled(br).add(r.scaled(ar)));
        let h = q.scaled(ai).add(t.scaled(bi));
        let j = Four { r: h.i, i: -h.r };
        let l = Four {
            r: t.i * ai - q.i * bi,
            i: q.r * bi - t.r * ai,
        };
        write(
            data,
            k,
            m,
            [a.add(p.add(r)), u.sub(j), v.add(l), v.sub(l), u.add(j)],
        );
    }
}

#[inline(always)]
fn inputs<const R: usize, S: Simd>(
    s: S,
    group: &[Complex],
    k: usize,
    m: usize,
    rot: &[Rotation],
) -> [Four<S>; R] {
    std::array::from_fn(|i| {
        let x = Four::unpack(s, &group[k + i * m..][..4]);
        if i == 0 {
            return x;
        }
        let t = &rot[i - 1];
        x.mul(Four {
            r: V::from_slice(s, &t.r),
            i: V::from_slice(s, &t.i),
        })
    })
}

#[inline(always)]
fn write<const R: usize, S: Simd>(group: &mut [Complex], k: usize, m: usize, values: [Four<S>; R]) {
    for (i, v) in values.into_iter().enumerate() {
        if R == 5 {
            v.write(&mut group[k + i * m..]);
        } else {
            v.pack(&mut group[k + i * m..]);
        }
    }
}

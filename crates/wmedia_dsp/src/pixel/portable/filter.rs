use crate::pixel::{
    Cubic, Grid, Tap,
    types::{U, WIDTH},
};
use fearless_simd::{f32x4 as F, prelude::*};

/// Filter four columns at the same height. Each channel holds four independent
/// pixels. Repeated column indices are valid, including in a short final group.
#[inline(always)]
pub fn sample<S: Simd, const N: usize>(
    s: S,
    x: [Tap; 4],
    y: Tap,
    read: impl Fn([usize; 4], usize) -> [F<S>; N],
) -> [F<S>; N] {
    let left = x.map(|t| t.samples[0] as usize);
    let right = x.map(|t| t.samples[1] as usize);
    let w = F::from_fn(s, |i| x[i].right);
    let [top, bottom] = y.samples.map(|row| {
        let a = read(left, row as usize);
        let b = read(right, row as usize);
        std::array::from_fn::<_, N, _>(|i| a[i] + (b[i] - a[i]) * w)
    });
    std::array::from_fn(|i| top[i] + (bottom[i] - top[i]) * y.right)
}

// Difference form preserves constant fields exactly. Keep the horizontal
// and vertical evaluation order identical for all vector backends.
#[inline(always)]
fn weighted<S: Simd, const N: usize>(
    [a, b, c, d]: [[F<S>; N]; 4],
    [p, r, t]: [F<S>; 3],
) -> [F<S>; N] {
    std::array::from_fn(|i| b[i] + (a[i] - b[i]) * p + (c[i] - b[i]) * r + (d[i] - b[i]) * t)
}

/// Filter four columns with separable Catmull-Rom weights. May overshoot at edges.
#[inline(always)]
pub fn cubic<S: Simd, const N: usize>(
    s: S,
    x: [Cubic; 4],
    y: Cubic,
    read: impl Fn([usize; 4], usize) -> [F<S>; N],
) -> [F<S>; N] {
    let horizontal = [0, 2, 3].map(|j| F::from_fn(s, |i| x[i].weights[j]));
    let rows = y.samples.map(|row| {
        weighted(
            std::array::from_fn(|j| read(x.map(|t| t.samples[j] as usize), row as usize)),
            horizontal,
        )
    });
    weighted(rows, [0, 2, 3].map(|i| F::splat(s, y.weights[i])))
}

/// Reduce two equal source rows to one row at half width. The sum with
/// rounding bias fits in ten bits, so narrowing never loses a high bit.
#[inline(always)]
pub fn half_row<S: Simd>(s: S, top: &[u8], bottom: &[u8], out: &mut [u8]) {
    let w = out.len();
    assert_eq!(top.len(), 2 * w);
    assert_eq!(bottom.len(), 2 * w);
    let block = |i: usize| {
        let a = U::from_slice(s, &top[i..i + WIDTH]).pairwise_widening_add();
        let b = U::from_slice(s, &bottom[i..i + WIDTH]).pairwise_widening_add();
        (a + b + 2) >> 2u32
    };
    for (i, group) in out.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
        let x = 2 * i * WIDTH;
        block(x).narrow(block(x + WIDTH)).store_slice(group);
    }
    for (x, dst) in out.iter_mut().enumerate().skip(w / WIDTH * WIDTH) {
        let sum = |p: &[u8]| u16::from(p[2 * x]) + u16::from(p[2 * x + 1]);
        *dst = ((sum(top) + sum(bottom) + 2) >> 2) as u8;
    }
}

impl Grid<'_> {
    #[inline(always)]
    pub(super) fn sample<S: Simd, const N: usize>(
        &self,
        s: S,
        x: [usize; 4],
        y: usize,
        get: impl Fn([usize; 4], usize) -> [F<S>; N],
    ) -> [F<S>; N] {
        match self {
            Self::Linear(h, v) => sample(s, x.map(|i| h[i]), v[y], get),
            Self::Cubic(h, v) => cubic(s, x.map(|i| h[i]), v[y], get),
        }
    }
}

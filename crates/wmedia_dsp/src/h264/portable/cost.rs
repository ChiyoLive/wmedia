use super::*;
pub(in crate::h264) fn intra8_satd(src: &Pixels8, top: [u8; 8], left: [u8; 8], dc: u8) -> [u32; 3] {
    [
        satd8(src, &[top; 8]),
        satd8(src, &left.map(|p| [p; 8])),
        satd8(src, &[[dc; 8]; 8]),
    ]
}

pub(in crate::h264) fn cost_mb(a: &Luma16, b: &Luma16) -> [u32; 4] {
    let mut costs = [0; 4];
    for y in (0..16).step_by(4) {
        for x in (0..16).step_by(4) {
            costs[y / 8 * 2 + x / 8] += satd(difference(a, b, x, y));
        }
    }
    costs
}

pub(in crate::h264) fn intra_cost(
    src: &Luma16,
    left: &[u8; 16],
    top: &[u8; 16],
    limit: u32,
) -> u32 {
    let mut sum = 0;
    for y in (0..16).step_by(4) {
        let above = if y == 0 { top } else { &src[y - 1] };
        for x in (0..16).step_by(4) {
            let l = |j: usize| {
                i32::from(if x == 0 {
                    left[y + j]
                } else {
                    src[y + j][x - 1]
                })
            };
            let t = |i: usize| i32::from(above[x + i]);
            let dc = ((0..4).map(|k| l(k) + t(k)).sum::<i32>() + 4) >> 3;
            let block: Block = std::array::from_fn(|k| src[y + k / 4][x + k % 4].into());
            sum += super::satd(block.map(|v| v - dc))
                .min(super::satd(std::array::from_fn(|k| block[k] - l(k / 4))))
                .min(super::satd(std::array::from_fn(|k| block[k] - t(k % 4))));
            if sum >= limit {
                return limit;
            }
        }
    }
    sum
}

pub(in crate::h264) fn satd8(a: &Pixels8, b: &Pixels8) -> u32 {
    #[inline]
    fn pass<S: Simd>(mut v: [W<S>; 8]) -> [W<S>; 8] {
        for step in [1, 2, 4] {
            for pair in v.chunks_exact_mut(2 * step) {
                let (lo, hi) = pair.split_at_mut(step);
                for (x, y) in lo.iter_mut().zip(hi) {
                    (*x, *y) = (*x + *y, *x - *y);
                }
            }
        }
        v
    }
    let s = baseline();
    let rows = std::array::from_fn(|i| wide(s, &a[i]) - wide(s, &b[i]));
    let transformed = pass(transform8::transpose(pass(rows)));
    let total = transformed
        .into_iter()
        .fold(W::splat(s, 0), |sum, v| sum + v.abs());
    (total.reduce_sum() as u32 + 2) / 4
}

#[inline]
fn residual_cost<S: Simd>(s: S, a: &Luma16, b: &Luma16, term: impl Fn(W<S>) -> W<S>) -> [i32; 4] {
    std::array::from_fn(|q| {
        let (x, y) = (q % 2 * 8, q / 2 * 8);
        let mut sums = W::splat(s, 0);
        for j in y..y + 8 {
            sums += term(wide(s, &a[j][x..]) - wide(s, &b[j][x..]));
        }
        sums.reduce_sum()
    })
}
pub(in crate::h264) fn sad_mb(a: &Luma16, b: &Luma16) -> [u32; 4] {
    residual_cost(baseline(), a, b, |d| d.abs()).map(|v| v as u32)
}
pub(in crate::h264) fn rms_mb(a: &Luma16, b: &Luma16) -> [u32; 4] {
    residual_cost(baseline(), a, b, |d| d * d).map(|v| (v as u32 * 64).isqrt())
}
pub(in crate::h264) fn add_dc(a: &Luma16, b: &Luma16, mut cost: [u32; 4]) -> [u32; 4] {
    for (v, dc) in cost.iter_mut().zip(residual_cost(baseline(), a, b, |d| d)) {
        *v += dc.unsigned_abs() / 4;
    }
    cost
}
pub(in crate::h264) fn quadrant_means(src: &Luma16) -> Luma16 {
    let s = baseline();
    let mut flat = [[0; 16]; 16];
    for (rows, dst) in src
        .as_chunks::<8>()
        .0
        .iter()
        .zip(flat.as_chunks_mut::<8>().0)
    {
        for x in [0, 8] {
            let sum = rows
                .iter()
                .fold(W::splat(s, 0), |v, r| v + wide(s, &r[x..]));
            let mean = ((sum.reduce_sum() + 32) / 64) as u8;
            for row in dst.iter_mut() {
                row[x..x + 8].fill(mean);
            }
        }
    }
    flat
}

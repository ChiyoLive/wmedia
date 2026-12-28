use super::*;

// Each lane follows the same position within one of the four quadrants.
pub(in crate::h264) fn gradient_products(
    src: &Luma16,
    pred: &Luma16,
    sparse: bool,
) -> [[i32; 5]; 4] {
    let s = baseline();
    let at = |p: &Luma16, x: usize, y: usize| {
        V::from_fn(s, |q| i32::from(p[y + q / 2 * 8][x + q % 2 * 8]))
    };
    let sum = |x, y| at(src, x, y) + at(pred, x, y);
    let mut sums = [V::splat(s, 0); 5];
    for y in 1..7 {
        for x in 1..7 {
            if sparse && (x ^ y) & 1 != 0 {
                continue;
            }
            // The average gradient rounds towards zero, also for negative odd sums.
            let a = sum(x + 1, y) - sum(x - 1, y);
            let b = sum(x, y + 1) - sum(x, y - 1);
            let a = (a - (a >> 31)) >> 1;
            let b = (b - (b >> 31)) >> 1;
            let d = at(src, x, y) - at(pred, x, y);
            for (v, add) in sums.iter_mut().zip([a * a, a * b, b * b, a * d, b * d]) {
                *v += add;
            }
        }
    }
    let sums = sums.map(|v| v.to_array());
    std::array::from_fn(|q| sums.map(|row| row[q]))
}

// Normal equations with unscaled central differences.
pub(in crate::h264) fn gradient(src: Plane8<'_>, r: Window<'_>) -> [i32; 5] {
    let s = baseline();
    let mut sums = [V::splat(s, 0); 5];
    let stride = r.plane.stride;
    let load = |k: usize| pixels(s, &r.plane.data[k..]);
    for j in 0..16 {
        for i in (0..16).step_by(4) {
            let k = r.offset(i, j);
            let x = load(k + 1) - load(k - 1);
            let y = load(k + stride) - load(k - stride);
            let d = pixels(s, &src.data[j * src.stride + i..]) - load(k);
            for (v, add) in sums.iter_mut().zip([x * x, x * y, y * y, x * d, y * d]) {
                *v += add;
            }
        }
    }
    sums.map(|v| v.reduce_sum())
}

// n <= 256. Both products fit u32, but not necessarily i32.
fn variance_numerator<'a>(rows: impl Iterator<Item = &'a [u8]>, n: u32) -> u32 {
    let s = baseline();
    let mut sum = V::splat(s, 0);
    let mut squares = sum;
    let (mut tail, mut squared) = (0, 0);
    for row in rows {
        let (groups, rest) = row.as_chunks::<4>();
        for group in groups {
            let v = pixels(s, group);
            sum += v;
            squares += v * v;
        }
        for &v in rest {
            tail += u32::from(v);
            squared += u32::from(v).pow(2);
        }
    }
    let total = sum.reduce_sum() as u32 + tail;
    (squares.reduce_sum() as u32 + squared) * n - total * total
}

pub(in crate::h264) fn variance(p: Plane8<'_>) -> u32 {
    let n = (p.width * p.height) as u32;
    variance_numerator(p.data.chunks(p.stride).map(|row| &row[..p.width]), n) / (n * n)
}

pub(in crate::h264) fn luma8_variance(src: &Luma16, q: usize) -> u32 {
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    variance_numerator(src[y..y + 8].iter().map(|row| &row[x..x + 8]), 64)
}

pub(in crate::h264) fn quadrant_variance(p: Plane8<'_>) -> [u32; 4] {
    std::array::from_fn(|q| {
        let (x, y) = (q % 2 * 8, q / 2 * 8);
        let w = p.width.saturating_sub(x).min(8);
        let h = p.height.saturating_sub(y).min(8);
        let n = (w * h) as u32;
        if n == 0 {
            return 0;
        }
        let rows = (y..y + h).map(|j| &p.data[j * p.stride + x..][..w]);
        let numerator = variance_numerator(rows, n);
        if n == 64 {
            numerator
        } else {
            ((u64::from(numerator) << 12) / u64::from(n * n)) as u32
        }
    })
}

pub(in crate::h264) fn quadrant_moments(a: Plane8<'_>, b: Plane8<'_>) -> [[u32; 5]; 4] {
    let s = baseline();
    std::array::from_fn(|q| {
        let (x, y) = (q % 2 * 8, q / 2 * 8);
        let mut sums = [V::splat(s, 0); 5];
        let mut tail = [0; 5];
        let end = (x + 8).min(a.width);
        for j in y..(y + 8).min(a.height) {
            let mut i = x;
            while i + 4 <= end {
                let u = pixels(s, &a.data[j * a.stride + i..]);
                let v = pixels(s, &b.data[j * b.stride + i..]);
                for (sum, d) in sums.iter_mut().zip([u, v, u * u, v * v, (u - v) * (u - v)]) {
                    *sum += d;
                }
                i += 4;
            }
            for i in i..end {
                let u = u32::from(a.data[j * a.stride + i]);
                let v = u32::from(b.data[j * b.stride + i]);
                for (sum, d) in tail
                    .iter_mut()
                    .zip([u, v, u * u, v * v, u.abs_diff(v).pow(2)])
                {
                    *sum += d;
                }
            }
        }
        std::array::from_fn(|i| sums[i].reduce_sum() as u32 + tail[i])
    })
}

pub(in crate::h264) fn block_error<const N: usize>(
    a: Plane8<'_>,
    b: Plane8<'_>,
    mut dst: Option<(&mut [u8], usize)>,
    limit: u32,
) -> u32 {
    let s = baseline();
    let mut sum = W::splat(s, 0);
    for j in 0..N {
        let x = &a.data[j * a.stride..][..N];
        let y = &b.data[j * b.stride..][..N];
        for i in (0..N).step_by(8) {
            let d = wide(s, &x[i..]) - wide(s, &y[i..]);
            sum += d * d;
        }
        if j == 1 && sum.reduce_sum() as u32 > limit {
            return sum.reduce_sum() as u32;
        }
        if let Some((data, stride)) = &mut dst {
            data[j * *stride..][..N].copy_from_slice(y);
        }
    }
    sum.reduce_sum() as u32
}

/// Subtract a block prediction and sum the absolute pair sums and
/// differences on rows 1, 5, 9 and 13. Swapping both pixels of each
/// pair on a big-endian target leaves both totals unchanged.
#[inline]
pub fn residual_pairs(src: &Luma16, pred: &Luma16) -> [i32; 2] {
    let s = baseline();
    let mut sums = [H::splat(s, 0); 2];
    for y in [1, 5, 9, 13] {
        let words = |v: &Luma16| Bytes::load_array(s, v[y]).bitcast::<u16x8<_>>();
        let (x, y) = (words(src), words(pred));
        let lo = (x & 255).bitcast::<H<_>>() - (y & 255).bitcast::<H<_>>();
        let hi = (x >> 8).bitcast::<H<_>>() - (y >> 8).bitcast::<H<_>>();
        sums[0] += (lo + hi).abs();
        sums[1] += (lo - hi).abs();
    }
    // Even all 32 pairs at full scale sum to 16,320.
    sums.map(|v| i32::from(v.reduce_sum()))
}

/// Largest absolute step between adjacent luma samples, horizontally
/// or vertically. Only compare neighbours inside the macroblock.
#[inline]
pub fn edge_strength(src: &Luma16) -> u8 {
    let s = baseline();
    let mut prev = Bytes::load_array(s, src[0]);
    let mut worst = Bytes::splat(s, 0);
    for row in src {
        let x = Bytes::load_array(s, *row);
        let left = Bytes::splat(s, row[0]).slide::<15>(x);
        let diff = |p| x.max(p) - x.min(p);
        worst = worst.max(diff(prev)).max(diff(left));
        prev = x;
    }
    worst.reduce_max()
}

//! Costs and sampling shared by display-order analysis and chroma search.
use super::*;

/// Sum absolute differences of equally long contiguous pixel runs.
/// Each run may contain up to 8,192 pixels. The encoder uses a 4×4
/// preview block, a 28-pixel row, an 8×8 chroma block or a 32×18 grid.
#[inline(always)]
pub fn packed_sad(a: &[u8], b: &[u8]) -> u32 {
    use fearless_simd::{i16x32, u8x64, u16x32};
    assert!(a.len() == b.len() && a.len() <= 8192);
    let s = baseline();
    let (a, left) = a.as_chunks::<64>();
    let (b, right) = b.as_chunks::<64>();
    let load = |x| u8x64::load_array(s, x);
    let mut sum = if let ([x], [y]) = (a, b) {
        // A chroma block needs one reduction and no running sum.
        let (x, y) = (load(*x), load(*y));
        let (lo, hi) = (x.max(y) - x.min(y)).widen();
        let (p, q) = (lo + hi).widen();
        (p + q).reduce_sum()
    } else {
        // Keep two independent sums for the preview grid. Differences
        // are signed and stay within ±255. Once folded, each lane holds
        // at most 128 * 2 * 255 before the final widening.
        let (mut lo, mut hi) = (u16x32::splat(s, 0), u16x32::splat(s, 0));
        for (&x, &y) in a.iter().zip(b) {
            let (xl, xh) = load(x).widen();
            let (yl, yh) = load(y).widen();
            let delta = |a: u16x32<_>, b: u16x32<_>| {
                (a.bitcast::<i16x32<_>>() - b.bitcast::<i16x32<_>>())
                    .abs()
                    .bitcast::<u16x32<_>>()
            };
            lo += delta(xl, yl);
            hi += delta(xh, yh);
        }
        (lo + hi).to_array().into_iter().map(u32::from).sum::<u32>()
    };
    let (a, left) = left.as_chunks::<16>();
    let (b, right) = right.as_chunks::<16>();
    for (&x, &y) in a.iter().zip(b) {
        // Keep a single preview block in byte lanes until the reduction.
        let (x, y) = (Bytes::load_array(s, x), Bytes::load_array(s, y));
        sum += (x.max(y) - x.min(y))
            .to_array()
            .into_iter()
            .map(u32::from)
            .sum::<u32>();
    }
    for (&x, &y) in left.iter().zip(right) {
        sum += u32::from(x.abs_diff(y));
    }
    sum
}

/// Sum absolute differences between two 16-bin preview histograms.
pub fn histogram_sad(a: &[u16; 16], b: &[u16; 16]) -> u32 {
    let s = baseline();
    let mut sum = 0;
    for i in [0, 8] {
        let (x, y) = (
            u16x8::from_slice(s, &a[i..][..8]),
            u16x8::from_slice(s, &b[i..][..8]),
        );
        sum += (x.max(y) - x.min(y))
            .to_array()
            .into_iter()
            .map(u32::from)
            .sum::<u32>();
    }
    sum
}

/// Average the two middle pixels of each four-pixel cell in both rows.
/// The caller supplies at least four pixels per output cell and handles
/// partial cells at the visible edge. Halfway values round up.
pub fn preview_row(dst: &mut [u8], a: &[u8], b: &[u8]) {
    let len = dst.len();
    assert!(a.len() / 4 >= len && b.len() / 4 >= len);
    let s = baseline();
    let (groups, tail) = dst.as_chunks_mut::<16>();
    let pairs = |row: &[u8; 64], at| {
        // Each word contains one cell. The middle two bytes change
        // places on big-endian hosts, which preserves their sum.
        let middle = |i| {
            let p: fearless_simd::u32x4<_> = Bytes::from_slice(s, &row[i..][..16]).bitcast();
            (p >> 8) & 65535
        };
        let values = middle(at).narrow(middle(at + 16));
        (values >> 8) + (values & 255)
    };
    for ((g, a), b) in groups
        .iter_mut()
        .zip(a.as_chunks::<64>().0)
        .zip(b.as_chunks::<64>().0)
    {
        let avg = |i| (pairs(a, i) + pairs(b, i) + 2) >> 2;
        avg(0).narrow(avg(32)).store_slice(g);
    }
    let start = groups.len() * 64;
    for (i, x) in tail.iter_mut().enumerate() {
        let at = start + 4 * i + 1;
        let pair = |r: &[u8]| u16::from(r[at]) + u16::from(r[at + 1]);
        *x = ((pair(a) + pair(b) + 2) >> 2) as u8;
    }
}

/// Sums of x, y, x², y² and xy on equally sized luma previews.
/// Inputs contain complete groups of four. Limit the sample count so
/// even a full-scale sum of squares fits in a signed 32-bit lane.
pub fn preview_moments(a: &[u8], b: &[u8]) -> [i64; 5] {
    assert!(a.len() == b.len() && a.len().is_multiple_of(4));
    assert!(a.len() <= i32::MAX as usize / (255 * 255));
    let s = baseline();
    let mut sums = [V::splat(s, 0); 5];
    for (x, y) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        let (x, y) = (pixels(s, x), pixels(s, y));
        for (sum, term) in sums.iter_mut().zip([x, y, x * x, y * y, x * y]) {
            *sum += term;
        }
    }
    sums.map(|v| i64::from(v.reduce_sum()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_widen_before_summing() {
        let ramp: [u8; 577] = std::array::from_fn(|i| (i % 16) as u8);
        for n in 0..=576 {
            let k = (n % 16) as u32;
            let sum = (n / 16) as u32 * 120 + k * (k + 1) / 2;
            assert_eq!(packed_sad(&ramp[1..=n], &[0; 576][..n]), sum);
            assert_eq!(
                packed_sad(&[255; 576][..n], &ramp[1..=n]),
                255 * n as u32 - sum
            );
        }
        assert_eq!(packed_sad(&[0; 8192], &[255; 8192]), 8192 * 255);
        assert_eq!(histogram_sad(&[0; 16], &[u16::MAX; 16]), 16 * 65535);
        assert_eq!(histogram_sad(&[9; 16], &[7; 16]), 32);
    }

    #[test]
    fn previews_round_and_ignore_the_outside_columns() {
        let a = [255, 1, 2, 255, 0, 4, 4, 0, 0, 255, 255, 0, 41, 1, 0, 42].repeat(9);
        let b = [0, 0, 3, 0, 255, 3, 2, 255, 0, 255, 255, 0, 0, 0, 0, 0].repeat(9);
        let expected = [2, 3, 255, 0].repeat(9);
        for n in 0..=36 {
            let mut dst = [111; 38];
            preview_row(&mut dst[1..][..n], &a[..4 * n], &b);
            assert_eq!(&dst[1..][..n], &expected[..n]);
            assert_eq!((dst[0], dst[n + 1]), (111, 111));
        }
        let ramp: [u8; 4 * 35] = std::array::from_fn(|i| i as u8);
        let mut out = [0; 35];
        preview_row(&mut out, &ramp, &ramp);
        assert_eq!(out, std::array::from_fn(|i| (4 * i + 2) as u8));
    }

    #[test]
    fn preview_products_cover_both_extremes_and_preserve_order() {
        assert_eq!(preview_moments(&[], &[]), [0; 5]);
        assert_eq!(
            preview_moments(&[1, 2, 3, 4], &[4, 3, 2, 1]),
            [10, 10, 30, 30, 20]
        );
        let mut a = [0; 576];
        let mut b = [0; 576];
        a[256] = 19;
        b[256] = 12;
        b[575] = 3;
        assert_eq!(preview_moments(&a, &b), [19, 15, 361, 153, 228]);
        let n = 576;
        assert_eq!(
            preview_moments(&[255; 576], &[255; 576]),
            [n * 255, n * 255, n * 65025, n * 65025, n * 65025]
        );
    }
}

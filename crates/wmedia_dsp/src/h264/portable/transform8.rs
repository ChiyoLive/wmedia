//! High profile 8×8 transform. Rounding is defined after each axis.
use super::*;

pub(in crate::h264) fn forward8(src: &Luma16, pred: &Luma16, q: usize) -> [i32; 64] {
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    let s = baseline();
    let rows = std::array::from_fn(|j| wide(s, &src[y + j][x..]) - wide(s, &pred[y + j][x..]));
    flatten(passes(rows, forward))
}

pub(in crate::h264) fn forward_block(block: [i32; 64]) -> [i32; 64] {
    flatten(passes(rows(baseline(), block), forward))
}

/// Transform dequantized 8-bit High profile coefficients. Add 32 and
/// shift right by six before adding the residual to the prediction.
#[inline]
pub fn inverse8(scaled: [i32; 64]) -> [i32; 64] {
    flatten(inverse_rows(rows(baseline(), scaled)))
}

pub(in crate::h264) fn inverse8_add(pred: &mut Luma16, q: usize, scaled: &[i32; 64]) {
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    let s = baseline();
    for (row, v) in pred[y..].iter_mut().zip(inverse_rows(rows(s, *scaled))) {
        let pixels = &mut row[x..x + 8];
        let out = (wide(s, pixels) + ((v + 32) >> 6)).clamp(0, 255);
        pixels.copy_from_slice(&out.to_array().map(|n| n as u8));
    }
}

#[inline]
fn rows<S: Simd>(s: S, block: [i32; 64]) -> [W<S>; 8] {
    std::array::from_fn(|y| W::from_slice(s, &block[8 * y..][..8]))
}

#[inline]
fn flatten<S: Simd>(rows: [W<S>; 8]) -> [i32; 64] {
    let mut block = [0; 64];
    for (dst, v) in block.as_chunks_mut::<8>().0.iter_mut().zip(rows) {
        v.store_slice(dst);
    }
    block
}

#[inline(always)]
pub(super) fn transpose<S: Simd>(v: [W<S>; 8]) -> [W<S>; 8] {
    // Interleave at distances 4, 2 and 1. Each stage doubles the
    // number of adjacent elements already in column order.
    let [a, b, c, d, e, f, g, h] = v;
    let (a, e) = a.interleave(e);
    let (b, f) = b.interleave(f);
    let (c, g) = c.interleave(g);
    let (d, h) = d.interleave(h);
    let (a, c) = a.interleave(c);
    let (b, d) = b.interleave(d);
    let (e, g) = e.interleave(g);
    let (f, h) = f.interleave(h);
    let (a, b) = a.interleave(b);
    let (c, d) = c.interleave(d);
    let (e, f) = e.interleave(f);
    let (g, h) = g.interleave(h);
    [a, b, c, d, e, f, g, h]
}

#[inline(always)]
pub(super) fn inverse_rows<S: Simd>(rows: [W<S>; 8]) -> [W<S>; 8] {
    passes(rows, inverse)
}

#[inline(always)]
fn passes<S: Simd>(rows: [W<S>; 8], pass: impl Fn([W<S>; 8]) -> [W<S>; 8]) -> [W<S>; 8] {
    // Run all rows in parallel, then all columns. The signed shifts
    // make changing the order observable.
    pass(transpose(pass(transpose(rows))))
}

#[inline]
fn forward<S: Simd>([a, b, c, d, e, f, g, h]: [W<S>; 8]) -> [W<S>; 8] {
    let (s, t, u, v) = (a + h, b + g, c + f, d + e);
    let (p, q, r, l) = (s + v, t + u, s - v, t - u);
    let (a, b, c, d) = (a - h, b - g, c - f, d - e);
    let m = b + c + a + (a >> 1);
    let n = a - d - c - (c >> 1);
    let o = a + d - b - (b >> 1);
    let k = b - c + d + (d >> 1);
    [
        p + q,
        m + (k >> 2),
        r + (l >> 1),
        n + (o >> 2),
        p - q,
        o - (n >> 2),
        (r >> 1) - l,
        (m >> 2) - k,
    ]
}

#[inline(always)]
fn inverse<S: Simd>([a, b, c, d, e, f, g, h]: [W<S>; 8]) -> [W<S>; 8] {
    let (s, t, u, v) = (a + e, a - e, (c >> 1) - g, c + (g >> 1));
    let (p, q, r, l) = (s + v, t + u, t - u, s - v);
    let m = -d + f - h - (h >> 1);
    let n = b + h - d - (d >> 1);
    let o = -b + h + f + (f >> 1);
    let k = d + f + b + (b >> 1);
    let (i, j, x, y) = (m + (k >> 2), n + (o >> 2), (n >> 2) - o, k - (m >> 2));
    [p + y, q + x, r + j, l + i, l - i, r - j, q - x, p - y]
}

/// Apply a constant residual after a DC-only inverse transform in
/// one of the four raster-order 8×8 quadrants.
#[inline]
pub fn add_dc8(pred: &mut Luma16, q: usize, delta: i32) {
    assert!(q < 4);
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    let s = baseline();
    let d = delta.clamp(-255, 255) as i16;
    for row in &mut pred[y..y + 8] {
        let p = &mut row[x..x + 8];
        let v = (load::<_, 8>(s, p) + d).clamp(0, 255);
        p.copy_from_slice(&pack(v).as_slice()[..8]);
    }
}

#[test]
fn inverse_add_matches_portable_for_signed_rounding_and_clipping() {
    let dsp = crate::h264::DspFns::detect();
    let original = std::array::from_fn(|y| std::array::from_fn(|x| (16 * y + x) as u8));
    let mut untouched = original;
    assert_eq!(dsp.add_inverse_8x8(&mut untouched, 4, &[512; 64]), None);
    assert_eq!(untouched, original);
    let mut seed = 271u32;
    for q in 0..4 {
        let check = |block: [i32; 64]| {
            let (mut expected, mut actual) = (original, original);
            inverse8_add(&mut expected, q, &block);
            dsp.add_inverse_8x8(&mut actual, q, &block).unwrap();
            assert_eq!(actual, expected);
        };
        for i in 0..64 {
            for v in [-32769, -33, -32, 31, 32, 32768] {
                let mut impulse = [0; 64];
                impulse[i] = v;
                check(impulse);
            }
        }
        for shift in [13, 20, 26] {
            for _ in 0..256 {
                check(std::array::from_fn(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (seed as i32) >> shift
                }));
            }
        }
    }
}

#[test]
fn quadrant_transform_matches_portable_for_extremes_and_signed_residuals() {
    use crate::h264::DspFns;
    let dsp = DspFns::detect();
    let flat = [[0; 16]; 16];
    assert_eq!(dsp.forward_quadrant_8x8(&flat, &flat, 4), None);
    for q in 0..4 {
        let mut dc = [0; 64];
        dc[0] = -255 * 64;
        assert_eq!(
            dsp.forward_quadrant_8x8(&flat, &[[255; 16]; 16], q),
            Some(dc)
        );
        for i in 0..64 {
            let mut impulse = flat;
            impulse[q / 2 * 8 + i / 8][q % 2 * 8 + i % 8] = 255;
            for (a, b) in [(&impulse, &flat), (&flat, &impulse)] {
                assert_eq!(dsp.forward_quadrant_8x8(a, b, q), Some(forward8(a, b, q)));
            }
        }
    }
    let mut seed = 389u32;
    let mut image = || -> Luma16 {
        std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
        })
    };
    for _ in 0..128 {
        let (src, pred) = (image(), image());
        for q in 0..4 {
            assert_eq!(
                dsp.forward_quadrant_8x8(&src, &pred, q),
                Some(forward8(&src, &pred, q))
            );
        }
    }
}

#[test]
fn signed_shifts_round_after_each_axis() {
    // Frozen against the pre-migration transforms. Swapping pass order
    // changes both results even though the input is a square.
    let input = std::array::from_fn(|i| (i * 97 % 511) as i32 - 255);
    assert_eq!(
        forward_block(input),
        [
            -129, -1880, -257, -1515, -511, -2200, 507, 787, -195, -288, -1598, 575, -1278, -144,
            1596, -480, -256, -576, 127, 1150, 255, -288, -256, -959, -507, 576, -1149, -1150, 383,
            288, 64, 959, -511, -384, 255, 767, 511, -192, -511, -639, -456, -144, -1884, 288, 447,
            -72, 256, -239, 511, -768, -257, 1534, -511, -384, 511, -1278, -3024, -480, -4472, 958,
            2938, -240, -958, -799
        ]
    );
    assert_eq!(
        inverse8(input),
        [
            -374, -828, 215, -1211, -721, -2861, -52, 272, -235, -957, -687, 1338, -1373, 371,
            1371, -459, -231, -590, 667, 430, 339, -327, -95, -610, -103, 364, -1380, -624, -505,
            -117, 49, 752, -743, -288, 426, 352, 819, -27, -579, -584, 43, -172, -1377, -68, -619,
            -27, 371, 380, 835, -1065, 1957, 876, -1075, -729, 1289, -787, -1808, -2272, -5709,
            1811, 727, 949, -306, -748
        ]
    );
}

#[test]
fn transposed_passes_preserve_axis_order_and_signed_rounding() {
    fn check<S: Simd>(s: S, pass: fn([W<S>; 8]) -> [W<S>; 8]) {
        // Feed just one row or column to the same butterfly. No transpose.
        let line = |a: [i32; 8]| pass(a.map(|v| W::splat(s, v))).map(|v| v.to_array()[0]);
        for k in 0..64 {
            let mut src = std::array::from_fn(|i| (i * 97 % 511) as i32 - 255);
            src[k] = if k % 2 == 0 { -255 } else { 255 };
            let actual = flatten(passes(rows(s, src), pass));
            for row in src.as_chunks_mut::<8>().0 {
                *row = line(*row);
            }
            for x in 0..8 {
                let col = line(std::array::from_fn(|i| src[i * 8 + x]));
                for y in 0..8 {
                    assert_eq!(actual[y * 8 + x], col[y]);
                }
            }
        }
    }
    check(baseline(), forward);
    check(baseline(), inverse);
}

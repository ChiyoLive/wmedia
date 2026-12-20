//! High profile 8×8 transform. Rounding is defined after each axis.
use super::Luma16;

pub(super) fn forward8(src: &Luma16, pred: &Luma16, q: usize) -> [i32; 64] {
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    let residual = std::array::from_fn(|i| {
        let (x, y) = (x + i % 8, y + i / 8);
        i32::from(src[y][x]) - i32::from(pred[y][x])
    });
    forward_block(residual)
}

pub(super) fn forward_block(block: [i32; 64]) -> [i32; 64] {
    transform(block, forward)
}

/// Transform dequantized 8-bit High profile coefficients. Add 32 and
/// shift right by six before adding the residual to the prediction.
#[inline]
pub fn inverse8(scaled: [i32; 64]) -> [i32; 64] {
    transform(scaled, inverse)
}

pub(super) fn inverse8_add(pred: &mut Luma16, q: usize, scaled: &[i32; 64]) {
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    for (i, v) in inverse8(*scaled).into_iter().enumerate() {
        let pixel = &mut pred[y + i / 8][x + i % 8];
        *pixel = (i32::from(*pixel) + ((v + 32) >> 6)).clamp(0, 255) as u8;
    }
}

#[inline]
fn forward([a, b, c, d, e, f, g, h]: [i32; 8]) -> [i32; 8] {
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

#[inline]
fn inverse([a, b, c, d, e, f, g, h]: [i32; 8]) -> [i32; 8] {
    let (s, t, u, v) = (a + e, a - e, (c >> 1) - g, c + (g >> 1));
    let (p, q, r, l) = (s + v, t + u, t - u, s - v);
    let m = -d + f - h - (h >> 1);
    let n = b + h - d - (d >> 1);
    let o = -b + h + f + (f >> 1);
    let k = d + f + b + (b >> 1);
    let (i, j, x, y) = (m + (k >> 2), n + (o >> 2), (n >> 2) - o, k - (m >> 2));
    [p + y, q + x, r + j, l + i, l - i, r - j, q - x, p - y]
}

#[inline]
fn transform(mut block: [i32; 64], pass: fn([i32; 8]) -> [i32; 8]) -> [i32; 64] {
    // Transpose on output so both passes read contiguous rows. Keep
    // horizontal first because the signed shifts round between passes.
    let mut columns = [0; 64];
    for y in 0..8 {
        let row = pass(std::array::from_fn(|x| block[8 * y + x]));
        for x in 0..8 {
            columns[8 * x + y] = row[x];
        }
    }
    for x in 0..8 {
        let col = pass(std::array::from_fn(|y| columns[8 * x + y]));
        for y in 0..8 {
            block[8 * y + x] = col[y];
        }
    }
    block
}

#[test]
fn inverse_add_matches_scalar_for_signed_rounding_and_clipping() {
    let dsp = super::DspFns::detect();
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
fn quadrant_transform_matches_scalar_for_extremes_and_signed_residuals() {
    use super::DspFns;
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
fn transposed_passes_preserve_axis_order_and_signed_rounding() {
    for pass in [forward, inverse] {
        for k in 0..64 {
            let mut src = std::array::from_fn(|i| (i * 97 % 511) as i32 - 255);
            src[k] = if k % 2 == 0 { -255 } else { 255 };
            let actual = transform(src, pass);
            for row in src.as_chunks_mut::<8>().0 {
                *row = pass(*row);
            }
            for x in 0..8 {
                let col = pass(std::array::from_fn(|i| src[i * 8 + x]));
                for y in 0..8 {
                    assert_eq!(actual[y * 8 + x], col[y]);
                }
            }
        }
    }
}

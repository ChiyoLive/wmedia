//! H.264 motion, transform and filtering kernels.

mod blocks;
mod motion;
mod transform8;
pub use blocks::{BlockFns, filters};
pub use motion::{Chroma8, DspFns, Luma16, Plane8, Quant4, Sampling};
pub use transform8::inverse8;

/// Transform block in row-major order.
pub type Block = [i32; 16];

#[inline]
fn separable(mut b: Block, f: fn([i32; 4]) -> [i32; 4]) -> Block {
    for y in 0..4 {
        let i = 4 * y;
        let row = f([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        b[i..i + 4].copy_from_slice(&row);
    }
    for x in 0..4 {
        [b[x], b[x + 4], b[x + 8], b[x + 12]] = f([b[x], b[x + 4], b[x + 8], b[x + 12]]);
    }
    b
}

/// Sum of absolute 4×4 Hadamard coefficients, normalized by two.
#[inline]
pub fn satd(residual: Block) -> u32 {
    let transformed = separable(residual, |[a, b, c, d]| {
        let (s, t, u, v) = (a + b, c + d, a - b, c - d);
        [s + t, u + v, s - t, u - v]
    });
    transformed.iter().map(|v| v.unsigned_abs()).sum::<u32>() / 2
}

#[test]
fn satd_flat_and_impulse() {
    assert_eq!(satd([3; 16]), 24);
    let mut b = [0; 16];
    b[7] = -7;
    assert_eq!(satd(b), 56);
}

/// Forward core transform for 8-bit pixel differences in -255..=255.
#[inline]
pub fn forward(b: Block) -> Block {
    separable(b, |[a, b, c, d]| {
        let (s, t, u, v) = (a + d, b + c, b - c, a - d);
        [s + t, 2 * v + u, s - t, v - 2 * u]
    })
}

/// Reconstruct residuals from scaled coefficients per H.264 §8.5.
/// Input is restricted to valid dequantized 8-bit residual blocks.
#[inline]
pub fn inverse(b: Block) -> Block {
    inverse_unrounded(b).map(|v| (v + 32) >> 6)
}

/// 4×4 inverse before the final rounding shift, in 1/64 residual units.
/// The input restrictions are the same as for [`inverse`].
#[inline]
pub fn inverse_unrounded(b: Block) -> Block {
    separable(b, |[a, b, c, d]| {
        let (s, t, u, v) = (a + c, a - c, (b >> 1) - d, b + (d >> 1));
        [s + v, t + u, t - u, s - v]
    })
}

/// Unnormalized 2×2 chroma DC Hadamard, in raster order.
#[inline]
pub fn hadamard([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d]
}

/// Luma interpolation at a quarter-pel phase (both components in 0..4).
/// The callback reads edge-extended samples relative to the integer anchor.
/// H.264 §8.4.2.2.1 requires unrounded first-pass values at the centre.
#[inline]
pub fn luma_qpel(dx: u8, dy: u8, sample: impl Fn(i32, i32) -> u8) -> i32 {
    fn six(f: impl Fn(i32) -> i32) -> i32 {
        f(-2) + f(3) - 5 * (f(-1) + f(2)) + 20 * (f(0) + f(1))
    }
    let p = |x, y| i32::from(sample(x, y));
    let raw = |y| six(|x| p(x, y));
    let h = |y| ((raw(y) + 16) >> 5).clamp(0, 255);
    let v = |x| ((six(|y| p(x, y)) + 16) >> 5).clamp(0, 255);
    let mid = || ((six(raw) + 512) >> 10).clamp(0, 255);
    let avg = |a, b| (a + b + 1) >> 1;
    let (x, y) = (i32::from(dx == 3), i32::from(dy == 3));
    match (dx, dy) {
        (0, 0) => p(0, 0),
        (2, 0) => h(0),
        (0, 2) => v(0),
        (2, 2) => mid(),
        (_, 0) => avg(h(0), p(x, 0)),
        (0, _) => avg(v(0), p(0, y)),
        (2, _) => avg(mid(), h(y)),
        (_, 2) => avg(mid(), v(x)),
        _ => avg(h(y), v(x)),
    }
}

/// Bilinear 4:2:0 prediction at an eighth-sample phase. Input is in raster order.
#[inline]
pub fn chroma_eighth([a, b, c, d]: [u8; 4], dx: u8, dy: u8) -> i32 {
    let (x, y) = (i32::from(dx), i32::from(dy));
    let top = (8 - x) * i32::from(a) + x * i32::from(b);
    let bottom = (8 - x) * i32::from(c) + x * i32::from(d);
    ((8 - y) * top + y * bottom + 32) >> 6
}

#[test]
fn fractional_ramp_and_clipping() {
    for y in 0..4 {
        for x in 0..4 {
            assert_eq!(
                luma_qpel(x, y, |i, j| (100 + 8 * i + 12 * j) as u8),
                100 + 2 * i32::from(x) + 3 * i32::from(y)
            );
        }
    }
    assert_eq!(
        luma_qpel(2, 0, |i, _| if i == 0 || i == 1 { 255 } else { 0 }),
        255
    );
    assert_eq!(chroma_eighth([16, 24, 32, 40], 7, 1), 25);
}

// H.264 §8.7, Tables 8-14/15, indexed from the first nonzero alpha.
const LIMITS: [[i32; 36]; 5] = [
    [
        4, 4, 5, 6, 7, 8, 9, 10, 12, 13, 15, 17, 20, 22, 25, 28, 32, 36, 40, 45, 50, 56, 63, 71,
        80, 90, 101, 113, 127, 144, 162, 182, 203, 226, 255, 255,
    ],
    [
        2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14,
        14, 15, 15, 16, 16, 17, 17, 18, 18,
    ],
    [
        0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 6, 6,
        7, 8, 9, 10, 11, 13,
    ],
    [
        0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 5, 5, 6, 7, 8, 8,
        10, 11, 12, 13, 15, 17,
    ],
    [
        0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 6, 6, 7, 8, 9, 10, 11,
        13, 14, 16, 18, 20, 23, 25,
    ],
];

/// Filter a single progressive edge line [p3, p2, p1, p0, q0, q1, q2, q3].
/// Zero slice offsets. QP outside 16..=51 or strength outside 1..=4 is a no-op.
#[inline]
pub fn deblock(line: &mut [u8; 8], qp: u8, strength: u8, chroma: bool) {
    filter_line(line, [qp; 2], strength, chroma);
}

// Alpha and beta for indexA and indexB, both from 16 to 51.
#[inline]
fn thresholds(at: [u8; 2]) -> [i32; 2] {
    [0, 1].map(|i| LIMITS[i][usize::from(at[i] - 16)])
}

#[inline]
fn filter_line(line: &mut [u8; 8], at: [u8; 2], strength: u8, chroma: bool) {
    if at.iter().any(|i| !(16..=51).contains(i)) || !(1..=4).contains(&strength) {
        return;
    }
    let [alpha, beta] = thresholds(at);
    let [p3, p2, p1, p, q, q1, q2, q3] = line.map(i32::from);
    if (p - q).abs() >= alpha || (p - p1).abs() >= beta || (q - q1).abs() >= beta {
        return;
    }
    let ap = !chroma && (p2 - p).abs() < beta;
    let aq = !chroma && (q2 - q).abs() < beta;
    if strength == 4 {
        let close = (p - q).abs() < (alpha >> 2) + 2;
        if ap && close {
            line[3] = ((p2 + 2 * p1 + 2 * p + 2 * q + q1 + 4) >> 3) as u8;
            line[2] = ((p2 + p1 + p + q + 2) >> 2) as u8;
            line[1] = ((2 * p3 + 3 * p2 + p1 + p + q + 4) >> 3) as u8;
        } else {
            line[3] = ((2 * p1 + p + q1 + 2) >> 2) as u8;
        }
        if aq && close {
            line[4] = ((q2 + 2 * q1 + 2 * q + 2 * p + p1 + 4) >> 3) as u8;
            line[5] = ((q2 + q1 + q + p + 2) >> 2) as u8;
            line[6] = ((2 * q3 + 3 * q2 + q1 + q + p + 4) >> 3) as u8;
        } else {
            line[4] = ((2 * q1 + q + p1 + 2) >> 2) as u8;
        }
    } else {
        let tc0 = LIMITS[usize::from(strength) + 1][usize::from(at[0] - 16)];
        let tc = tc0 + i32::from(chroma) + i32::from(ap) + i32::from(aq);
        let delta = (((q - p) * 4 + p1 - q1 + 4) >> 3).clamp(-tc, tc);
        line[3] = (p + delta).clamp(0, 255) as u8;
        line[4] = (q - delta).clamp(0, 255) as u8;
        let avg = (p + q + 1) >> 1;
        if ap {
            line[2] = (p1 + (((p2 + avg - 2 * p1) >> 1).clamp(-tc0, tc0))) as u8;
        }
        if aq {
            line[5] = (q1 + (((q2 + avg - 2 * q1) >> 1).clamp(-tc0, tc0))) as u8;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn constant_and_impulse() {
        let dc = forward([3; 16]);
        assert_eq!(dc[0], 48);
        assert_eq!(dc[1..], [0; 15]);
        assert_eq!(inverse(dc.map(|x| 4 * x)), [3; 16]);
        let mut impulse = [0; 16];
        impulse[0] = 1;
        assert_eq!(
            forward(impulse),
            [1, 2, 1, 1, 2, 4, 2, 2, 1, 2, 1, 1, 1, 2, 1, 1]
        );
        assert_eq!(hadamard(hadamard([1, 2, 3, 4])), [4, 8, 12, 16]);
    }
}

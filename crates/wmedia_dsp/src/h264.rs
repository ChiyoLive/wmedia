//! Separable 4×4 integer kernels. Use i32 throughout to preserve intermediate precision.

/// Transform block in row-major order.
pub type Block = [i32; 16];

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

/// Forward core transform for 8-bit pixel differences in -255..=255.
pub fn forward(b: Block) -> Block {
    separable(b, |[a, b, c, d]| {
        let (s, t, u, v) = (a + d, b + c, b - c, a - d);
        [s + t, 2 * v + u, s - t, v - 2 * u]
    })
}

/// Reconstruct residuals from scaled coefficients per H.264 §8.5.
/// Input is restricted to valid dequantized 8-bit residual blocks.
pub fn inverse(b: Block) -> Block {
    separable(b, |[a, b, c, d]| {
        let (s, t, u, v) = (a + c, a - c, (b >> 1) - d, b + (d >> 1));
        [s + v, t + u, t - u, s - v]
    })
    .map(|v| (v + 32) >> 6)
}

/// Unnormalized 2×2 chroma DC Hadamard, in raster order.
pub fn hadamard([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d]
}

/// Filter a single progressive edge line [p3, p2, p1, p0, q0, q1, q2, q3].
/// Zero slice offsets. QP outside 16..=51 or strength outside 1..=4 is a no-op.
pub fn deblock(line: &mut [u8; 8], qp: u8, strength: u8, chroma: bool) {
    // H.264 §8.7, Tables 8-14/15, indexed from the first nonzero alpha.
    const LIMITS: [[i32; 36]; 5] = [
        [
            4, 4, 5, 6, 7, 8, 9, 10, 12, 13, 15, 17, 20, 22, 25, 28, 32, 36, 40, 45, 50, 56, 63,
            71, 80, 90, 101, 113, 127, 144, 162, 182, 203, 226, 255, 255,
        ],
        [
            2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13,
            14, 14, 15, 15, 16, 16, 17, 17, 18, 18,
        ],
        [
            0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 6,
            6, 7, 8, 9, 10, 11, 13,
        ],
        [
            0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 5, 5, 6, 7, 8,
            8, 10, 11, 12, 13, 15, 17,
        ],
        [
            0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 6, 6, 7, 8, 9, 10,
            11, 13, 14, 16, 18, 20, 23, 25,
        ],
    ];
    if !(16..=51).contains(&qp) || !(1..=4).contains(&strength) {
        return;
    }
    let i = usize::from(qp - 16);
    let (alpha, beta) = (LIMITS[0][i], LIMITS[1][i]);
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
        let tc0 = LIMITS[usize::from(strength) + 1][i];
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

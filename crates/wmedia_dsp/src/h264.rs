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

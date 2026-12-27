// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
/// The signal scale between normalized PCM and the CELT float core.
pub(crate) const CELT_SIG_SCALE: f32 = 32_768.0;

/// The smallest `f32` magnitude with no fractional bits: every value at or above it is an
/// integer, and adding it to a smaller one rounds away the fraction.
const INTEGRAL: f32 = 8_388_608.0;

/// Round a finite, representable codec value to the nearest integer, with ties to even.
///
/// `round_ties_even` is a libm call on x86-64's baseline, which lacks `roundss`; adding and
/// subtracting 2^23 rounds the same way, in the default rounding mode, inline.
pub(crate) fn float2int(value: f32) -> i32 {
    let magnitude = value.abs();
    if magnitude < INTEGRAL {
        let rounded = ((magnitude + INTEGRAL) - INTEGRAL) as i32;
        if value.is_sign_negative() {
            -rounded
        } else {
            rounded
        }
    } else {
        // Integral, infinite, or NaN, which `as` saturates or zeroes as `round_ties_even` did.
        value as i32
    }
}

/// `floor(value)` as an integer, saturating like `as`, without `floor`'s libm call on x86-64's
/// baseline.
pub(crate) fn floor_int(value: f32) -> i32 {
    // Truncation, which `as` does inline, is the floor but for negative fractions.
    let truncated = value as i32;
    if (truncated as f32) > value && value.abs() < INTEGRAL {
        truncated - 1
    } else {
        truncated
    }
}

/// A deterministic pseudo-random sequence in [-1, 1), for kernels' tests and benchmarks.
#[cfg(test)]
pub(crate) fn noise(len: usize, seed: u32) -> Vec<f32> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as f32 / (1u32 << 23) as f32 - 1.0
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values around every rounding boundary, the edges of exact representation, and
    /// non-finite ones.
    fn values() -> Vec<f32> {
        let mut values = vec![
            0.0,
            -0.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            f32::MAX,
            f32::MIN,
            f32::MIN_POSITIVE,
            INTEGRAL,
            -INTEGRAL,
            2.0 * INTEGRAL,
            3e9,
            -3e9,
        ];
        for whole in -1000..=1000 {
            let whole = whole as f32;
            for offset in [0.0, 0.25, 0.5, 0.75] {
                let value = whole + offset;
                values.extend([value, value.next_up(), value.next_down()]);
            }
        }
        for exponent in 0..32 {
            let power = (exponent as f32).exp2();
            for value in [power, power + 0.5, power - 0.5, power + 1.5] {
                values.extend([value, -value, value.next_up(), value.next_down()]);
            }
        }
        values.extend(noise(100_000, 7).iter().map(|x| x * 1e6));
        values
    }

    #[test]
    fn float2int_rounds_ties_to_even() {
        for value in values() {
            assert_eq!(
                float2int(value),
                value.round_ties_even() as i32,
                "{value:e}"
            );
        }
    }

    #[test]
    fn floor_int_floors() {
        for value in values() {
            assert_eq!(
                floor_int(value),
                f64::from(value).floor() as i32,
                "{value:e}"
            );
        }
    }
}

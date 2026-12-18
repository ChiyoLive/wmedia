//! Quantize inter luma by choosing both levels and the last significant
//! position. CABAC probabilities stay fixed during the coefficient search.
//! The macroblock trial measures the coded result and clipped reconstruction.

use super::{Quant, cabac, rdo};
use wmedia_dsp::h264::Block;

#[derive(Clone, Copy)]
pub(super) struct Price<'a> {
    state: &'a cabac::State,
    lambda: i64,
}

impl<'a> Price<'a> {
    pub(super) fn new(state: &'a cabac::State, qp: u8, weight: u8) -> Self {
        Self {
            state,
            lambda: rdo::price_q8(qp) as i64 * i64::from(weight),
        }
    }

    // A fixed error in a smooth region accounts for a larger share
    // of the local contrast. Preserve more of its residual. The
    // maximum sum of squares times 64 is 266,342,400 for 8-bit input.
    pub(super) fn quadrant(mut self, src: &super::Luma16, q: usize) -> Self {
        let (x, y) = (q % 2 * 8, q / 2 * 8);
        let (mut sum, mut squared) = (0u32, 0u32);
        for row in &src[y..y + 8] {
            for &sample in &row[x..x + 8] {
                let value = u32::from(sample);
                sum += value;
                squared += value * value;
            }
        }
        let variance = (64 * squared - sum * sum) / 4096;
        // Scale from 5/8 at zero variance to full price from 224 on.
        let eighths = (variance + 32).ilog2().min(8);
        self.lambda = self.lambda * i64::from(eighths) / 8;
        self
    }

    fn rate(self, bits: i64) -> i64 {
        (self.lambda * bits + 2048) >> 12
    }

    pub(super) fn luma4(self, q: &Quant, coeff: Block) -> Block {
        let levels = q.nearest(&coeff);
        self.search(&coeff, levels, &crate::quant::SCAN, |i, v| {
            let step = i64::from(q.scale(i));
            let odd = (i & 1) + ((i >> 2) & 1);
            // Each odd row of the inverse basis has half the
            // corresponding forward amplitude. Its squared norm
            // is 5/2 instead of 4. Reconstruction divides by 64.
            (
                ([64, 40, 25][odd] * step * step) << 12,
                (v * step) << (2 - odd),
            )
        })
    }

    // Distortion in Q8 relative to all zero. For magnitude n, factors
    // supply the quadratic term (scaled by 2^18) and inner product. Each
    // prefix either continues with the cheaper level or terminates on a
    // nonzero. Later coefficients need no bins after the last one.
    #[inline]
    pub(super) fn search<const N: usize>(
        self,
        coeff: &[i32; N],
        mut levels: [i32; N],
        scan: &[usize; N],
        factors: impl Fn(usize, i64) -> (i64, i64),
    ) -> [i32; N] {
        const {
            assert!(N == 16 || N == 64);
        }
        // A sum of nonnegative levels detects an empty block
        // and lets the scan stop at the last possible nonzero.
        let mut remaining = levels.iter().sum::<i32>();
        if remaining == 0 {
            return levels;
        }
        let mut tail = 0;
        // A small block may also activate the enclosing luma quadrant.
        // Reserve two bits for the block flag and its share of the pattern.
        let mut prefix = if N == 16 { self.rate(512) } else { 0 };
        let mut best = 0;
        let mut end = None;
        let mags = self.state.magnitude_prices::<N>();
        let unit = self.rate(mags.cost(1));
        for (pos, &i) in scan.iter().enumerate() {
            let nearest = levels[i];
            if nearest == 0 {
                prefix += self.rate(self.state.insignificant::<N>(pos));
                continue;
            }
            tail = pos;
            let [zero, more, last] = self.state.flags::<N>(pos).map(|b| self.rate(b));
            let (square, inner) = factors(i, i64::from(coeff[i].abs()));
            let score = |n: i32| {
                if n == 1 {
                    return ((square + (1 << 17)) >> 18) - 2 * inner + unit;
                }
                let x = i64::from(n);
                ((x * x * square + (1 << 17)) >> 18) - 2 * x * inner
                    + self.rate(mags.cost(n as u32))
            };
            let mut level = nearest;
            let mut value = score(nearest);
            if nearest > 1 {
                let lower = score(nearest - 1);
                if lower < value {
                    value = lower;
                    level -= 1;
                }
            }
            let signed = level * coeff[i].signum();
            // Strict comparisons retain zero, the earlier tail and the nearest level on ties.
            if prefix + value + last < best {
                best = prefix + value + last;
                end = Some((pos, signed));
            }
            remaining -= nearest;
            if remaining == 0 {
                break;
            }
            if value + more < zero {
                levels[i] = signed;
                prefix += value + more;
            } else {
                levels[i] = 0;
                prefix += zero;
            }
        }
        let Some((pos, signed)) = end else {
            return [0; N];
        };
        levels[scan[pos]] = signed;
        for &i in &scan[pos + 1..=tail] {
            levels[i] = 0;
        }
        levels
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quant::SCAN;
    use wmedia_dsp::h264::forward;

    #[test]
    fn local_bit_price_is_shared_in_scan_order_and_bounded() {
        // Four quadrants with variances 0, 36, 100 and 16256.
        let src = std::array::from_fn(|y| {
            std::array::from_fn(|x| {
                let q = y / 8 * 2 + x / 8;
                if x % 2 == 0 {
                    255
                } else {
                    [255, 243, 235, 0][q]
                }
            })
        });
        for (i, (x, y)) in super::super::LUMA.into_iter().enumerate() {
            assert_eq!(i / 4, y / 8 * 2 + x / 8);
        }
        for qp in 0..=51 {
            let state = cabac::State::new(qp, true);
            for weight in [1, 16, 255] {
                let base = Price::new(&state, qp, weight);
                for (q, factor) in [5, 6, 7, 8].into_iter().enumerate() {
                    let local = base.quadrant(&src, q);
                    assert_eq!(local.lambda, base.lambda * factor / 8);
                    assert!((1..=base.lambda).contains(&local.lambda));
                }
            }
        }
    }

    // Evaluate completed paths independently of the prefix recurrence.
    // The three basis classes have squared norms 16, 10 and 25/4.
    #[test]
    fn small_blocks_match_exhaustive_paths_with_gaps_and_a_last_position() {
        for qp in 0..=51 {
            let state = cabac::State::new(qp, true);
            let quant = Quant::new(qp);
            let mut input = [0; 16];
            let positions = [0, 1, 4, 15];
            for (&i, v) in positions.iter().zip([7, -13, 2, 9]) {
                input[SCAN[i]] = v << (qp / 6);
            }
            let nearest = quant.nearest(&input);
            for weight in [1, 16, 255] {
                let price = Price::new(&state, qp, weight);
                let score = |candidate: Block| {
                    let Some(tail) = SCAN.iter().rposition(|&i| candidate[i] != 0) else {
                        return 0;
                    };
                    let mut total = price.rate(512);
                    for (pos, &i) in SCAN[..=tail].iter().enumerate() {
                        let [zero, more, last] = state.flags::<16>(pos);
                        let level = candidate[i];
                        if level == 0 {
                            total += price.rate(zero);
                        } else {
                            let scale = i64::from(quant.scale(i)) * i64::from(level);
                            let odd = (i % 2) + (i / 4 % 2);
                            let norm = [64, 40, 25][odd];
                            total += (scale * scale * norm + 32) / 64
                                - ((8 * scale * i64::from(input[i])) >> odd);
                            total += price.rate(if pos == tail { last } else { more });
                            total += price
                                .rate(state.magnitude_prices::<16>().cost(level.unsigned_abs()));
                        }
                    }
                    total
                };
                let best = (0..81)
                    .map(|mut code| {
                        let mut candidate = [0; 16];
                        for pos in positions {
                            let i = SCAN[pos];
                            candidate[i] = input[i].signum()
                                * match code % 3 {
                                    0 => 0,
                                    1 => nearest[i],
                                    _ => (nearest[i] - 1).max(0),
                                };
                            code /= 3;
                        }
                        score(candidate)
                    })
                    .min()
                    .unwrap();
                assert_eq!(
                    score(price.luma4(&quant, input)),
                    best,
                    "QP {qp}, weight {weight}"
                );
            }
        }
    }

    #[test]
    fn small_blocks_preserve_range_and_sign_at_maximum_residual() {
        for qp in 0..=51 {
            let state = cabac::State::new(qp, true);
            let quant = Quant::new(qp);
            let price = Price::new(&state, qp, 16);
            assert_eq!(price.luma4(&quant, [0; 16]), [0; 16]);
            // Excite one basis at a time, including maximum DC and odd/odd AC.
            let basis = [[1, 1, 1, 1], [2, 1, -1, -2], [1, -1, -1, 1], [1, -2, 2, -1]];
            for k in 0..16 {
                let input = forward(std::array::from_fn(|i| {
                    let v: i32 = basis[k % 4][i % 4] * basis[k / 4][i / 4];
                    v.signum() * 255
                }));
                let positive = price.luma4(&quant, input);
                let negative = price.luma4(&quant, input.map(|v| -v));
                assert!(positive[k] > 0);
                assert_eq!(negative, positive.map(|v| -v));
                let nearest = quant.nearest(&input);
                for i in 0..16 {
                    assert!(positive[i].abs() <= nearest[i]);
                    assert!(positive[i].signum() * input[i] >= 0);
                }
                quant.reconstruct(&positive, None);
            }
        }
    }
}

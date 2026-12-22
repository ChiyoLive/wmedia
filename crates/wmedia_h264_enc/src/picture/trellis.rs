//! Quantize luma and chroma AC by choosing levels and the last significant
//! position. CABAC probabilities stay fixed during the coefficient search.
//! The macroblock trial measures the coded result and clipped reconstruction.

use super::{Quant, cabac, rdo};
use wmedia_dsp::h264::Block;

#[derive(Clone, Copy)]
pub(super) struct Price<'a> {
    state: &'a cabac::State,
    lambda: i64,
    // Distortion weights in sixteenths, in scan order.
    bands: [u8; 3],
    game_qp: Option<u8>,
    level_contexts: bool,
}

impl<'a> Price<'a> {
    pub(super) fn new(state: &'a cabac::State, qp: u8, weight: u8) -> Self {
        Self {
            state,
            lambda: rdo::price_q8(qp) as i64 * i64::from(weight),
            bands: [16; 3],
            game_qp: None,
            level_contexts: false,
        }
    }

    pub(super) fn with_level_contexts(mut self) -> Self {
        self.level_contexts = true;
        self
    }

    // Apply only to luma when local trellis is enabled. Modestly
    // favor early scan positions over the tail. The stronger game
    // weights depend on both QP and the local variance below.
    pub(super) fn for_recording(mut self, qp: u8, game: bool) -> Self {
        if game {
            self.game_qp = Some(qp);
        } else {
            self.bands = [19, 16, 14];
        }
        self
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
        if let Some(qp) = self.game_qp {
            // Protect gradients while trimming expensive scan tails.
            // At sharp edges retain more high frequencies. At coarse QP
            // most surviving levels are already near DC, so taper its bonus.
            self.bands = match (variance >= 1024, qp >= 31) {
                (false, false) => [23, 16, 9],
                (false, true) => [19, 16, 9],
                (true, false) => [19, 16, 12],
                (true, true) => [17, 16, 12],
            };
        }
        self
    }

    fn rate(self, bits: i64) -> i64 {
        (self.lambda * bits + 2048) >> 12
    }

    fn factors4(q: &Quant, i: usize, v: i64) -> (i64, i64) {
        let step = i64::from(q.scale(i));
        let odd = (i & 1) + ((i >> 2) & 1);
        // Each odd row of the inverse basis has half the corresponding
        // forward amplitude. Its squared norm is 5/2 instead of 4.
        // Reconstruction divides by 64.
        (
            ([64, 40, 25][odd] * step * step) << 12,
            (v * step) << (2 - odd),
        )
    }

    // Rank alternative intra directions by the clipped reconstruction
    // and the same frozen CABAC probabilities used for level search.
    // The predicted mode flag is common to all competitors. Only the
    // three bits of a non-predicted direction differ.
    pub(super) fn intra_cost(
        self,
        levels: &Block,
        src: &Block,
        pred: &Block,
        recon: &Block,
        other: bool,
    ) -> i64 {
        let distortion: i64 = (0..16)
            .map(|i| i64::from(src[i] - (pred[i] + recon[i]).clamp(0, 255)).pow(2))
            .sum();
        let mut bits = if other { 3 * 256 } else { 0 };
        let scan = &crate::quant::SCAN;
        if let Some(last) = scan.iter().rposition(|&i| levels[i] != 0) {
            bits += 2 * 256;
            let mags = self.state.magnitude_prices::<16>();
            for (pos, &i) in scan[..=last].iter().enumerate() {
                let level = levels[i].unsigned_abs();
                if level == 0 {
                    bits += self.state.insignificant::<16>(pos);
                } else {
                    let flags = self.state.flags::<16>(pos);
                    bits += flags[if last == pos { 2 } else { 1 }] + mags.cost(level);
                }
            }
        }
        (distortion << 8) + self.rate(bits)
    }

    // Bound the cost of the two possible outcomes before transforming
    // an intra prediction. With residual, even a single nonzero needs
    // a sign and the two-bit pattern charge. Without residual, every
    // pixel keeps its prediction error. A tie keeps the earlier mode.
    pub(super) fn can_improve(
        self,
        src: &Block,
        pred: &Block,
        other: bool,
        incumbent: i64,
    ) -> bool {
        let mode = if other { 3 * 256 } else { 0 };
        let rate = self.rate(mode);
        if rate >= incumbent {
            return false;
        }
        if self.rate(mode + 3 * 256) < incumbent {
            return true;
        }
        let sse: i64 = src
            .iter()
            .zip(pred)
            .map(|(&a, &b)| i64::from(a - b).pow(2))
            .sum();
        (sse << 8) + rate < incumbent
    }

    pub(super) fn luma4(self, q: &Quant, coeff: Block) -> Block {
        self.search(&coeff, q.nearest(&coeff), &crate::quant::SCAN, |i, v| {
            Self::factors4(q, i, v)
        })
    }

    // The 2×2 chroma DC transform is coded separately. Compact only the
    // AC scan. Quantization still uses the original 4×4 basis positions.
    pub(super) fn chroma4(self, q: &Quant, coeff: Block) -> Block {
        let levels = q.nearest(&coeff);
        let scan: [usize; 15] = std::array::from_fn(|i| crate::quant::SCAN[i + 1] - 1);
        let ac = self.search(
            coeff.last_chunk().unwrap(),
            *levels.last_chunk().unwrap(),
            &scan,
            |i, v| Self::factors4(q, i + 1, v),
        );
        let mut result = [0; 16];
        result[1..].copy_from_slice(&ac);
        result
    }

    // H.264 section 9.3.3.1.3. Significance is signalled forwards,
    // but coeff_abs_level_minus1 is signalled backwards. Freeze the
    // probability models for the search. The final macroblock comparison
    // still uses the actual CABAC writer.
    #[inline]
    fn contextual_search<const N: usize>(
        self,
        coeff: &[i32; N],
        nearest: [i32; N],
        scan: &[usize; N],
        factors: impl Fn(usize, i64) -> (i64, i64),
    ) -> [i32; N] {
        if nearest.iter().fold(0, |acc, &level| acc | level) < 2 {
            self.suffix::<N, true>(coeff, nearest, scan, factors)
        } else {
            self.suffix::<N, false>(coeff, nearest, scan, factors)
        }
    }

    // In a block of zeros and ones, three bit sets describe all possible
    // winning paths. The general case needs predecessors for each position.
    #[inline]
    fn suffix<const N: usize, const BINARY: bool>(
        self,
        coeff: &[i32; N],
        nearest: [i32; N],
        scan: &[usize; N],
        factors: impl Fn(usize, i64) -> (i64, i64),
    ) -> [i32; N] {
        // State 0 starts a new suffix. 1..=3 count unit levels, saturating
        // at three. 4..=7 count larger levels, saturating at four.
        const TAKE: u8 = 8;
        const LOWER: u8 = 16;
        let prices: [_; 8] = std::array::from_fn(|s| self.state.magnitude_after::<N>(s));
        let units: [i64; 5] = std::array::from_fn(|s| self.rate(prices[s].cost(1)));
        let mut costs = [i64::MAX / 4; 8];
        let mut support = [0u64; 4];
        let mut back = [[0u8; 8]; N];
        let mut tail = N;
        let mut zeros = 0;
        let mut common = 0;
        let mut active = 0;
        let fee = self.rate(match N {
            15 => 3 * 256,
            16 => 2 * 256,
            _ => 0,
        });
        for (pos, &i) in scan.iter().enumerate().rev() {
            let n = nearest[i];
            if n == 0 {
                if tail != N {
                    zeros += self.rate(self.state.insignificant::<N>(pos));
                }
                continue;
            }
            if tail == N {
                tail = pos;
            }
            // Subtract the all-zero suffix so extending a live path with
            // another zero is free. A new last level pays no suffix flags.
            let [zero, more, end] = self.state.flags::<N>(pos).map(|b| self.rate(b));
            zeros += zero;
            let extend = more - zero;
            let start = fee + end - zeros;
            let (square, inner) = factors(i, i64::from(coeff[i].abs()));
            let band = usize::from(pos >= N / 8) + usize::from(pos >= N / 3);
            let weight = i64::from(self.bands[band]);
            let distortion = |level: i32| {
                let x = i64::from(level);
                let delta = ((x * x * square + (1 << 17)) >> 18) - 2 * x * inner;
                (delta * weight + 8) >> 4
            };
            let high = distortion(if BINARY { 1 } else { n });
            let low = if !BINARY && n > 1 {
                distortion(n - 1)
            } else {
                0
            };
            let previous = costs;
            let link = &mut back[pos];
            let (unit, edge) = if BINARY || n == 1 {
                (high, TAKE)
            } else {
                (low, TAKE | LOWER)
            };
            if !BINARY {
                // In states 4..=7 a unit has one price and leaves the
                // state unchanged. Record that shared decision in column
                // zero and charge it only when entering or exiting the set.
                let shift = if n <= 2 {
                    (extend + unit + units[4]).min(0)
                } else {
                    0
                };
                if shift < 0 {
                    link[0] = edge;
                    common += shift;
                }
                if n >= 2 {
                    let edge_cost = |from: usize, base: i64| {
                        let upper = high + self.rate(prices[from].cost(n as u32));
                        let lower = if n > 2 {
                            low + self.rate(prices[from].cost(n as u32 - 1))
                        } else {
                            i64::MAX
                        };
                        let value = upper.min(lower);
                        let record = TAKE | from as u8 | if lower < upper { LOWER } else { 0 };
                        (base + value, record)
                    };
                    // The cheapest non-unit predecessor now competes with
                    // skipping this coefficient. Preserve the original
                    // preference for a negative-shift edge at equal cost.
                    let mut offer = |to: usize, (cost, path): (i64, u8)| {
                        let take = (cost < costs[to]) | ((cost == costs[to]) & (shift < 0));
                        link[to] = if take { path } else { 0 };
                        costs[to] = costs[to].min(cost);
                    };
                    // The lower predecessor always wins a tie within a group.
                    let best = |a: (i64, u8), b: (i64, u8)| if a.0 <= b.0 { a } else { b };
                    let a = best(
                        edge_cost(0, start - common),
                        edge_cost(1, previous[1] + extend - common),
                    );
                    let b = best(
                        edge_cost(2, previous[2] + extend - common),
                        edge_cost(3, previous[3] + extend - common),
                    );
                    offer(4, best(a, b));
                    let next = |from: usize| edge_cost(from, previous[from] + extend - shift);
                    if active > 0 {
                        offer(5, next(4));
                        if active > 1 {
                            offer(6, next(5));
                            if active > 2 {
                                let last = if active > 3 {
                                    best(next(6), next(7))
                                } else {
                                    next(6)
                                };
                                offer(7, last);
                            }
                        }
                    }
                    active = (active + 1).min(4);
                }
            }
            if BINARY || n <= 2 {
                let rest = extend + unit;
                let first = start + unit + units[0];
                let second = previous[1] + rest + units[1];
                let third = previous[2] + rest + units[2];
                let again = previous[3] + rest + units[3];
                // Update in descending order so that each offer sees the
                // suffix at the previous position, including its support.
                // Both predecessors can reach the saturated unit-count
                // state. Resolve that tie first, then compare against zero
                // in the original state. Update support from high to low.
                let from = if third <= again { 2 } else { 3 };
                let last = third.min(again);
                if BINARY {
                    let bit = 1u64 << i;
                    let path = if third <= again {
                        support[2]
                    } else {
                        support[3]
                    };
                    support[3] = if last < previous[3] {
                        path | bit
                    } else {
                        support[3]
                    };
                    support[2] = if second < previous[2] {
                        support[1] | bit
                    } else {
                        support[2]
                    };
                    support[1] = if first < previous[1] { bit } else { support[1] };
                } else {
                    link[3] = if last < previous[3] { edge | from } else { 0 };
                    link[2] = if second < previous[2] { edge | 1 } else { 0 };
                    link[1] = if first < previous[1] { edge } else { 0 };
                }
                costs[3] = last.min(previous[3]);
                costs[2] = second.min(previous[2]);
                costs[1] = first.min(previous[1]);
            }
        }
        let mut state = 1;
        for s in 2..if BINARY { 4 } else { 8 } {
            if s >= 4 {
                costs[s] += common;
            }
            if costs[s] < costs[state] {
                state = s;
            }
        }
        let mut answer = [0; N];
        if costs[state] + zeros >= 0 {
            return answer;
        }
        if BINARY {
            let mut chosen = support[state];
            while chosen != 0 {
                let i = chosen.trailing_zeros() as usize;
                answer[i] = coeff[i].signum();
                chosen &= chosen - 1;
            }
        } else {
            for (pos, &i) in scan[..=tail].iter().enumerate() {
                let mut edge = back[pos][state];
                if edge == 0 {
                    if state < 4 || back[pos][0] == 0 {
                        continue;
                    }
                    edge = back[pos][0] | state as u8;
                }
                answer[i] = (nearest[i] - i32::from(edge & LOWER != 0)) * coeff[i].signum();
                state = usize::from(edge & 7);
                if state == 0 {
                    break;
                }
            }
        }
        answer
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
            assert!(N == 15 || N == 16 || N == 64);
        }
        // A sum of nonnegative levels detects an empty block
        // and lets the scan stop at the last possible nonzero.
        let mut remaining = levels.iter().sum::<i32>();
        if remaining == 0 {
            return levels;
        }
        // With a single unit level there can be no context transition.
        if self.level_contexts && remaining > 1 {
            return self.contextual_search(coeff, levels, scan, factors);
        }
        let mut tail = 0;
        // Reserve the block flag and a share of the coded block pattern.
        // Chroma AC can also activate the DC flags of both planes.
        let mut prefix = match N {
            15 => self.rate(3 * 256),
            16 => self.rate(2 * 256),
            _ => 0,
        };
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
            // Both transform sizes use the same fractions of the scan.
            // Only the distortion delta is weighted. Bin prices stay in Q8.
            let band = usize::from(pos >= N / 8) + usize::from(pos >= N / 3);
            let weight = i64::from(self.bands[band]);
            let distortion = |delta: i64| (delta * weight + 8) >> 4;
            let score = |n: i32| {
                if n == 1 {
                    return distortion(((square + (1 << 17)) >> 18) - 2 * inner) + unit;
                }
                let x = i64::from(n);
                distortion(((x * x * square + (1 << 17)) >> 18) - 2 * x * inner)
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
    fn chroma_scan_excludes_dc_and_can_end_on_the_last_ac_coefficient() {
        let state = cabac::State::new(22, true);
        let price = Price::new(&state, 22, 8);
        let q = Quant::new(22);
        let mut coeff = [0; 16];
        coeff[0] = 1024;
        assert_eq!(price.chroma4(&q, coeff), [0; 16]);
        coeff[15] = -728;
        let ac = price.chroma4(&q, coeff);
        assert_eq!(ac[..15], [0; 15]);
        assert!(ac[15] < 0);
        coeff[0] = -4096;
        assert_eq!(price.chroma4(&q, coeff), ac);
    }

    #[test]
    fn game_weights_taper_at_edges_and_coarse_qp_without_repricing_bins() {
        for (qp, smooth, edge) in [
            (30, [23, 16, 9], [19, 16, 12]),
            (31, [19, 16, 9], [17, 16, 12]),
        ] {
            let state = cabac::State::new(qp, true);
            let base = Price::new(&state, qp, 19);
            for (contrast, expected) in [(62, smooth), (64, edge)] {
                let src = std::array::from_fn(|_| {
                    std::array::from_fn(|x| if x % 2 == 0 { 0 } else { contrast })
                });
                let plain = base.for_recording(qp, false).quadrant(&src, 0);
                let game = base.for_recording(qp, true).quadrant(&src, 0);
                assert_eq!(base.bands, [16; 3]);
                assert_eq!(plain.bands, [19, 16, 14]);
                assert_eq!(game.bands, expected);
                assert_eq!(game.lambda, plain.lambda);
            }
        }
    }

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
            for weight in [1, 16, 19, 255] {
                let mut price = Price::new(&state, qp, weight);
                if weight == 19 {
                    price = price.for_recording(qp, true).quadrant(&[[128; 16]; 16], 0);
                }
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
                            let delta = (scale * scale * norm + 32) / 64
                                - ((8 * scale * i64::from(input[i])) >> odd);
                            let band = match pos {
                                0..=1 => 0,
                                2..=4 => 1,
                                _ => 2,
                            };
                            total += (delta * i64::from(price.bands[band]) + 8) >> 4;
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

    #[test]
    fn intra_price_counts_signs_clips_and_mode() {
        for qp in [0, 12, 27, 37, 51] {
            let state = cabac::State::new(qp, false);
            let price = Price::new(&state, qp, 16);
            let empty = [0; 16];
            let pred = [128; 16];
            assert_eq!(
                price.intra_cost(&empty, &empty, &pred, &[-256; 16], false),
                0
            );
            assert_eq!(
                price.intra_cost(&empty, &[255; 16], &pred, &[256; 16], false),
                0
            );
            assert_eq!(
                price.intra_cost(&empty, &[130; 16], &pred, &empty, false),
                64 << 8
            );
            assert_eq!(
                price.intra_cost(&empty, &pred, &pred, &empty, true),
                price.rate(3 * 256)
            );
            for k in 0..16 {
                let mut levels = empty;
                levels[k] = 3;
                let positive = price.intra_cost(&levels, &pred, &pred, &empty, false);
                assert!(positive > 0);
                levels[k] = -3;
                assert_eq!(
                    positive,
                    price.intra_cost(&levels, &pred, &pred, &empty, false)
                );
            }
        }
    }

    fn check_level_paths<const N: usize>(
        qp: u8,
        weight: u8,
        positions: [usize; 5],
        samples: [i32; 5],
    ) {
        let state = cabac::State::new(qp, true);
        let price = Price::new(&state, qp, weight)
            .with_level_contexts()
            .for_recording(qp, false);
        let scan: [usize; N] = std::array::from_fn(|i| N - 1 - i);
        let mut nearest = [0; N];
        let mut coeff = [0; N];
        let step = 8i64 << (qp / 6).min(7);
        let factors = |_: usize, value: i64| ((step * step) << 18, value * step);
        for (k, &pos) in positions.iter().enumerate() {
            nearest[scan[pos]] = samples[k];
            let offset = ((i32::from(qp) + k as i32) % 5 - 2) * (step as i32 / 6);
            coeff[scan[pos]] =
                (samples[k] * step as i32 + offset) * if k % 2 == 0 { -1 } else { 1 };
        }
        // Score complete paths directly. The recurrence subtracts a moving
        // zero suffix and merges paths, neither of which is used here.
        let objective = |levels: [i32; N]| {
            let Some(last) = scan.iter().rposition(|&i| levels[i] != 0) else {
                return 0i64;
            };
            let mut total = price.rate(match N {
                15 => 768,
                16 => 512,
                _ => 0,
            });
            let (mut seen, mut larger) = (0usize, 0usize);
            for (pos, &i) in scan[..=last].iter().enumerate().rev() {
                let [zero, more, end] = state.flags::<N>(pos);
                let value = levels[i].unsigned_abs();
                if value == 0 {
                    total += price.rate(zero);
                    continue;
                }
                assert_eq!(levels[i].signum(), coeff[i].signum());
                assert!(value <= nearest[i] as u32);
                total += price.rate(if pos == last { end } else { more });
                let context = if larger == 0 {
                    seen.min(3)
                } else {
                    3 + larger.min(4)
                };
                total += price.rate(state.magnitude_after::<N>(context).cost(value));
                larger += usize::from(value > 1);
                seen += 1;
                let y = i64::from(coeff[i]);
                let x = i64::from(levels[i]) * step;
                let band = if pos < N / 8 {
                    0
                } else if pos < N / 3 {
                    1
                } else {
                    2
                };
                total += (((x - y) * (x - y) - y * y) * i64::from(price.bands[band]) + 8) >> 4;
            }
            total
        };
        let mut best = 0;
        for mut path in 0..243 {
            let mut levels = [0; N];
            for &pos in &positions {
                let i = scan[pos];
                levels[i] = coeff[i].signum()
                    * match path % 3 {
                        0 => 0,
                        1 => nearest[i],
                        _ => (nearest[i] - 1).max(0),
                    };
                path /= 3;
            }
            best = best.min(objective(levels));
        }
        let actual = price.search(&coeff, nearest, &scan, factors);
        assert_eq!(
            objective(actual),
            best,
            "QP {qp}, N {N}, positions {positions:?}"
        );
    }

    #[test]
    fn reverse_level_contexts_match_exhaustive_search() {
        for qp in 0..=51 {
            for weight in [1, 8, 19, 255] {
                for magnitudes in [[1, 2, 3, 5, 17], [1; 5], [2, 3, 14, 15, 30]] {
                    check_level_paths::<15>(qp, weight, [0, 1, 3, 6, 14], magnitudes);
                    check_level_paths::<16>(qp, weight, [1, 4, 6, 9, 15], magnitudes);
                    check_level_paths::<64>(qp, weight, [3, 5, 42, 53, 63], magnitudes);
                    check_level_paths::<64>(qp, weight, [0, 1, 2, 3, 4], magnitudes);
                }
            }
        }
    }

    #[test]
    fn reverse_levels_preserve_sign_and_exclude_chroma_dc() {
        for qp in 0..=51 {
            let state = cabac::State::new(qp, false);
            let quant = Quant::new(qp);
            let price = Price::new(&state, qp, 16).with_level_contexts();
            assert_eq!(price.luma4(&quant, [0; 16]), [0; 16]);
            let input = forward(std::array::from_fn(|i| if i % 3 == 0 { -255 } else { 255 }));
            let nearest = quant.nearest(&input);
            let luma = price.luma4(&quant, input);
            assert_eq!(price.luma4(&quant, input.map(|x| -x)), luma.map(|x| -x));
            let ac = price.chroma4(&quant, input);
            assert_eq!(ac[0], 0);
            let mut changed = input;
            changed[0] = -input[0];
            assert_eq!(price.chroma4(&quant, changed), ac);
            for level in [luma, ac] {
                for i in 0..16 {
                    assert!(level[i].abs() <= nearest[i]);
                    assert!(level[i].signum() * input[i] >= 0);
                }
            }
        }
    }
}

//! Whole B partitions can select one list or both. Estimate all three
//! prices from the same CABAC state, without coding the residual or
//! adapting any context until a winner has been chosen.

use super::{Meta, Motion, Mv, State};

pub(super) fn skip(neighbours: [Option<Meta>; 2]) -> usize {
    24 + neighbours.into_iter().flatten().filter(|m| !m.skip).count()
}

pub(super) fn prefix(neighbours: [Option<Meta>; 2]) -> usize {
    27 + neighbours
        .into_iter()
        .flatten()
        .filter(|m| !m.skip && !m.direct)
        .count()
}

pub(super) fn first(base: usize, a: i32, b: i32) -> usize {
    let sum = a.abs() + b.abs();
    base + usize::from(sum >= 3) + usize::from(sum > 32)
}

// Truncated unary prefix of abs(mvd) minus one. The suffix, if
// present, uses bypass bins and starts at order three.
#[inline]
pub(super) fn unary(base: usize, magnitude: u32, mut bin: impl FnMut(usize, bool)) {
    for i in 1..=8 {
        bin(base + 2 + i.min(4), magnitude > i as u32);
        if magnitude == i as u32 {
            break;
        }
    }
}

pub(in crate::picture) struct MotionPrices<'a> {
    state: &'a State,
    header: [i64; 3],
    start: [[usize; 2]; 2],
    price: i64,
}

impl State {
    pub(in crate::picture) fn motion_prices(
        &self,
        neighbours: [Option<Meta>; 2],
        edges: [Motion; 2],
        lambda: u32,
    ) -> MotionPrices<'_> {
        // Direct can collapse to Skip. Charge the premium for leaving
        // Skip only when the neighbours make it a cheaper alternative.
        let s = skip(neighbours);
        let common =
            self.cost(prefix(neighbours), true) + (self.cost(s, false) - self.cost(s, true)).max(0);
        let single = common + self.cost(30, false);
        let header = [
            single + self.cost(32, false),
            single + self.cost(32, true),
            common + self.cost(30, true) + self.cost(31, false) + 3 * self.cost(32, false),
        ];
        let start = [0, 1].map(|list| {
            let [a, b] = edges.map(|m| m[list].unwrap_or_default());
            [first(40, a.0, b.0), first(47, a.1, b.1)]
        });
        // Convert fractional bits to the search metric. The list search
        // has already pruned candidates at a lower motion price.
        MotionPrices {
            state: self,
            header,
            start,
            price: i64::from((lambda * 9 / 8).clamp(1, 20)),
        }
    }
}

impl MotionPrices<'_> {
    fn component(&self, ctx: usize, base: usize, value: i32) -> i64 {
        let mag = value.unsigned_abs();
        let mut cost = self.state.cost(ctx, mag != 0);
        if mag != 0 {
            unary(base, mag, |i, bit| cost += self.state.cost(i, bit));
            if mag >= 9 {
                // Exp-Golomb order 3 for (mag - 9). Each extra prefix
                // one also adds a suffix bit.
                cost += 256 * (4 + 2 * i64::from((mag - 1).ilog2() - 3));
            }
            cost += 256; // Sign
        }
        cost
    }

    pub(in crate::picture) fn estimate(&self, delta: [Mv; 2]) -> [u32; 3] {
        let [a, b] = [0, 1].map(|list| {
            let [x, y] = self.start[list];
            self.component(x, 40, delta[list].0) + self.component(y, 47, delta[list].1)
        });
        let [l, r, bi] = self.header;
        [l + a, r + b, bi + a + b].map(|bits| ((bits * self.price + 128) >> 8) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_lengths_follow_the_unary_and_bypass_transitions() {
        for qp in [0, 18, 37, 51] {
            let state = State::new(qp, true);
            let prices = state.motion_prices([None; 2], [[None; 2]; 2], 8);
            for base in [40, 47] {
                // First bin, up to eight continuation flags, bypass bits and sign.
                for (v, tail) in [
                    (0, 0),
                    (1, 0),
                    (2, 0),
                    (3, 0),
                    (4, 0),
                    (8, 0),
                    (9, 4),
                    (16, 4),
                    (17, 6),
                    (32, 6),
                    (33, 8),
                    (129, 12),
                ] {
                    let mut expected = state.cost(base, v > 0);
                    for (n, ctx) in [3, 4, 5, 6, 6, 6, 6, 6]
                        .into_iter()
                        .take(v as usize)
                        .enumerate()
                    {
                        expected += state.cost(base + ctx, v as usize > n + 1);
                    }
                    expected += (i64::from(v > 0) + tail) * 256;
                    assert_eq!(prices.component(base, base, v), expected);
                    assert_eq!(prices.component(base, base, -v), expected);
                }
            }
        }
    }

    #[test]
    fn list_contexts_and_neighbour_availability_are_independent() {
        let state = State::new(30, true);
        let direct = Meta {
            direct: true,
            ..Meta::default()
        };
        let n = [Some(direct), None];
        assert_eq!((skip(n), prefix(n)), (25, 27));
        let n = [Some(direct), Some(Meta::default())];
        assert_eq!((skip(n), prefix(n)), (26, 28));
        let edge = [Some(Mv(-2, 3)), Some(Mv(32, -32))];
        let price = state.motion_prices(n, [edge, [None, Some(Mv(0, 1))]], 10);
        assert_eq!(price.start, [[40, 48], [41, 49]]);
        let one = price.estimate([Mv(0, 0); 2]);
        let other = price.estimate([Mv(0, 0), Mv(17, 32)]);
        assert_eq!(one[0], other[0]);
        assert!(other[2] > one[2] && other[1] > one[1]);
    }
}

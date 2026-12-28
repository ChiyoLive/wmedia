//! Progressive Intra4x4 and Intra8x8 modes 3..8, H.264 §8.3.1–2.
use super::Component;
use wmedia_dsp::h264::DspFns;

pub(super) trait IntraCost {
    fn transformed_cost(&self, prediction: &Self, dsp: &DspFns) -> u32;
}

impl IntraCost for [[u8; 4]; 4] {
    fn transformed_cost(&self, prediction: &Self, _: &DspFns) -> u32 {
        wmedia_dsp::h264::satd(std::array::from_fn(|i| {
            i32::from(self[i / 4][i % 4]) - i32::from(prediction[i / 4][i % 4])
        }))
    }
}

impl IntraCost for [[u8; 8]; 8] {
    fn transformed_cost(&self, prediction: &Self, dsp: &DspFns) -> u32 {
        dsp.satd_8x8(self, prediction)
    }
}

#[inline]
fn half(a: u8, b: u8) -> u8 {
    (u16::from(a) + u16::from(b)).div_ceil(2) as u8
}
#[inline]
fn smooth(a: u8, b: u8, c: u8) -> u8 {
    ((u16::from(a) + 2 * u16::from(b) + u16::from(c) + 2) >> 2) as u8
}

pub(super) struct Edges {
    pub(super) top: [u8; 16],
    pub(super) left: [u8; 16],
    corner: u8,
}

impl Component {
    #[inline]
    pub(super) fn fast_intra4(
        &self,
        x: usize,
        y: usize,
        src: &[i32; 16],
        predicted: u8,
        penalty: u32,
    ) -> Option<(u8, [i32; 16])> {
        if !self.angular || x == 0 || y == 0 {
            return None;
        }
        let e = self.edges::<4>(x, y);
        let search = if self.intra_satd {
            DspFns::intra4_satd
        } else {
            DspFns::intra4_sad
        };
        let (mode, block) = search(
            self.dsp,
            &src.map(|v| v as u8),
            e.top[..8].try_into().unwrap(),
            e.left[..4].try_into().unwrap(),
            e.corner,
            predicted,
            penalty,
        )?;
        Some((mode, block.map(i32::from)))
    }

    pub(super) fn edges<const N: usize>(&self, x: usize, y: usize) -> Edges {
        let mut top = [128; 16];
        let mut left = [128; 16];
        if y != 0 {
            let start = (y - 1) * self.stride + x;
            // The upper-right block can be later in 8x8 group scan order
            // even inside this MB. Never read pixels from a rejected trial.
            let right = x + N < self.stride
                && (y.is_multiple_of(16)
                    || (x % 16 + N < 16 && !(N == 4 && x % 8 == 4 && y % 8 == 4)));
            let end = if right { N * 2 } else { N };
            top[..end].copy_from_slice(&self.pixels[start..start + end]);
            let last = top[end - 1];
            top[end..].fill(last);
        }
        if x != 0 {
            for (i, p) in left[..N].iter_mut().enumerate() {
                *p = self.pixels[(y + i) * self.stride + x - 1];
            }
            let last = left[N - 1];
            left[N..].fill(last);
        }
        let corner = if x != 0 && y != 0 {
            self.pixels[(y - 1) * self.stride + x - 1]
        } else {
            128
        };
        if N == 4 {
            return Edges { top, left, corner };
        }
        let filter = |edge: [u8; 16], other: bool| {
            std::array::from_fn(|i| {
                let prev = if i > 0 {
                    edge[i - 1]
                } else if other {
                    corner
                } else {
                    edge[0]
                };
                smooth(prev, edge[i], edge[(i + 1).min(15)])
            })
        };
        let mut filtered_left = filter(left, y != 0);
        let last = filtered_left[7];
        filtered_left[8..].fill(last);
        Edges {
            top: filter(top, x != 0),
            left: filtered_left,
            corner: smooth(left[0], corner, top[0]),
        }
    }

    pub(super) fn angular8(
        &self,
        [x, y]: [usize; 2],
        src: [[u8; 8]; 8],
        e: &Edges,
        predicted: u8,
        penalty: u32,
        limit: u32,
    ) -> Option<(u8, [[u8; 8]; 8])> {
        if self.intra_satd
            && x > 0
            && y > 0
            && let Some((cost, mode, block)) = self.dsp.intra8_angles(
                &src,
                e.top,
                e.left[..8].try_into().unwrap(),
                e.corner,
                predicted,
                penalty,
            )
        {
            return (cost < limit).then_some((mode, block));
        }
        self.search_edges([x, y], src, e, predicted, penalty, limit)
    }

    pub(super) fn angular<const N: usize>(
        &self,
        [x, y]: [usize; 2],
        src: [[u8; N]; N],
        predicted: u8,
        penalty: u32,
        limit: u32,
    ) -> Option<(u8, [[u8; N]; N])>
    where
        [[u8; N]; N]: IntraCost,
    {
        let edges = self.edges::<N>(x, y);
        self.search_edges([x, y], src, &edges, predicted, penalty, limit)
    }

    fn search_edges<const N: usize>(
        &self,
        [x, y]: [usize; 2],
        src: [[u8; N]; N],
        e: &Edges,
        predicted: u8,
        penalty: u32,
        mut limit: u32,
    ) -> Option<(u8, [[u8; N]; N])>
    where
        [[u8; N]; N]: IntraCost,
    {
        if limit == 0 || (x == 0 && y == 0) {
            return None;
        }
        let mut winner = None;
        let mut test = |mode: u8, block: [[u8; N]; N]| {
            let mut cost = if mode == predicted { 0 } else { penalty };
            if self.intra_satd {
                cost += src.transformed_cost(&block, self.dsp);
                if cost >= limit {
                    return;
                }
            } else {
                for (a, b) in src.iter().zip(&block) {
                    cost += a
                        .iter()
                        .zip(b)
                        .map(|(a, b)| u32::from(a.abs_diff(*b)))
                        .sum::<u32>();
                    if cost >= limit {
                        return;
                    }
                }
            }
            limit = cost;
            winner = Some((mode, block));
        };
        if y > 0 {
            let d: [u8; 15] =
                std::array::from_fn(|i| smooth(e.top[i], e.top[i + 1], e.top[(i + 2).min(15)]));
            test(
                3,
                std::array::from_fn(|j| std::array::from_fn(|i| d[i + j])),
            );
            test(7, slant::<N, false, false>(e.top, e.left, e.corner));
        }
        if x > 0 {
            test(8, slant::<N, true, false>(e.left, e.top, e.corner));
        }
        if x > 0 && y > 0 {
            let edge = |i: usize| match i.cmp(&8) {
                std::cmp::Ordering::Less => e.left[7 - i],
                std::cmp::Ordering::Equal => e.corner,
                std::cmp::Ordering::Greater => e.top[i - 9],
            };
            let d: [u8; 15] = std::array::from_fn(|i| smooth(edge(i), edge(i + 1), edge(i + 2)));
            test(
                4,
                std::array::from_fn(|j| std::array::from_fn(|i| d[7 + i - j])),
            );
            test(5, slant::<N, false, true>(e.top, e.left, e.corner));
            test(6, slant::<N, true, true>(e.left, e.top, e.corner));
        }
        winner
    }
}

// Project onto the main edge in half-sample steps. Negative positions
// cross the corner and advance along the other edge in whole samples.
fn slant<const N: usize, const TRANSPOSE: bool, const BACK: bool>(
    main: [u8; 16],
    other: [u8; 16],
    corner: u8,
) -> [[u8; N]; N] {
    let at = |i: isize| if i < 0 { corner } else { main[i as usize] };
    std::array::from_fn(|j| {
        std::array::from_fn(|i| {
            let (x, y) = if TRANSPOSE { (j, i) } else { (i, j) };
            let z = 2 * x as isize + if BACK { -(y as isize) } else { y as isize };
            if z < -1 {
                let i = (-z) as usize;
                return smooth(
                    if i == 2 { corner } else { other[i - 3] },
                    other[i - 2],
                    other[i - 1],
                );
            }
            if z == -1 {
                return smooth(other[0], corner, main[0]);
            }
            let k = (z >> 1) - isize::from(BACK);
            if z & 1 == 0 {
                half(at(k), at(k + 1))
            } else {
                smooth(at(k), at(k + 1), at(k + 2))
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picture::Picture;
    use wmedia_core::Video;
    use wmedia_dsp::h264::DspFns;

    fn ramp() -> Picture {
        let mut p = Picture::new(
            Video {
                width: 32.try_into().unwrap(),
                height: 32.try_into().unwrap(),
            },
            DspFns::portable(),
        );
        for (i, v) in p.y.pixels.iter_mut().enumerate() {
            *v = (i % 32 * 3 + i / 32 * 5) as u8;
        }
        p
    }

    #[test]
    fn dispatched_prediction_matches_scalar_modes_bits_and_pixels() {
        check_prediction(false);
        check_prediction(true);
    }

    fn check_prediction(satd: bool) {
        let mut p = ramp();
        p.y.angular = true;
        p.y.intra_satd = satd;
        let mut seed = 67891u32;
        let mut sample = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as u8
        };
        let mut seen = [false; 9];
        for round in 0..24 {
            // Include exact ties, small residuals and maximum contrast.
            let pixel = |v| match round {
                0 => 128,
                1 => {
                    if v < 128 {
                        255
                    } else {
                        0
                    }
                }
                2 => 126 + (v & 3),
                _ => v,
            };
            for v in p.y.pixels.iter_mut() {
                *v = pixel(sample());
            }
            for i in 0..64 {
                let (x, y) = ((i % 8) * 4, (i / 8) * 4);
                let src = std::array::from_fn(|_| i32::from(pixel(sample())));
                for predicted in 0..9 {
                    let penalty = [0, 1, 8, 38, 123, 400, 2048][(round + i + predicted) % 7];
                    p.y.modes.fill(predicted as u8);
                    p.y.dsp = DspFns::portable();
                    let expected = p.y.luma_prediction(x, y, &src, penalty);
                    let mode = p.y.modes[i];
                    seen[mode as usize] = true;
                    p.y.modes[i] = 2;
                    p.y.dsp = DspFns::detect();
                    let actual = p.y.luma_prediction(x, y, &src, penalty);
                    assert_eq!(
                        (p.y.modes[i], actual),
                        (mode, expected),
                        "{x} {y} {predicted} {penalty}"
                    );
                }
            }
        }
        assert!(seen.into_iter().all(|v| v));
    }

    #[test]
    fn dispatched_intra8_matches_all_scalar_directions_and_strict_ties() {
        let mut p = ramp();
        p.y.intra_satd = true;
        p.y.dsp = DspFns::detect();
        let mut seed = 9876321u32;
        let mut sample = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as u8
        };
        let mut seen = [false; 9];
        for i in 0..1024 {
            let x = 8 * (1 + i % 3);
            let y = 8 * (1 + i / 3 % 3);
            for v in p.y.pixels.iter_mut() {
                *v = if i == 0 { 128 } else { sample() };
            }
            let src = std::array::from_fn(|_| {
                std::array::from_fn(|_| if i == 0 { 128 } else { sample() })
            });
            let e = p.y.edges::<8>(x, y);
            let predicted = (i % 9) as u8;
            let penalty = (i % 49) as u32;
            let (mode, block) =
                p.y.angular([x, y], src, predicted, penalty, u32::MAX)
                    .unwrap();
            seen[mode as usize] = true;
            let cost = src.transformed_cost(&block, DspFns::portable())
                + if mode == predicted { 0 } else { penalty };
            assert_eq!(
                p.y.angular8([x, y], src, &e, predicted, penalty, cost),
                None
            );
            assert_eq!(
                p.y.angular8([x, y], src, &e, predicted, penalty, cost + 1),
                Some((mode, block))
            );
        }
        assert!(seen[3..].iter().all(|&v| v));
    }

    #[test]
    fn extension_obeys_group_scan_and_slice_boundaries() {
        let p = ramp();
        for (index, (x, y)) in crate::picture::LUMA.into_iter().enumerate() {
            let edge = p.y.edges::<4>(x, y + 16);
            assert_eq!(
                edge.top[3] == edge.top[4],
                matches!(index, 3 | 7 | 11 | 13 | 15)
            );
        }
        assert_eq!(p.y.edges::<4>(28, 16).top[3..8], [168; 5]);
        assert_eq!(p.y.edges::<4>(4, 0).top, [128; 16]);
        assert_eq!(p.y.edges::<8>(0, 8).left, [128; 16]);
        let last = p.y.edges::<8>(8, 8);
        assert_eq!(&last.top[8..], &[80; 8]);
    }

    #[test]
    fn vertical_right_crosses_the_corner_and_transposes() {
        let top = std::array::from_fn(|i| 20 + i as u8 * 10);
        let left = std::array::from_fn(|i| 100 + i as u8 * 8);
        let vr = slant::<4, false, true>(top, left, 10);
        assert_eq!(
            vr,
            [
                [15, 25, 35, 45],
                [35, 20, 30, 40],
                [80, 15, 25, 35],
                [108, 35, 20, 30]
            ]
        );
        let hd = slant::<4, true, true>(top, left, 10);
        assert_eq!(
            hd,
            std::array::from_fn(|j| std::array::from_fn(|i| vr[i][j]))
        );
    }

    #[test]
    fn prediction_rejects_missing_edges_and_equal_costs() {
        let mut p = ramp();
        let block = slant::<4, false, false>(p.y.edges::<4>(0, 16).top, [0; 16], 0);
        assert_eq!(p.y.angular([0, 16], block, 7, 3, 1), Some((7, block)));
        assert_eq!(p.y.angular([0, 0], block, 7, 3, 1000), None);
        assert_eq!(p.y.angular([0, 16], block, 2, 3, 3), None);
        p.y.intra_satd = true;
        assert_eq!(p.y.angular([0, 16], block, 7, 3, 1), Some((7, block)));
        assert_eq!(p.y.angular([0, 16], block, 2, 3, 3), None);
        let large = slant::<8, false, false>(p.y.edges::<8>(0, 16).top, [0; 16], 0);
        assert_eq!(p.y.angular([0, 16], large, 7, 3, 1), Some((7, large)));
    }
}

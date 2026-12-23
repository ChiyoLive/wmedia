//! Progressive Intra16x16 luma. One prediction per macroblock, followed by
//! sixteen 4x4 transforms with a separate transform of their DC terms.
use super::{Component, LUMA, LumaTrial, Quant, scan, tile_block};
use wmedia_dsp::h264::{Block, Luma16};

fn predict(src: &Luma16, top: Option<Block>, left: Option<Block>, corner: i32) -> (u8, Luma16) {
    let sum = |edge: Block| edge.into_iter().sum::<i32>();
    let dc = match (top, left) {
        (Some(a), Some(b)) => (sum(a) + sum(b) + 16) >> 5,
        (Some(a), None) | (None, Some(a)) => (sum(a) + 8) >> 4,
        _ => 128,
    } as u8;
    if top.is_none() && left.is_none() {
        return (2, [[dc; 16]; 16]);
    }
    // Missing edges duplicate DC and lose the tie. For a full block,
    // accumulate the three simple predictions in one pass before trying
    // the plane. The largest possible SAD is 16*16*255 = 65,280.
    let col = top.map(|t| t.map(|v| v as u8)).unwrap_or([dc; 16]);
    let row = left.map(|l| l.map(|v| v as u8)).unwrap_or([dc; 16]);
    let sad = |s: &[u8; 16], r: &[u8; 16]| -> u16 {
        s.iter()
            .zip(r)
            .map(|(&a, &b)| u16::from(a.abs_diff(b)))
            .sum()
    };
    let mut costs = [0u16; 3];
    for (s, h) in src.iter().zip(row) {
        costs[2] += sad(s, &[dc; 16]);
        costs[0] += sad(s, &col);
        costs[1] += sad(s, &[h; 16]);
    }
    let mut mode = 2;
    for i in [0, 1] {
        if costs[i] < costs[mode] {
            mode = i;
        }
    }
    if let (Some(t), Some(l)) = (top, left)
        && costs[mode] != 0
    {
        let slope = |e: Block| {
            let mut v = 8 * (e[15] - corner);
            for i in 1..8 {
                v += i as i32 * (e[7 + i] - e[7 - i]);
            }
            ((5 * v + 32) >> 6) as i16
        };
        let (a, b, c) = (16 * (t[15] + l[15]) as i16, slope(t), slope(l));
        // |b| and |c| <= 717. The unshifted result fits in i16.
        let mut plane = [[0u8; 16]; 16];
        let mut cost = 0u16;
        for (j, (s, dst)) in src.iter().zip(&mut plane).enumerate() {
            let base = a + c * (j as i16 - 7) + 16;
            for (i, p) in dst.iter_mut().enumerate() {
                *p = ((base + b * (i as i16 - 7)) >> 5).clamp(0, 255) as u8;
            }
            cost += sad(s, dst);
        }
        if cost < costs[mode] {
            return (3, plane);
        }
    }
    let best = match mode {
        0 => [col; 16],
        1 => row.map(|v| [v; 16]),
        _ => [[dc; 16]; 16],
    };
    (mode as u8, best)
}

pub(super) struct Residual {
    pub mode: u8,
    pub dc: Block,
    pub ac: bool,
}

impl Component {
    fn predict16(&self, src: &Luma16, [x, y]: [usize; 2]) -> (u8, Luma16) {
        let top = (y > 0).then(|| {
            std::array::from_fn(|i| i32::from(self.pixels[(y - 1) * self.stride + x + i]))
        });
        let left = (x > 0).then(|| {
            std::array::from_fn(|i| i32::from(self.pixels[(y + i) * self.stride + x - 1]))
        });
        let corner = if x > 0 && y > 0 {
            i32::from(self.pixels[(y - 1) * self.stride + x - 1])
        } else {
            128
        };
        predict(src, top, left, corner)
    }

    /// SATD of the prediction a full Intra16x16 trial would use. The outer
    /// neighbours are final before any trial of this macroblock starts.
    pub(super) fn intra16_satd(&self, src: &Luma16, at: [usize; 2]) -> u32 {
        let (_, pred) = self.predict16(src, at);
        self.dsp.satd_16x16(src, &pred).iter().sum()
    }

    pub(super) fn intra16(
        &mut self,
        trial: &LumaTrial,
        [x, y]: [usize; 2],
        q: &Quant,
        levels: &mut [Block; 16],
    ) -> Residual {
        let (mode, pred) = self.predict16(&trial.src, [x, y]);
        let (means, mask) = self
            .dsp
            .intra16_levels(&trial.src, &pred, q.batch(), levels);
        let (dc, scaled) = q.luma_dc(means);
        for (i, (dx, dy)) in LUMA.into_iter().enumerate() {
            let base = scaled[dy + dx / 4];
            let recon = if mask & (1 << i) == 0 {
                [(base + 32) >> 6; 16]
            } else {
                let recon = q.reconstruct(&levels[i], Some(base));
                levels[i] = scan(&levels[i]);
                recon
            };
            self.store(x + dx, y + dy, tile_block(&pred, dx, dy), recon);
            self.modes[(y + dy) / 4 * (self.stride / 4) + (x + dx) / 4] = 2;
        }
        Residual {
            mode,
            dc: scan(&dc),
            ac: mask != 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_prediction_and_edge_availability() {
        let top = std::array::from_fn(|i| 80 + 2 * i as i32);
        let left = std::array::from_fn(|i| 80 + 2 * i as i32);
        let ramp = std::array::from_fn(|j| std::array::from_fn(|i| (82 + 2 * (i + j)) as u8));
        assert_eq!(predict(&ramp, Some(top), Some(left), 78).0, 3);
        let rows = left.map(|v| [v as u8; 16]);
        assert_eq!(predict(&rows, None, Some(left), 128), (1, rows));
        let cols = [top.map(|v| v as u8); 16];
        assert_eq!(predict(&cols, Some(top), None, 128), (0, cols));
        assert_eq!(predict(&ramp, None, None, 128), (2, [[128; 16]; 16]));
    }

    #[test]
    fn prediction_preserves_ties_and_extreme_slopes() {
        let flat = [[128; 16]; 16];
        assert_eq!(
            predict(&flat, Some([128; 16]), Some([128; 16]), 128),
            (2, flat)
        );
        for (lo, hi) in [(0, 255), (255, 0)] {
            let edge = std::array::from_fn(|i| if i < 8 { lo } else { hi });
            let slope = (5 * 36 * (hi - lo) + 32) >> 6;
            let plane = std::array::from_fn(|j| {
                std::array::from_fn(|i| {
                    ((32 * hi + slope * ((i + j) as i32 - 14) + 16) >> 5).clamp(0, 255) as u8
                })
            });
            assert_eq!(predict(&plane, Some(edge), Some(edge), lo), (3, plane));
            let solid = [[hi as u8; 16]; 16];
            assert_eq!(predict(&solid, Some([lo; 16]), Some([lo; 16]), lo).0, 2);
        }
    }

    #[test]
    fn dc_transform_preserves_raster_order_at_low_qp() {
        let q = Quant::new(0);
        let dc = std::array::from_fn(|i| (i as i32 * 31 - 240) * 16);
        let (_, scaled) = q.luma_dc(dc);
        for i in 0..16 {
            assert_eq!((scaled[i] + 32) >> 6, dc[i] / 16);
        }
        for qp in 0..=51 {
            for extreme in [-255 * 16, 255 * 16] {
                let (levels, _) = Quant::new(qp).luma_dc([extreme; 16]);
                assert_eq!(&levels[1..], &[0; 15]);
                assert!(levels[0].abs() <= 6528);
                if qp >= 12 {
                    assert!(levels[0].abs() <= 1632);
                }
                if qp == 0 {
                    assert_eq!(levels[0].abs(), 6528);
                }
            }
        }
    }
}

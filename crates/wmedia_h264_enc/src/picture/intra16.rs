//! Progressive Intra16x16 luma. One prediction per macroblock, followed by
//! sixteen 4x4 transforms with a separate transform of their DC terms.
use super::{Component, LUMA, LumaTrial, Quant, scan, tile_block};
use wmedia_dsp::h264::{Block, Luma16, forward};

fn predict(src: &Luma16, top: Option<Block>, left: Option<Block>, corner: i32) -> (u8, Luma16) {
    let sum = |edge: Block| edge.into_iter().sum::<i32>();
    let dc = match (top, left) {
        (Some(a), Some(b)) => (sum(a) + sum(b) + 16) >> 5,
        (Some(a), None) | (None, Some(a)) => (sum(a) + 8) >> 4,
        _ => 128,
    };
    let mut mode = 2;
    let mut best = [[dc as u8; 16]; 16];
    let sad = |a: &Luma16| {
        src.iter()
            .flatten()
            .zip(a.iter().flatten())
            .map(|(a, b)| u32::from(a.abs_diff(*b)))
            .sum::<u32>()
    };
    let mut cost = sad(&best);
    let mut test = |m, block: Luma16| {
        let error = sad(&block);
        if error < cost {
            mode = m;
            best = block;
            cost = error;
        }
    };
    if let Some(t) = top {
        test(0, [t.map(|v| v as u8); 16]);
    }
    if let Some(l) = left {
        test(1, l.map(|v| [v as u8; 16]));
    }
    if let (Some(t), Some(l)) = (top, left) {
        let slope = |e: Block| {
            let mut v = 8 * (e[15] - corner);
            for i in 1..8 {
                v += i as i32 * (e[7 + i] - e[7 - i]);
            }
            (5 * v + 32) >> 6
        };
        let (a, b, c) = (16 * (t[15] + l[15]), slope(t), slope(l));
        test(
            3,
            std::array::from_fn(|j| {
                std::array::from_fn(|i| {
                    ((a + b * (i as i32 - 7) + c * (j as i32 - 7) + 16) >> 5).clamp(0, 255) as u8
                })
            }),
        );
    }
    (mode, best)
}

pub(super) struct Residual {
    pub mode: u8,
    pub dc: Block,
    pub ac: bool,
}

impl Component {
    pub(super) fn intra16(
        &mut self,
        trial: &LumaTrial,
        [x, y]: [usize; 2],
        q: &Quant,
        levels: &mut [Block; 16],
    ) -> Residual {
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
        let (mode, pred) = predict(&trial.src, top, left, corner);
        let mut means = [0; 16];
        let mut ac = false;
        for (i, (dx, dy)) in LUMA.into_iter().enumerate() {
            let src = tile_block(&trial.src, dx, dy);
            let p = tile_block(&pred, dx, dy);
            let mut coeff = forward(std::array::from_fn(|k| src[k] - p[k]));
            means[dy + dx / 4] = coeff[0];
            coeff[0] = 0;
            levels[i] = q.quantize(coeff);
            ac |= levels[i] != [0; 16];
        }
        let (dc, scaled) = q.luma_dc(means);
        for (i, (dx, dy)) in LUMA.into_iter().enumerate() {
            let recon = q.reconstruct(&levels[i], Some(scaled[dy + dx / 4]));
            self.store(x + dx, y + dy, tile_block(&pred, dx, dy), recon);
            levels[i] = scan(&levels[i]);
            self.modes[(y + dy) / 4 * (self.stride / 4) + (x + dx) / 4] = 2;
        }
        Residual {
            mode,
            dc: scan(&dc),
            ac,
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

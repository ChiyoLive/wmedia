//! Optional P_8x8 sub-macroblocks. Vectors and MVDs use 4x4 raster order.
//! Only successful fine predictions occupy a slot in the picture.
use super::{
    Block, Component, LUMA, LumaTrial, Mv, Picture, Prediction, Shape, decision, tile_block,
};
use wmedia_dsp::h264::satd;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Part {
    #[default]
    Square,
    Rows,
    Columns,
    Cells,
}
impl Part {
    pub fn starts(self) -> &'static [usize] {
        match self {
            Self::Square => &[0],
            Self::Rows => &[0, 4],
            Self::Columns => &[0, 1],
            Self::Cells => &[0, 1, 4, 5],
        }
    }
    fn width(self) -> usize {
        if matches!(self, Self::Columns | Self::Cells) {
            1
        } else {
            2
        }
    }
    fn height(self) -> usize {
        if matches!(self, Self::Rows | Self::Cells) {
            1
        } else {
            2
        }
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Fine {
    pub parts: [Part; 4],
    pub mv: [Mv; 16],
    pub delta: [Mv; 16],
}

pub(super) const BASE: [usize; 4] = [0, 2, 8, 10];

impl LumaTrial {
    pub(super) fn complete_sub(&mut self) {
        for (dx, dy) in LUMA {
            let tile = &self.candidates[self.sub_slots[dy + dx / 4]];
            for (dst, src) in self.pred[dy..dy + 4].iter_mut().zip(&tile[dy..]) {
                dst[dx..dx + 4].copy_from_slice(&src[dx..dx + 4]);
            }
        }
    }
}

impl Fine {
    // Each luma cell maps to 2x2 chroma samples. A shared 4x4 origin
    // keeps the interpolator inside the verified macroblock footprint.
    pub fn chroma(&self, r: &Component, x: usize, y: usize, k: usize) -> Block {
        let base = BASE[k];
        let mut out = [0; 16];
        for &offset in self.parts[k].starts() {
            let samples = r.predict(x, y, self.mv[base + offset], true);
            let start = 2 * (offset % 4) + 8 * (offset / 4);
            let width = self.parts[k].width() * 2;
            for i in 0..self.parts[k].height() * 2 {
                let p = start + 4 * i;
                out[p..p + width].copy_from_slice(&samples[p..p + width]);
            }
        }
        out
    }
}

impl Picture {
    pub(super) fn fine(&self, idx: usize) -> Option<&Fine> {
        let key = self.meta[idx].fine;
        if key == 0 {
            None
        } else {
            Some(&self.subs[usize::from(key) - 1])
        }
    }

    pub(super) fn cell(&self, idx: usize, x: usize, y: usize, coarse: [Mv; 4]) -> Mv {
        if let Some(s) = self.fine(idx) {
            s.mv[4 * y + x]
        } else {
            coarse[y / 2 * 2 + x / 2]
        }
    }

    pub(super) fn delta_cell(&self, idx: usize, x: usize, y: usize) -> Mv {
        if let Some(s) = self.fine(idx) {
            s.delta[4 * y + x]
        } else {
            self.meta[idx].mvd[y / 2 * 2 + x / 2]
        }
    }

    fn sub_predictor(&self, idx: usize, cell: usize, width: usize, done: &Fine) -> Mv {
        let cols = self.y.stride / 16;
        let x = (idx % cols * 4 + cell % 4) as isize;
        let y = (idx / cols * 4 + cell / 4) as isize;
        let order = |i: usize| (i / 8 * 2 + (i % 4) / 2, i / 4 % 2, i % 2);
        let at = |x: isize, y: isize| {
            if x < 0 || y < 0 || x >= 4 * cols as isize {
                return None;
            }
            let (x, y) = (x as usize, y as usize);
            let n = y / 4 * cols + x / 4;
            let k = y % 4 * 4 + x % 4;
            if n < idx {
                Some(
                    self.motion[n].map(|m| (self.cell(n, x % 4, y % 4, m), self.meta[n].reference)),
                )
            } else if n == idx && order(k) < order(cell) {
                Some(Some((done.mv[k], 0)))
            } else {
                None
            }
        };
        let a = at(x - 1, y).flatten();
        let b = at(x, y - 1).flatten();
        let c = at(x + width as isize, y - 1).unwrap_or_else(|| at(x - 1, y - 1).flatten());
        Mv::matching([a, b, c], 0, y == 0)
    }

    // Reuse bounded motion candidates from the coarse search. Do not
    // run a new diamond for every 4x4 cell. Reconstruction RDO decides
    // whether the extra syntax is justified.
    pub(super) fn sub_candidate(
        &self,
        idx: usize,
        p: Prediction<'_>,
        luma: &mut LumaTrial,
        qp: u8,
        extra: u8,
    ) -> Option<Fine> {
        if p.shape == Shape::Whole {
            return None;
        }
        let mut vectors = [Mv::default(); 5];
        let mut slots = [luma.zero_slot; 5];
        let mut count = 1;
        let selected = luma
            .selected
            .expect("split motion requires partition analysis");
        for (v, slot) in p.mv.into_iter().zip(selected) {
            if !vectors[..count].contains(&v) {
                vectors[count] = v;
                slots[count] = slot;
                count += 1;
            }
        }
        if count < 2 {
            return None;
        }
        let price = decision::lambda(qp).max(1);
        let mut result = Fine::default();
        for (q, base) in BASE.into_iter().enumerate() {
            let mut scores = [[0; 4]; 5];
            for (k, &(dx, dy)) in LUMA[q * 4..q * 4 + 4].iter().enumerate() {
                let input = tile_block(&luma.src, dx, dy);
                for (n, &slot) in slots[..count].iter().enumerate() {
                    let pred = tile_block(&luma.candidates[slot], dx, dy);
                    scores[n][k] = satd(std::array::from_fn(|i| input[i] - pred[i]));
                }
            }
            let mut best = u32::MAX;
            let mut winner = result;
            for shape in [Part::Square, Part::Rows, Part::Columns, Part::Cells] {
                let mut trial = result;
                trial.parts[q] = shape;
                let mut cost = price * u32::from(extra) * (shape.starts().len() as u32 - 1);
                for &offset in shape.starts() {
                    let cell = base + offset;
                    let predictor = self.sub_predictor(idx, cell, shape.width(), &trial);
                    let (value, n) = (0..count)
                        .map(|n| {
                            let mut value = decision::bits(vectors[n].minus(predictor)) * price;
                            for j in 0..shape.height() {
                                for i in 0..shape.width() {
                                    value += scores[n][(offset / 4 + j) * 2 + offset % 4 + i];
                                }
                            }
                            (value, n)
                        })
                        .min()
                        .unwrap();
                    cost += value;
                    if cost >= best {
                        break;
                    }
                    for j in 0..shape.height() {
                        for i in 0..shape.width() {
                            let k = cell + 4 * j + i;
                            trial.mv[k] = vectors[n];
                            trial.delta[k] = vectors[n].minus(predictor);
                        }
                    }
                }
                if cost < best {
                    best = cost;
                    winner = trial;
                }
            }
            result = winner;
        }
        if result.parts == [Part::Square; 4] {
            return None;
        }
        // Keep slot indices in the trial only. The stored motion survives
        // the next macroblock, but its prediction cache does not.
        luma.sub_slots = result.mv.map(|v| {
            let n = vectors[..count].iter().position(|&m| m == v).unwrap();
            slots[n]
        });
        Some(result)
    }
}

#[test]
fn mixed_cell_shapes_predict_luma_and_corresponding_chroma() {
    use super::motion::Reference;
    use wmedia_core::Video;
    use wmedia_dsp::h264::DspFns;
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let mut r = Picture::new(size, DspFns::portable());
    for row in r.y.pixels.as_chunks_mut::<32>().0 {
        row[..16].fill(20);
        row[16..].fill(200);
    }
    for row in r.uv[0].pixels.as_chunks_mut::<16>().0 {
        row[..8].fill(60);
        row[8..].fill(140);
    }
    let current = Picture::new(size, DspFns::portable());
    let v = Mv(64, 0);
    let z = Mv::default();
    let p = Prediction {
        reference: &r,
        index: Reference::Implicit,
        mv: [z, v, z, v],
        mvd: [z; 4],
        shape: Shape::Quads,
        skip: z,
        exact_luma: false,
        simple: false,
    };
    let cells = [z, z, z, v, v, v, z, v, z, v, v, v, v, z, v, v];
    let src = std::array::from_fn(|y| {
        std::array::from_fn(|x| {
            if cells[y / 4 * 4 + x / 4] == v {
                200
            } else {
                20
            }
        })
    });
    let mut trial = LumaTrial {
        src,
        zero_slot: 4,
        selected: Some([4, 1, 4, 1]),
        ..Default::default()
    };
    trial.candidates[4] = [[20; 16]; 16];
    trial.candidates[1] = [[200; 16]; 16];
    let fine = current.sub_candidate(0, p, &mut trial, 18, 3).unwrap();
    assert_eq!(
        fine.parts,
        [Part::Rows, Part::Columns, Part::Cells, Part::Square]
    );
    assert_eq!(fine.mv, cells);
    trial.complete_sub();
    assert_eq!(trial.pred, src);
    for (i, base) in BASE.into_iter().enumerate() {
        let chroma = fine.chroma(&r.uv[0], i % 2 * 4, i / 2 * 4, i);
        assert_eq!(
            chroma,
            std::array::from_fn(|j| if cells[base + j / 8 * 4 + j % 4 / 2] == v {
                140
            } else {
                60
            })
        );
    }
}

#[test]
fn fine_search_can_recover_zero_from_a_fractional_neighbour() {
    use super::motion::Reference;
    use wmedia_core::{Plane, Video};
    use wmedia_dsp::h264::DspFns;

    let size = Video {
        width: 48.try_into().unwrap(),
        height: 48.try_into().unwrap(),
    };
    for dsp in [DspFns::portable(), DspFns::detect()] {
        let mut r = Picture::new(size, dsp);
        let mut noise = 17u32;
        for v in r.y.pixels.iter_mut() {
            noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = (noise >> 24) as u8;
        }
        let mut current = Picture::new(size, dsp);
        current.search_policy.satd_refinement = Some(0);
        current.search_policy.subpartition_cost = Some(3);
        let up = Mv(0, -1);
        let down = Mv(0, 1);
        let seed = Prediction {
            reference: &r,
            index: Reference::Implicit,
            mv: [up; 4],
            mvd: [up; 4],
            shape: Shape::Whole,
            skip: down,
            exact_luma: false,
            simple: false,
        };
        // Zero loses every 8x8 contest but predicts the first 4x4 exactly.
        let mut data = r.y.pixels.to_vec();
        let mut cells = [Mv::default(); 16];
        for (dx, dy) in LUMA {
            let v = match (dx, dy) {
                (0, 0) => Mv::default(),
                (0..8, _) => up,
                _ => down,
            };
            cells[dy + dx / 4] = v;
            let block = r.y.predict(16 + dx, 16 + dy, v, false);
            for (i, value) in block.into_iter().enumerate() {
                data[(16 + dy + i / 4) * 48 + 16 + dx + i % 4] = value as u8;
            }
        }
        let plane = Plane {
            data: &data,
            stride: 48,
        };
        let mut trial = LumaTrial::default();
        let coarse = current
            .decide(plane, 4, seed, 18, &mut trial)
            .primary
            .unwrap();
        assert_eq!(coarse.mv, [up, down, up, down]);
        let fine = current.sub_candidate(4, coarse, &mut trial, 18, 3).unwrap();
        assert_eq!(fine.mv, cells);
        trial.pred.fill([255; 16]);
        trial.complete_sub();
        assert_eq!(trial.pred, trial.src);
    }
}

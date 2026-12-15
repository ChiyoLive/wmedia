//! Optional P_8x8 sub-macroblocks. Vectors and MVDs use 4x4 raster order.
//! Only successful fine predictions occupy a slot in the picture.
use super::{Block, Component, LUMA, Luma16, Mv, Picture, Prediction, Shape, decision, tile_block};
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

impl Fine {
    pub fn luma(&self, dst: &mut Luma16, r: &Component, x: usize, y: usize) {
        for (dx, dy) in LUMA {
            let v = self.mv[dy + dx / 4];
            let pred = r.predict(x + dx, y + dy, v, false);
            for (row, samples) in dst[dy..dy + 4].iter_mut().zip(pred.as_chunks::<4>().0) {
                row[dx..dx + 4].copy_from_slice(&samples.map(|v| v as u8));
            }
        }
    }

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
                Some(self.motion[n].map(|m| (self.cell(n, x % 4, y % 4, m), self.meta[n].older)))
            } else if n == idx && order(k) < order(cell) {
                Some(Some((done.mv[k], false)))
            } else {
                None
            }
        };
        let a = at(x - 1, y).flatten();
        let b = at(x, y - 1).flatten();
        let c = at(x + width as isize, y - 1).unwrap_or_else(|| at(x - 1, y - 1).flatten());
        Mv::matching([a, b, c], false, y == 0)
    }

    // Reuse bounded motion candidates from the coarse search. Do not
    // run a new diamond for every 4x4 cell. Reconstruction RDO decides
    // whether the extra syntax is justified.
    pub(super) fn sub_candidate(
        &self,
        idx: usize,
        p: Prediction<'_>,
        src: &Luma16,
        qp: u8,
        extra: u8,
    ) -> Option<Fine> {
        if p.shape == Shape::Whole {
            return None;
        }
        let mut vectors = [Mv::default(); 5];
        let mut count = 1;
        for v in p.mv {
            if !vectors[..count].contains(&v) {
                vectors[count] = v;
                count += 1;
            }
        }
        if count < 2 {
            return None;
        }
        let cols = self.y.stride / 16;
        let (mx, my) = (idx % cols * 16, idx / cols * 16);
        let price = decision::lambda(qp).max(1);
        let mut result = Fine::default();
        for (q, base) in BASE.into_iter().enumerate() {
            let mut scores = [[0; 4]; 5];
            for (n, &v) in vectors[..count].iter().enumerate() {
                for (k, &(dx, dy)) in LUMA[q * 4..q * 4 + 4].iter().enumerate() {
                    let input = tile_block(src, dx, dy);
                    let pred = p.reference.y.predict(mx + dx, my + dy, v, false);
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
        (result.parts != [Part::Square; 4]).then_some(result)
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
    let mut r = Picture::new(size, DspFns::scalar());
    for row in r.y.pixels.as_chunks_mut::<32>().0 {
        row[..16].fill(20);
        row[16..].fill(200);
    }
    for row in r.uv[0].pixels.as_chunks_mut::<16>().0 {
        row[..8].fill(60);
        row[8..].fill(140);
    }
    let current = Picture::new(size, DspFns::scalar());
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
    let fine = current.sub_candidate(0, p, &src, 18, 3).unwrap();
    assert_eq!(
        fine.parts,
        [Part::Rows, Part::Columns, Part::Cells, Part::Square]
    );
    assert_eq!(fine.mv, cells);
    let mut pred = [[0; 16]; 16];
    fine.luma(&mut pred, &r.y, 0, 0);
    assert_eq!(pred, src);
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

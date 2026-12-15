use super::{Component, Picture, Quant};
use wmedia_dsp::h264::deblock;

impl Picture {
    pub(crate) fn filter(&mut self) {
        let cols = self.y.stride / 16;
        let q = |idx: usize| self.meta[idx].qp;
        for idx in 0..self.motion.len() {
            let (x, y) = (idx % cols * 16, idx / cols * 16);
            // Raster macroblock order, vertical edges before horizontal.
            for vertical in [true, false] {
                let across = if vertical { 1 } else { cols };
                let block_step = if vertical { 1 } else { self.y.stride / 4 };
                for edge in (0..16).step_by(4) {
                    // P_Skip has one vector and no residuals. Only external
                    // boundaries can have nonzero filter strength.
                    if edge != 0 && self.meta[idx].skip {
                        break;
                    }
                    // 8×8 transform blocks have no internal 4×4 luma edges.
                    if self.meta[idx].large && edge % 8 != 0 {
                        continue;
                    }
                    if edge == 0 && (if vertical { x } else { y }) == 0 {
                        continue;
                    }
                    let prev = if edge == 0 { idx - across } else { idx };
                    if edge == 0
                        && self.meta[prev].skip
                        && self.meta[idx].skip
                        && self.motion[prev] == self.motion[idx]
                    {
                        continue;
                    }
                    let luma = (q(prev) + q(idx)).div_ceil(2);
                    let chroma = (Quant::chroma_qp(q(prev)) + Quant::chroma_qp(q(idx))).div_ceil(2);
                    for offset in (0..16).step_by(4) {
                        let (dx, dy) = if vertical {
                            (edge, offset)
                        } else {
                            (offset, edge)
                        };
                        let (a, b) = (x + dx, y + dy);
                        let i = b / 4 * (self.y.stride / 4) + a / 4;
                        let base = match (self.motion[prev], self.motion[idx]) {
                            (Some(p), Some(q)) => {
                                let prev_x = (dx + 16 - usize::from(vertical)) % 16;
                                let prev_y = (dy + 16 - usize::from(!vertical)) % 16;
                                let left = self.cell(prev, prev_x / 4, prev_y / 4, p);
                                let right = self.cell(idx, dx / 4, dy / 4, q);
                                u8::from(
                                    self.meta[prev].older != self.meta[idx].older
                                        || left.0.abs_diff(right.0) >= 4
                                        || left.1.abs_diff(right.1) >= 4,
                                )
                            }
                            _ if edge == 0 => 4,
                            _ => 3,
                        };
                        let bs = if base < 2
                            && (self.y.counts[i] != 0 || self.y.counts[i - block_step] != 0)
                        {
                            2
                        } else {
                            base
                        };
                        if bs == 0 {
                            continue;
                        }
                        self.y.edge(a, b, vertical, bs, luma, false);
                        if edge % 8 == 0 {
                            for c in &mut self.uv {
                                c.edge(a / 2, b / 2, vertical, bs, chroma, true);
                            }
                        }
                    }
                }
            }
        }
    }
}

impl Component {
    fn edge(&mut self, x: usize, y: usize, vertical: bool, bs: u8, qp: u8, chroma: bool) {
        if qp < 16 {
            return;
        }
        if !chroma && bs < 4 {
            let start = if vertical {
                y * self.stride + x - 4
            } else {
                (y - 4) * self.stride + x
            };
            self.dsp
                .weak_luma(&mut self.pixels[start..], self.stride, vertical, qp, bs)
                .expect("coded edge extent");
            return;
        }
        let (step, along) = if vertical {
            (1, self.stride)
        } else {
            (self.stride, 1)
        };
        for j in 0..if chroma { 2 } else { 4 } {
            let start = y * self.stride + x + j * along - 4 * step;
            if vertical {
                let line = self.pixels[start..].first_chunk_mut::<8>().unwrap();
                deblock(line, qp, bs, chroma);
            } else {
                let mut line = std::array::from_fn(|i| self.pixels[start + i * step]);
                deblock(&mut line, qp, bs, chroma);
                let margin = if chroma {
                    3
                } else if bs == 4 {
                    1
                } else {
                    2
                };
                for (i, v) in line.into_iter().enumerate().take(8 - margin).skip(margin) {
                    self.pixels[start + i * step] = v;
                }
            }
        }
    }
}

use super::{Component, Picture, Quant};
use wmedia_dsp::h264::deblock;

impl Picture {
    pub(crate) fn filter(&mut self) {
        let cols = self.y.stride / 16;
        let q = |idx: usize| self.meta[idx].qp;
        for idx in 0..self.motion.len() {
            let (x, y) = (idx % cols * 16, idx / cols * 16);
            let uniform =
                self.meta[idx].fine == 0 && self.motion[idx].is_some_and(|v| v == [v[0]; 4]);
            // Raster macroblock order, vertical edges before horizontal.
            for vertical in [true, false] {
                let across = if vertical { 1 } else { cols };
                let block_step = if vertical { 1 } else { self.y.stride / 4 };
                for edge in (0..16).step_by(4) {
                    // With one inter vector and no coded luma, internal
                    // strengths vanish even if chroma carries residuals.
                    if edge != 0
                        && (self.meta[idx].skip || (uniform && self.meta[idx].pattern & 15 == 0))
                    {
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
                    // Chroma QP never exceeds luma QP. Below 16 both
                    // filters are inactive for the entire edge.
                    if luma < 16 {
                        continue;
                    }
                    let chroma = (Quant::chroma_qp(q(prev)) + Quant::chroma_qp(q(idx))).div_ceil(2);
                    let strengths = if edge != 0 && uniform {
                        let stride = self.y.stride / 4;
                        let start = y / 4 * stride + x / 4 + edge / 4 * block_step;
                        let along = if vertical { stride } else { 1 };
                        std::array::from_fn(|k| {
                            let i = start + k * along;
                            if self.y.counts[i] | self.y.counts[i - block_step] == 0 {
                                0
                            } else {
                                2
                            }
                        })
                    } else {
                        std::array::from_fn(|k| {
                            let offset = k * 4;
                            let (dx, dy) = if vertical {
                                (edge, offset)
                            } else {
                                (offset, edge)
                            };
                            let (a, b) = (x + dx, y + dy);
                            let i = b / 4 * (self.y.stride / 4) + a / 4;
                            match (self.motion[prev], self.motion[idx]) {
                                // Residuals take precedence over motion differences.
                                (Some(_), Some(_))
                                    if self.y.counts[i] != 0
                                        || self.y.counts[i - block_step] != 0 =>
                                {
                                    2
                                }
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
                            }
                        })
                    };
                    if strengths == [0; 4] {
                        continue;
                    }
                    let (a, b) = if vertical {
                        (x + edge, y)
                    } else {
                        (x, y + edge)
                    };
                    self.y.edge(a, b, vertical, strengths, luma, false);
                    if edge % 8 == 0 {
                        for c in &mut self.uv {
                            c.edge(a / 2, b / 2, vertical, strengths, chroma, true);
                        }
                    }
                }
            }
        }
    }
}

impl Component {
    fn edge(
        &mut self,
        x: usize,
        y: usize,
        vertical: bool,
        strengths: [u8; 4],
        qp: u8,
        chroma: bool,
    ) {
        if qp < 16 {
            return;
        }
        // Strength four is uniform across an external intra boundary.
        if strengths[0] < 4 {
            let start = if vertical {
                y * self.stride + x - 4
            } else {
                (y - 4) * self.stride + x
            };
            self.dsp
                .weak_edge(
                    &mut self.pixels[start..],
                    self.stride,
                    vertical,
                    qp,
                    strengths,
                    chroma,
                )
                .expect("coded edge extent");
            return;
        }
        debug_assert_eq!(strengths, [4; 4]);
        let (step, along) = if vertical {
            (1, self.stride)
        } else {
            (self.stride, 1)
        };
        for j in 0..if chroma { 8 } else { 16 } {
            let start = y * self.stride + x + j * along - 4 * step;
            if vertical {
                let line = self.pixels[start..].first_chunk_mut::<8>().unwrap();
                deblock(line, qp, 4, chroma);
            } else {
                let mut line = std::array::from_fn(|i| self.pixels[start + i * step]);
                deblock(&mut line, qp, 4, chroma);
                let margin = if chroma { 3 } else { 1 };
                for (i, v) in line.into_iter().enumerate().take(8 - margin).skip(margin) {
                    self.pixels[start + i * step] = v;
                }
            }
        }
    }
}

use super::{Component, Picture, Quant};
use wmedia_dsp::h264::deblock;

impl Picture {
    pub(crate) fn filter(&mut self) {
        let cols = self.y.stride / 16;
        for idx in 0..self.motion.len() {
            let (x, y) = (idx % cols * 16, idx / cols * 16);
            // Raster macroblock order, vertical edges before horizontal.
            self.filter_edges::<true>(idx, x, y, cols);
            self.filter_edges::<false>(idx, x, y, cols);
        }
    }

    // The two passes have different strides and neighbourhoods. Keep the
    // direction constant across a whole macroblock, including chroma.
    fn filter_edges<const VERTICAL: bool>(&mut self, idx: usize, x: usize, y: usize, cols: usize) {
        let vertical = VERTICAL;
        let q = |idx: usize| self.meta[idx].qp;
        let across = if vertical { 1 } else { cols };
        let block_step = if vertical { 1 } else { self.y.stride / 4 };
        // With no coded luma and one motion vector, all internal
        // strengths are zero even if chroma residuals were signalled.
        let fine = self.meta[idx].fine != 0;
        let external_only = self.meta[idx].skip
            || (!fine
                && self.meta[idx].pattern & 15 == 0
                && self.motion[idx].is_some_and(|m| m == [m[0]; 4]));
        for edge in (0..16).step_by(4) {
            if edge != 0 && external_only {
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
            if luma < 16 {
                continue;
            }
            let inter = self.motion[prev].zip(self.motion[idx]);
            let internal = !fine && edge % 8 != 0;
            for offset in (0..16).step_by(4) {
                let (dx, dy) = if vertical {
                    (edge, offset)
                } else {
                    (offset, edge)
                };
                let (a, b) = (x + dx, y + dy);
                let i = b / 4 * (self.y.stride / 4) + a / 4;
                // Intra and nonzero luma take precedence over motion.
                // Only fetch the vectors if they could change the strength.
                let bs = match inter {
                    None if edge == 0 => 4,
                    None => 3,
                    Some(_) if self.y.counts[i] != 0 || self.y.counts[i - block_step] != 0 => 2,
                    // Both blocks belong to the same 8x8 motion partition.
                    Some(_) if internal => continue,
                    Some(_) if self.meta[prev].older != self.meta[idx].older => 1,
                    Some((p, q)) => {
                        let prev_x = (dx + 16 - usize::from(vertical)) % 16;
                        let prev_y = (dy + 16 - usize::from(!vertical)) % 16;
                        let left = self.cell(prev, prev_x / 4, prev_y / 4, p);
                        let right = self.cell(idx, dx / 4, dy / 4, q);
                        u8::from(left.0.abs_diff(right.0) >= 4 || left.1.abs_diff(right.1) >= 4)
                    }
                };
                if bs == 0 {
                    continue;
                }
                self.y.edge::<VERTICAL, false>(a, b, bs, luma);
                if edge % 8 == 0 {
                    for c in &mut self.uv {
                        c.edge::<VERTICAL, true>(a / 2, b / 2, bs, chroma);
                    }
                }
            }
        }
    }
}

impl Component {
    #[inline(always)]
    fn edge<const VERTICAL: bool, const CHROMA: bool>(
        &mut self,
        x: usize,
        y: usize,
        bs: u8,
        qp: u8,
    ) {
        let (vertical, chroma) = (VERTICAL, CHROMA);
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
            if chroma {
                // Only the inner four taps matter for chroma at any strength.
                let mut line = [0; 8];
                for (i, tap) in line.iter_mut().enumerate().take(6).skip(2) {
                    *tap = self.pixels[start + i * step];
                }
                deblock(&mut line, qp, bs, true);
                self.pixels[start + 3 * step] = line[3];
                self.pixels[start + 4 * step] = line[4];
            } else if vertical {
                let line = self.pixels[start..].first_chunk_mut::<8>().unwrap();
                deblock(line, qp, bs, chroma);
            } else {
                let mut line = std::array::from_fn(|i| self.pixels[start + i * step]);
                deblock(&mut line, qp, bs, chroma);
                for (i, v) in line.into_iter().enumerate().take(7).skip(1) {
                    self.pixels[start + i * step] = v;
                }
            }
        }
    }
}

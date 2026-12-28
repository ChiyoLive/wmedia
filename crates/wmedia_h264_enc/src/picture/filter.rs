use super::{Picture, Quant, bipred::Motion};

type BMotion = [Motion; 4];

// Each B list has one reference and the two anchors are distinct. A
// change of active lists or a full-pixel step on either list gives bS=1.
fn b_step(left: Motion, right: Motion) -> bool {
    left.into_iter().zip(right).any(|pair| match pair {
        (Some(a), Some(b)) => a.0.abs_diff(b.0) >= 4 || a.1.abs_diff(b.1) >= 4,
        (None, None) => false,
        _ => true,
    })
}

#[test]
fn b_strength_compares_both_anchors_in_quarter_samples() {
    use super::motion::Mv;
    let zero = Some(Mv::default());
    let both = [zero, zero];
    assert!(!b_step(both, [Some(Mv(3, -3)), Some(Mv(-3, 3))]));
    assert!(b_step(both, [Some(Mv(-4, 0)), zero]));
    assert!(b_step(both, [zero, Some(Mv(0, 4))]));
    assert!(b_step([zero, None], [None, zero]));
    assert!(b_step([None, zero], both));
    assert!(!b_step([None, zero], [None, Some(Mv(-3, 0))]));
}

#[test]
fn inferred_b_motion_filters_internal_edges_and_touching_quadrants() {
    use super::motion::Mv;
    use wmedia_core::Video;
    use wmedia_dsp::h264::DspFns;

    let size = Video {
        width: 32.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let mut picture = Picture::new(size, DspFns::portable());
    for meta in &mut picture.meta {
        meta.qp = 36;
        meta.skip = true;
    }
    for (i, v) in picture.y.pixels.iter_mut().enumerate() {
        *v = if i % 16 < 8 { 100 } else { 108 };
    }
    let a = [Some(Mv(4, 0)), Some(Mv(-4, 0))];
    let b = [Some(Mv(-4, 0)), Some(Mv(4, 0))];
    let field = [a, b, a, b];
    // Equal motion arrays do not imply equal motion across the seam.
    picture.filter_b(1, &field, &field, &field);
    assert!(picture.y.pixels[16] > 100);
    assert!(picture.y.pixels[23] > 100);
    assert!(picture.y.pixels[24] < 108);
}

#[test]
fn skipped_b_quadrants_filter_internal_and_external_motion_steps() {
    use super::motion::Mv;
    use wmedia_core::Video;
    use wmedia_dsp::h264::DspFns;

    let size = Video {
        width: 32.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let mut pic = Picture::new(size, DspFns::portable());
    for meta in &mut pic.meta {
        meta.skip = true;
        meta.qp = 36;
    }
    let zero = [Some(Mv::default()); 2];
    // Identical fields on the two sides of the macroblock boundary
    // still place unlike vectors on the touching quadrants.
    let step = [Some(Mv(4, 0)), Some(Mv(-4, 0))];
    for (field, filtered) in [([zero; 4], false), ([zero, step, zero, step], true)] {
        for (i, v) in pic.y.pixels.iter_mut().enumerate() {
            *v = if i % 16 < 8 { 96 } else { 100 };
        }
        pic.filter_b(0, &field, &field, &field);
        pic.filter_b(1, &field, &field, &field);
        assert_eq!(pic.y.pixels[7] > 96, filtered);
        assert_eq!(pic.y.pixels[15] < 100, filtered);
        assert_eq!(pic.y.pixels[23] > 96, filtered);
    }
}

impl Picture {
    pub(crate) fn filter(&mut self) {
        let cols = self.y.stride / 16;
        for idx in 0..self.motion.len() {
            let (x, y) = (idx % cols * 16, idx / cols * 16);
            // Raster macroblock order, vertical edges before horizontal.
            self.filter_edges::<true>(idx, x, y, cols, None);
            self.filter_edges::<false>(idx, x, y, cols, None);
        }
    }

    // B motion may use either list. Keep both through the filter.
    pub(super) fn filter_b(
        &mut self,
        idx: usize,
        left: &BMotion,
        top: &BMotion,
        current: &BMotion,
    ) {
        let cols = self.y.stride / 16;
        let (x, y) = (idx % cols * 16, idx / cols * 16);
        self.filter_edges::<true>(idx, x, y, cols, Some((left, current)));
        self.filter_edges::<false>(idx, x, y, cols, Some((top, current)));
    }

    // The previous entry in history already belongs to this row. The
    // current entry is still from the row above. At the top and left
    // slice edges the unavailable neighbour is never read.
    pub(super) fn filter_b_delayed(
        &mut self,
        idx: usize,
        col: usize,
        history: &mut [BMotion],
        current: &BMotion,
    ) {
        self.filter_b(idx, &history[col.saturating_sub(1)], &history[col], current);
        history[col] = *current;
    }

    // The two passes have different strides and neighbourhoods. Keep the
    // direction constant across a whole macroblock, including chroma.
    #[inline(always)]
    fn filter_edges<const VERTICAL: bool>(
        &mut self,
        idx: usize,
        x: usize,
        y: usize,
        cols: usize,
        b_motion: Option<(&BMotion, &BMotion)>,
    ) {
        let vertical = VERTICAL;
        let q = |idx: usize| self.meta[idx].qp;
        let across = if vertical { 1 } else { cols };
        let block_step = if vertical { 1 } else { self.y.stride / 4 };
        // With no coded luma and one motion vector, all internal
        // strengths are zero even if chroma residuals were signalled.
        let fine = self.meta[idx].fine != 0;
        // P_Skip has one vector. Temporal B_Skip can infer four
        // different pairs, including steps on the two internal seams.
        let external_only = (self.meta[idx].skip && b_motion.is_none())
            || (!fine
                && !self.meta[idx].b_intra
                && self.meta[idx].pattern & 15 == 0
                && match b_motion {
                    Some((_, m)) => *m == [m[0]; 4],
                    None => self.motion[idx].is_some_and(|m| m == [m[0]; 4]),
                });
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
                && external_only
                && self.meta[prev].skip
                && self.meta[idx].skip
                && b_motion.map_or_else(
                    || self.motion[prev] == self.motion[idx],
                    |(p, q)| external_only && p == q,
                )
            {
                continue;
            }
            let luma = (q(prev) + q(idx)).div_ceil(2);
            let chroma = (Quant::chroma_qp(q(prev)) + Quant::chroma_qp(q(idx))).div_ceil(2);
            if luma < 16 {
                continue;
            }
            let inter = self.motion[prev].zip(self.motion[idx]);
            let strengths = if b_motion.is_none() && inter.is_none()
                || self.meta[idx].b_intra
                || self.meta[prev].b_intra
            {
                [if edge == 0 { 4 } else { 3 }; 4]
            } else {
                let pitch = self.y.stride / 4;
                let first = y / 4 * pitch + x / 4 + edge / 4 * block_step;
                let along = if vertical { pitch } else { 1 };
                let mut bs = std::array::from_fn(|segment| {
                    let i = first + segment * along;
                    2 * u8::from(self.y.counts[i] | self.y.counts[i - block_step] != 0)
                });
                // Adjacent 4×4 segments share the same pair of vectors
                // unless a P block uses subpartitions.
                if b_motion.is_none() && (fine || self.meta[prev].fine != 0) {
                    let (p, q) = inter.unwrap();
                    for (segment, strength) in bs.iter_mut().enumerate() {
                        if *strength == 0 {
                            let (dx, dy) = if vertical {
                                (edge / 4, segment)
                            } else {
                                (segment, edge / 4)
                            };
                            let a = self.cell(
                                prev,
                                (dx + 4 - usize::from(vertical)) % 4,
                                (dy + 4 - usize::from(!vertical)) % 4,
                                p,
                            );
                            let b = self.cell(idx, dx, dy, q);
                            *strength = u8::from(
                                self.meta[prev].reference != self.meta[idx].reference
                                    || a.0.abs_diff(b.0) >= 4
                                    || a.1.abs_diff(b.1) >= 4,
                            );
                        }
                    }
                } else if edge % 8 == 0 {
                    for (half, pair) in bs.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                        if *pair == [2; 2] {
                            continue;
                        }
                        let k = if vertical {
                            half * 2 + edge / 8
                        } else {
                            edge / 4 + half
                        };
                        let adjacent = k ^ if vertical { 1 } else { 2 };
                        let step = if let Some((prev, cur)) = b_motion {
                            let p = if edge == 0 { prev } else { cur };
                            b_step(p[adjacent], cur[k])
                        } else {
                            let (p, q) = inter.unwrap();
                            self.meta[prev].reference != self.meta[idx].reference
                                || p[adjacent].0.abs_diff(q[k].0) >= 4
                                || p[adjacent].1.abs_diff(q[k].1) >= 4
                        };
                        if step {
                            *pair = pair.map(|v| v.max(1));
                        }
                    }
                }
                bs
            };
            if strengths == [0; 4] {
                continue;
            }
            let start = if vertical {
                y * self.y.stride + x + edge - 4
            } else {
                (y + edge - 4) * self.y.stride + x
            };
            self.y
                .dsp
                .luma_edge(
                    &mut self.y.pixels[start..],
                    self.y.stride,
                    vertical,
                    luma,
                    strengths,
                )
                .expect("coded luma edge extent");
            // Both chroma planes use the same strengths. An intra
            // boundary is strong along its entire eight-sample span.
            if edge % 8 == 0 && chroma >= 16 {
                for c in &mut self.uv {
                    let start = if vertical {
                        y / 2 * c.stride + (x + edge) / 2 - 2
                    } else {
                        ((y + edge) / 2 - 2) * c.stride + x / 2
                    };
                    c.dsp
                        .chroma_edge(
                            &mut c.pixels[start..],
                            c.stride,
                            vertical,
                            chroma,
                            strengths,
                        )
                        .expect("coded chroma edge extent");
                }
            }
        }
    }
}

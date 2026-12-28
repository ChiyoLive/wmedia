//! Test the decoder's inferred P_Skip vector before the full motion search.
use super::{Component, LUMA, Picture, Quant, decision, motion::Mv, tile_block};
use crate::tuning::MovingSkip;
use wmedia_core::Plane;

impl Picture {
    pub(super) fn early_skip(
        &mut self,
        reference: &Self,
        planes: [Plane<'_>; 3],
        idx: usize,
        qp: u8,
        min_mse: u32,
    ) -> Option<Mv> {
        self.probe_skip(reference, planes, idx, qp, min_mse, 0)
            .map(|(mv, _)| mv)
    }

    // Return the same visible-sample SSE used by the skip RDO comparison.
    pub(super) fn probe_skip(
        &mut self,
        reference: &Self,
        planes: [Plane<'_>; 3],
        idx: usize,
        qp: u8,
        min_mse: u32,
        repeat_mse: u32,
    ) -> Option<(Mv, u32)> {
        self.probe_skip_cached(reference, planes, idx, qp, min_mse, repeat_mse, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn probe_skip_cached(
        &mut self,
        reference: &Self,
        planes: [Plane<'_>; 3],
        idx: usize,
        qp: u8,
        min_mse: u32,
        repeat_mse: u32,
        trial: Option<&mut super::LumaTrial>,
    ) -> Option<(Mv, u32)> {
        let cols = self.y.stride / 16;
        let (x, y) = (idx % cols * 16, idx / cols * 16);
        // A zero left or upper neighbour forces a zero skip vector. Avoid
        // computing a three-way median for runs of stationary macroblocks.
        let zero = Mv::default();
        let mv = if x == 0
            || y == 0
            || (self.meta[idx - 1].reference == 0
                && self.motion[idx - 1].is_some_and(|v| v[1] == zero))
            || (self.meta[idx - cols].reference == 0
                && self.motion[idx - cols].is_some_and(|v| v[2] == zero))
        {
            zero
        } else {
            self.predictors(idx).1
        };
        let cropped = x + 16 > self.y.width || y + 16 > self.y.height;
        if cropped && mv != zero {
            return None;
        }
        let (rx, ry) = (
            4 * x as i32 + mv.0,
            4 * (y + reference.y.origin) as i32 + mv.1,
        );
        if !(0..=4 * (self.y.stride as i32 - 16)).contains(&rx)
            || !(0..=4 * (reference.y.rows as i32 - 16)).contains(&ry)
            || !reference.valid_phase(ry)
        {
            return None;
        }
        let probe_qp = if !self.high && qp < 46 {
            qp.saturating_sub(self.search_policy.simple_skip_discount)
        } else {
            qp
        };
        let budget = decision::lambda(probe_qp).pow(2)
            / if self.quiet && mv == Mv::default() {
                2
            } else {
                8
            };
        // Avoid accepting visible motion as quantization noise. At very
        // low Baseline rates, retain a way to shed CAVLC signalling cost.
        let budget = if self.quiet || (!self.high && qp == 51) {
            budget
        } else if !self.high && qp >= 46 {
            self.search_policy.coarse.map_or(budget, |p| {
                budget.min(24 + u32::from(p.skip_growth) * u32::from(qp - 44).pow(2))
            })
        } else if self.high {
            budget.min(16)
        } else {
            budget.min(24)
        };
        // Use the extra allowance only for the same location in the
        // reconstructed anchor. Moving P_Skip would copy unrelated
        // pixels even when the source tiles at this position match.
        let budget = budget
            .max(min_mse)
            .max(if mv == zero { repeat_mse } else { 0 });
        let moving = self
            .search_policy
            .moving_skip
            .filter(|_| !self.high && qp < 46 && !cropped && !self.quiet && mv != zero);
        let price = decision::lambda(qp);
        let allowance = |scale| budget.max((price * price * u32::from(scale) + 128) >> 8);
        // Only expand the probe in a run of skips. A missing neighbour
        // at a slice edge is neutral. Require a stationary reference MB
        // and the decoder's actual zero skip vector, even at a boundary.
        let residual = self.search_policy.residual_skip
            && !self.high
            && qp < 46
            && !cropped
            && mv == zero
            && reference.meta[idx].skip
            && (x == 0 || self.meta[idx - 1].skip)
            && (y == 0 || self.meta[idx - cols].skip)
            && reference.motion[idx] == Some([zero; 4]);
        // These looser MSE bounds only limit work. Above the original
        // allowance, check the surviving levels before accepting a skip.
        let luma = if residual {
            budget.max(2 * price * price)
        } else {
            moving.map_or(budget, |p| allowance(p.luma))
        };
        // A failed probe may write inside the current macroblock. The normal
        // path reconstructs it in full and only reads completed neighbours.
        let mut sse = if (mv.0 | mv.1) & 3 != 0
            && let Some(trial) = trial
        {
            reference
                .y
                .dsp
                .luma_16x16(
                    reference.y.coded(),
                    [rx as usize, ry as usize],
                    &mut trial.skip_pred,
                )
                .expect("validated skip");
            trial.skip_mv = Some(mv);
            self.y.test_block::<16>(
                planes[0],
                [x, y],
                Plane {
                    data: trial.skip_pred.as_flattened(),
                    stride: 16,
                },
                256 * luma,
            )?
        } else {
            self.y
                .probe::<16>(&reference.y, planes[0], [x, y], mv, luma)?
        };
        if let Some(p) = moving
            && !self.y.check_tile_bias(planes[0], x, y, price, p)
        {
            return None;
        }
        if residual && sse > 256 * budget && !self.empty_luma(planes[0], x, y, qp, price) {
            return None;
        }
        let chroma = if residual {
            budget.max(price * price / 2)
        } else {
            moving.map_or(budget, |p| allowance(p.chroma))
        };
        let mut check_chroma = false;
        for i in 0..2 {
            let error = self.uv[i].probe::<8>(
                &reference.uv[i],
                planes[i + 1],
                [x / 2, y / 2],
                mv,
                chroma,
            )?;
            sse += error;
            check_chroma |= error > 64 * budget;
        }
        if residual && check_chroma {
            let q = Quant::new(Quant::chroma_qp(qp));
            for (c, plane) in self.uv.iter().zip(&planes[1..]) {
                let (src, pred) = c.probe_tiles(*plane, x / 2, y / 2);
                let (dc, mask) = c
                    .dsp
                    .chroma_levels(&src, &pred, q.batch(), &mut [[0; 16]; 4]);
                if mask != 0 || q.chroma_dc(dc).0 != [0; 4] {
                    return None;
                }
            }
        }
        self.clear_inter(x, y);
        Some((mv, sse))
    }

    /// Inferred zero coefficients, including the luma prediction modes
    /// consulted by a later intra neighbour. Motion is committed separately.
    pub(super) fn clear_inter(&mut self, x: usize, y: usize) {
        self.y.clear_counts(x, y, 16);
        for row in 0..4 {
            let start = (y / 4 + row) * (self.y.stride / 4) + x / 4;
            self.y.modes[start..start + 4].fill(2);
        }
        for plane in &mut self.uv {
            plane.clear_counts(x / 2, y / 2, 8);
        }
    }

    // A block with nonzero quantized coefficients can still be discarded
    // by the regular 4×4 inter decision. Use the same price and inverse
    // transform. The trial QP may differ from the last coded block's QP.
    fn empty_luma(&self, plane: Plane<'_>, x: usize, y: usize, qp: u8, price: u32) -> bool {
        let (src, pred) = self.y.probe_tiles(plane, x, y);
        let q = Quant::new(qp);
        let mut levels = [[0; 16]; 16];
        let mut mask = self.y.dsp.inter_levels(&src, &pred, q.batch(), &mut levels);
        let cost = self.inter4_cost(price);
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let (dx, dy) = LUMA[i];
            let a = tile_block(&src, dx, dy);
            let b = tile_block(&pred, dx, dy);
            let residual = std::array::from_fn(|j| a[j] - b[j]);
            if !decision::discard(residual, q.reconstruct(&levels[i], None), &levels[i], cost) {
                return false;
            }
        }
        true
    }
}

impl Component {
    // The probe has already written the inferred prediction. This path
    // is restricted to complete 16×16 luma and 8×8 chroma tiles.
    fn probe_tiles<const N: usize>(
        &self,
        src: Plane<'_>,
        x: usize,
        y: usize,
    ) -> ([[u8; N]; N], [[u8; N]; N]) {
        let tile = |data: &[u8], stride| {
            std::array::from_fn(|i| *data[(y + i) * stride + x..].first_chunk().unwrap())
        };
        (tile(src.data, src.stride), tile(&self.pixels, self.stride))
    }

    // The probe has already written the decoder's exact prediction. A small
    // block MSE can hide a localized change or a drift across many tiles.
    fn check_tile_bias(
        &self,
        src: Plane<'_>,
        x: usize,
        y: usize,
        price: u32,
        policy: MovingSkip,
    ) -> bool {
        let mut energy = 0;
        for top in (y..y + 16).step_by(4) {
            let mut columns = [0i16; 16];
            for row in top..top + 4 {
                let a = &src.data[row * src.stride + x..][..16];
                let b = &self.pixels[row * self.stride + x..][..16];
                for i in 0..16 {
                    columns[i] += i16::from(a[i]) - i16::from(b[i]);
                }
            }
            for tile in columns.as_chunks::<4>().0 {
                // The largest tile sum is 16 × 255.
                let dc = u32::from(tile.iter().sum::<i16>().unsigned_abs());
                if dc > price * u32::from(policy.peak) {
                    return false;
                }
                energy += dc * dc;
            }
        }
        energy <= price * price * u32::from(policy.energy)
    }

    fn probe<const N: usize>(
        &mut self,
        reference: &Self,
        src: Plane<'_>,
        [x, y]: [usize; 2],
        mv: Mv,
        budget: u32,
    ) -> Option<u32> {
        let scale = if N == 16 { 4 } else { 8 };
        let mut error = 0;
        let limit = (N * N) as u32 * budget;
        if (mv.0 | mv.1) & (scale - 1) == 0 {
            let (rx, ry) = (
                (x as i32 + mv.0 / scale) as usize,
                ((y + reference.origin) as i32 + mv.1 / scale) as usize,
            );
            let w = N.min(self.width - x);
            let h = N.min(self.height - y);
            if w < N || h < N {
                // Only the visible samples contribute to error. Copy the
                // full reference footprint, including decoder crop padding.
                for j in 0..N {
                    let b = &reference.pixels.data[(ry + j) * reference.stride + rx..][..N];
                    if j < h {
                        let a = &src.data[(y + j) * src.stride + x..][..w];
                        error += a
                            .iter()
                            .zip(b)
                            .map(|(&a, &b)| u32::from(a.abs_diff(b)).pow(2))
                            .sum::<u32>();
                        if error > budget * (w * h) as u32 {
                            return None;
                        }
                    }
                    self.pixels[(y + j) * self.stride + x..][..N].copy_from_slice(b);
                }
                return Some(error);
            }
            self.test_block::<N>(
                src,
                [x, y],
                Plane {
                    data: &reference.pixels.data[ry * reference.stride + rx..],
                    stride: reference.stride,
                },
                limit,
            )
        } else if N == 16 {
            let mut pred = [[0; 16]; 16];
            let pos = [
                (x as i32 * 4 + mv.0) as usize,
                ((y + reference.origin) as i32 * 4 + mv.1) as usize,
            ];
            reference
                .dsp
                .luma_16x16(reference.coded(), pos, &mut pred)
                .expect("validated skip");
            self.test_block::<16>(
                src,
                [x, y],
                Plane {
                    data: pred.as_flattened(),
                    stride: 16,
                },
                limit,
            )
        } else {
            // A fractional skip vector requires an uncropped block.
            let pred = reference.predict_chroma_mb(x, y, mv);
            self.test_block::<8>(
                src,
                [x, y],
                Plane {
                    data: pred.as_flattened(),
                    stride: 8,
                },
                limit,
            )
        }
    }

    #[inline]
    pub(super) fn probe_rows<const N: usize>(
        &mut self,
        src: Plane<'_>,
        x: usize,
        y: usize,
        pred: &[[u8; N]; N],
        limit: u32,
    ) -> bool {
        self.test_block::<N>(
            src,
            [x, y],
            Plane {
                data: pred.as_flattened(),
                stride: N,
            },
            limit,
        )
        .is_some()
    }

    fn test_block<const N: usize>(
        &mut self,
        src: Plane<'_>,
        [x, y]: [usize; 2],
        pred: Plane<'_>,
        limit: u32,
    ) -> Option<u32> {
        let origin = Plane {
            data: &src.data[y * src.stride + x..],
            stride: src.stride,
        };
        let dst = &mut self.pixels[y * self.stride + x..];
        let value = self
            .dsp
            .block_error::<N>(origin, pred, Some((dst, self.stride)), limit)?;
        (value <= limit).then_some(value)
    }
}

#[test]
fn stationary_probe_checks_discard_price_and_both_chroma_planes() {
    use wmedia_dsp::h264::DspFns;
    let size = wmedia_core::Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    for dsp in [DspFns::portable(), DspFns::detect()] {
        let mut current = Picture::new(size, dsp);
        let mut reference = Picture::new(size, dsp);
        reference.y.pixels.fill(100);
        for c in &mut reference.uv {
            c.pixels.fill(100);
        }
        let zero = Some([Mv::default(); 4]);
        reference.motion.fill(zero);
        current.motion.fill(zero);
        current.search_policy.simple_skip_discount = 12;
        let probe = |p: &mut Picture, r: &Picture, i, y, u, v| {
            let src = [y; 36 * 32];
            let a = [u; 20 * 16];
            let b = [v; 20 * 16];
            p.early_skip(
                r,
                [
                    Plane {
                        data: &src,
                        stride: 36,
                    },
                    Plane {
                        data: &a,
                        stride: 20,
                    },
                    Plane {
                        data: &b,
                        stride: 20,
                    },
                ],
                i,
                30,
                0,
            )
        };
        let skip = Some(Mv::default());
        reference.meta[0].skip = true;
        assert_eq!(probe(&mut current, &reference, 0, 101, 100, 100), None);
        current.search_policy.residual_skip = true;
        assert_eq!(probe(&mut current, &reference, 0, 101, 100, 100), skip);
        // The lower-right block needs the collocated, upper and left skips.
        reference.meta[3].skip = true;
        current.meta[1].skip = true;
        assert_eq!(probe(&mut current, &reference, 3, 101, 100, 100), None);
        current.meta[2].skip = true;
        reference.motion[3] = Some([Mv(4, 0); 4]);
        assert_eq!(probe(&mut current, &reference, 3, 101, 100, 100), None);
        reference.motion[3] = zero;
        // Each change fits the expanded MSE bound. DC survives in Y, U
        // or V and must still cause a normal search.
        for [y, u, v] in [[110, 100, 100], [101, 105, 100], [101, 100, 95]] {
            assert_eq!(probe(&mut current, &reference, 3, y, u, v), None);
        }
        // A smaller luma DC level is discarded at the normal price.
        assert_eq!(probe(&mut current, &reference, 3, 104, 101, 99), skip);
        assert_eq!(current.y.pixels[31 * 32 + 31], 100);
        for c in &current.uv {
            assert_eq!(c.pixels[15 * 16 + 15], 100);
        }
        current.search_policy.inter4_price = 0;
        assert_eq!(probe(&mut current, &reference, 3, 104, 101, 99), None);
        current.high = true;
        assert_eq!(probe(&mut current, &reference, 3, 104, 100, 100), None);
    }
}

#[test]
fn moving_skip_checks_local_bias_drift_and_both_chroma_planes() {
    let size = wmedia_core::Video {
        width: 48.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::portable();
    let mut current = Picture::new(size, dsp);
    let mut reference = Picture::new(size, dsp);
    reference.y.pixels.fill(128);
    let mv = Mv(4, 0);
    current.motion.fill(Some([mv; 4]));
    current.search_policy.simple_skip_discount = 12;
    let mut pixels = [128u8; 52 * 32];
    for row in pixels.as_chunks_mut::<52>().0 {
        for pair in row[..48].as_chunks_mut::<2>().0 {
            pair.copy_from_slice(&[124, 132]);
        }
    }
    let probe = |p: &mut Picture, data: &[u8], idx, u, v| {
        let luma = Plane { data, stride: 52 };
        let u = [u; 24 * 16];
        let v = [v; 24 * 16];
        p.early_skip(
            &reference,
            [
                luma,
                Plane {
                    data: &u,
                    stride: 24,
                },
                Plane {
                    data: &v,
                    stride: 24,
                },
            ],
            idx,
            30,
            0,
        )
    };
    assert_eq!(probe(&mut current, &pixels, 4, 0, 0), None);
    current.search_policy.moving_skip = Some(MovingSkip::default());
    // QP 30 gives price 8. Alternating errors cancel in each tile.
    assert_eq!(probe(&mut current, &pixels, 4, 4, 4), Some(mv));
    assert_eq!(probe(&mut current, &pixels, 4, 5, 0), None);
    assert_eq!(probe(&mut current, &pixels, 4, 0, 5), None);
    // Top left infers zero motion, so it retains the original budget.
    assert_eq!(probe(&mut current, &pixels, 0, 0, 0), None);
    for row in &mut pixels.as_chunks_mut::<52>().0[16..20] {
        row[16..20].fill(132);
    }
    // One tile exceeds the peak limit while total energy stays low.
    assert_eq!(probe(&mut current, &pixels, 4, 0, 0), None);
    // Uniform drift stays below the peak limit but exceeds total energy.
    pixels.fill(130);
    assert_eq!(probe(&mut current, &pixels, 4, 0, 0), None);
}

#[test]
fn discount_tightens_skip_except_for_coarse_retries() {
    let size = wmedia_core::Video {
        width: 16.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::portable();
    let mut current = Picture::new(size, dsp);
    let reference = Picture::new(size, dsp);
    let planes = [Plane {
        data: &[3; 256],
        stride: 16,
    }; 3];
    assert!(current.early_skip(&reference, planes, 0, 32, 0).is_some());
    current.search_policy.simple_skip_discount = 12;
    assert!(current.early_skip(&reference, planes, 0, 32, 0).is_none());
    current.search_policy.simple_skip_discount = 51;
    assert!(current.early_skip(&reference, planes, 0, 46, 0).is_some());
}

#[test]
fn skip_requires_both_chroma_planes_and_copies_reference() {
    let size = wmedia_core::Video {
        width: 16.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::portable();
    let mut decoded = Picture::new(size, dsp);
    let mut reference = Picture::new(size, dsp);
    reference.y.pixels.fill(100);
    let y = Plane {
        data: &[101; 256],
        stride: 16,
    };
    let u = Plane {
        data: &[0; 64],
        stride: 8,
    };
    let v = Plane {
        data: &[120; 64],
        stride: 8,
    };
    assert_eq!(decoded.early_skip(&reference, [y, u, v], 0, 30, 0), None);
    assert_eq!(decoded.early_skip(&reference, [y, u, u], 0, 0, 0), None);
    assert_eq!(
        decoded.early_skip(&reference, [y, u, u], 0, 30, 0),
        Some(Mv::default())
    );
    assert_eq!(decoded.y.pixels, reference.y.pixels);
}

#[test]
fn a_repeat_does_not_expand_the_allowance_for_a_moving_skip() {
    let size = wmedia_core::Video {
        width: 64.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::portable();
    let mut current = Picture::new(size, dsp);
    let mut reference = Picture::new(size, dsp);
    current.high = true;
    current.independent = true;
    reference.y.pixels.fill(80);
    for plane in &mut reference.uv {
        plane.pixels.fill(80);
    }
    let y = Plane {
        data: &[90; 64 * 32],
        stride: 64,
    };
    let c = Plane {
        data: &[80; 32 * 16],
        stride: 32,
    };
    let planes = [y, c, c];
    let idx = 5;
    assert_eq!(current.probe_skip(&reference, planes, idx, 28, 0, 0), None);
    let (mv, _) = current
        .probe_skip(&reference, planes, idx, 28, 0, 144)
        .unwrap();
    assert_eq!(mv, Mv::default());
    for i in [1, 2, 4] {
        current.motion[i] = Some([Mv(4, 0); 4]);
    }
    assert_eq!(current.predictors(idx).1, Mv(4, 0));
    assert_eq!(
        current.probe_skip(&reference, planes, idx, 28, 0, 144),
        None
    );
}

#[test]
fn quiet_band_still_checks_local_motion_and_chroma() {
    let size = wmedia_core::Video {
        width: 64.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::portable();
    let mut current = Picture::new(size, dsp);
    current.independent = true;
    let mut reference = Picture::new(size, dsp);
    let luma = Plane {
        data: &[4; 64 * 32],
        stride: 64,
    };
    let chroma = Plane {
        data: &[0; 32 * 16],
        stride: 32,
    };
    current.prepare_motion(luma, &reference, false);
    assert!(current.quiet);
    let change = Plane {
        data: &[120; 32 * 16],
        stride: 32,
    };
    assert!(
        current
            .early_skip(&reference, [luma, chroma, change], 0, 30, 0)
            .is_none()
    );
    assert!(
        current
            .early_skip(&reference, [luma, chroma, chroma], 0, 30, 0)
            .is_some()
    );
    current.prepare_motion(
        Plane {
            data: &[32; 64 * 32],
            stride: 64,
        },
        &reference,
        false,
    );
    assert!(!current.quiet);
    let quantized = Plane {
        data: &[12; 64 * 32],
        stride: 64,
    };
    current.prepare_motion(quantized, &reference, false);
    assert!(!current.quiet);
    for block in &mut reference.meta {
        block.qp = 34;
    }
    current.prepare_motion(quantized, &reference, false);
    assert!(current.quiet);
    current.prepare_motion(
        Plane {
            data: &[17; 64 * 32],
            stride: 64,
        },
        &reference,
        false,
    );
    assert!(!current.quiet);
    assert!(
        current
            .early_skip(&reference, [luma, chroma, chroma], 0, 30, 0)
            .is_none()
    );
}

#[test]
fn cropped_skip_checks_last_visible_chroma_and_copies_padding() {
    let size = wmedia_core::Video {
        width: 18.try_into().unwrap(),
        height: 18.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::portable();
    let mut picture = Picture::new(size, dsp);
    let mut reference = Picture::new(size, dsp);
    reference.y.pixels.fill(90);
    reference.uv[1].pixels.fill(128);
    let y = Plane {
        data: &[90; 18 * 18],
        stride: 18,
    };
    let u = Plane {
        data: &[0; 9 * 9],
        stride: 9,
    };
    let mut pixels = [128; 9 * 9];
    pixels[80] = 0;
    assert!(
        picture
            .early_skip(
                &reference,
                [
                    y,
                    u,
                    Plane {
                        data: &pixels,
                        stride: 9
                    }
                ],
                3,
                24,
                0
            )
            .is_none()
    );
    pixels[80] = 128;
    assert_eq!(
        picture.early_skip(
            &reference,
            [
                y,
                u,
                Plane {
                    data: &pixels,
                    stride: 9
                }
            ],
            3,
            24,
            0
        ),
        Some(Mv::default())
    );
    assert_eq!(picture.y.pixels.last(), Some(&90));
    assert_eq!(picture.uv[1].pixels.last(), Some(&128));
}

#[test]
fn coarse_quantization_does_not_hide_motion_in_high_profile() {
    let size = wmedia_core::Video {
        width: 16.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::portable();
    let reference = Picture::new(size, dsp);
    let mut picture = Picture::new(size, dsp);
    picture.high = true;
    let y = Plane {
        data: &[12; 256],
        stride: 16,
    };
    let uv = Plane {
        data: &[0; 64],
        stride: 8,
    };
    assert_eq!(picture.early_skip(&reference, [y, uv, uv], 0, 48, 0), None);
    assert_eq!(
        picture.early_skip(&reference, [y, uv, uv], 0, 48, 144),
        Some(Mv::default())
    );
    picture.high = false;
    assert_eq!(
        picture.early_skip(&reference, [y, uv, uv], 0, 48, 0),
        Some(Mv::default())
    );
}

#[test]
fn high_quiet_probe_requires_stationary_frame_and_sparse_changes() {
    let size = wmedia_core::Video {
        width: 64.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::portable();
    let mut current = Picture::new(size, dsp);
    current.independent = true;
    current.high = true;
    let reference = Picture::new(size, dsp);
    let mut pixels = [0; 64 * 32];
    let still = Plane {
        data: &pixels,
        stride: 64,
    };
    current.prepare_motion(still, &reference, false);
    assert!(!current.quiet);
    current.prepare_motion(still, &reference, true);
    assert!(current.quiet);
    pixels[0] = 255;
    current.prepare_motion(
        Plane {
            data: &pixels,
            stride: 64,
        },
        &reference,
        true,
    );
    assert!(current.quiet);
    pixels[..64 * 8].fill(255);
    current.prepare_motion(
        Plane {
            data: &pixels,
            stride: 64,
        },
        &reference,
        true,
    );
    assert!(!current.quiet);
}

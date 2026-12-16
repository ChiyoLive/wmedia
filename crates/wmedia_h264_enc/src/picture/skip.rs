//! Test the decoder's inferred P_Skip vector before the full motion search.
use super::{Component, Picture, decision, motion::Mv};
use crate::tuning::MovingSkip;
use wmedia_core::Plane;

impl Picture {
    #[cfg(test)]
    fn early_skip(
        &mut self,
        reference: &Self,
        planes: [Plane<'_>; 3],
        idx: usize,
        qp: u8,
        min_mse: u32,
    ) -> Option<Mv> {
        self.probe_skip(
            reference,
            planes,
            idx,
            qp,
            min_mse,
            &mut super::LumaTrial::default(),
        )
    }

    pub(super) fn probe_skip(
        &mut self,
        reference: &Self,
        planes: [Plane<'_>; 3],
        idx: usize,
        qp: u8,
        min_mse: u32,
        trial: &mut super::LumaTrial,
    ) -> Option<Mv> {
        let cols = self.y.stride / 16;
        let (x, y) = (idx % cols * 16, idx / cols * 16);
        // A zero left or upper neighbour forces a zero skip vector. Avoid
        // computing a three-way median for runs of stationary macroblocks.
        let zero = Mv::default();
        let mv = if x == 0
            || y == 0
            || (!self.meta[idx - 1].older && self.motion[idx - 1].is_some_and(|v| v[1] == zero))
            || (!self.meta[idx - cols].older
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
            budget.min(u32::from(self.search_policy.high_skip_cap))
        } else {
            budget.min(24)
        };
        let budget = budget.max(min_mse);
        let moving = self
            .search_policy
            .moving_skip
            .filter(|_| !self.high && qp < 46 && !cropped && !self.quiet && mv != zero);
        let price = decision::lambda(qp);
        let allowance = |scale| budget.max((price * price * u32::from(scale) + 128) >> 8);
        let luma = moving.map_or(budget, |p| allowance(p.luma));
        // A failed probe may write inside the current macroblock. The normal
        // path reconstructs it in full and only reads completed neighbours.
        if (mv.0 | mv.1) & 3 != 0 {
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
            if !self
                .y
                .probe_rows(planes[0], x, y, &trial.skip_pred, 256 * luma)
            {
                return None;
            }
        } else if !self
            .y
            .probe::<16>(&reference.y, planes[0], [x, y], mv, luma)
        {
            return None;
        }
        if let Some(p) = moving
            && !self.y.check_tile_bias(planes[0], x, y, price, p)
        {
            return None;
        }
        let chroma = moving.map_or(budget, |p| allowance(p.chroma));
        for i in 0..2 {
            if !self.uv[i].probe::<8>(&reference.uv[i], planes[i + 1], [x / 2, y / 2], mv, chroma) {
                return None;
            }
        }
        self.y.clear_counts(x, y, 16);
        for row in 0..4 {
            let start = (y / 4 + row) * (self.y.stride / 4) + x / 4;
            self.y.modes[start..start + 4].fill(2);
        }
        for plane in &mut self.uv {
            plane.clear_counts(x / 2, y / 2, 8);
        }
        Some(mv)
    }
}

impl Component {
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
    ) -> bool {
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
                            return false;
                        }
                    }
                    self.pixels[(y + j) * self.stride + x..][..N].copy_from_slice(b);
                }
                return true;
            }
            let mut sums = [0u32; N];
            for j in 0..N {
                let a = &src.data[(y + j) * src.stride + x..][..N];
                let b = &reference.pixels.data[(ry + j) * reference.stride + rx..][..N];
                for i in 0..N {
                    sums[i] += u32::from(a[i].abs_diff(b[i])).pow(2);
                }
                if j == 1 && sums.iter().sum::<u32>() > limit {
                    return false;
                }
                self.pixels[(y + j) * self.stride + x..][..N].copy_from_slice(b);
            }
            return sums.iter().sum::<u32>() <= limit;
        }
        // Fractional luma went through the trial cache in probe_skip.
        debug_assert_eq!(N, 8);
        let pos = [
            (x as i32 * scale + mv.0) as usize,
            ((y + reference.origin) as i32 * scale + mv.1) as usize,
        ];
        let pred = reference
            .dsp
            .chroma_8x8(reference.coded(), pos)
            .expect("validated skip");
        self.probe_rows(src, x, y, &pred, limit)
    }

    pub(super) fn probe_rows<const N: usize>(
        &mut self,
        src: Plane<'_>,
        x: usize,
        y: usize,
        pred: &[[u8; N]; N],
        limit: u32,
    ) -> bool {
        let mut error = 0;
        for (j, line) in pred.iter().enumerate() {
            let row = &src.data[(y + j) * src.stride + x..][..N];
            error += row
                .iter()
                .zip(line)
                .map(|(&a, &b)| u32::from(a.abs_diff(b)).pow(2))
                .sum::<u32>();
            if error > limit {
                return false;
            }
            let start = (y + j) * self.stride + x;
            self.pixels[start..start + N].copy_from_slice(line);
        }
        true
    }
}

#[test]
fn moving_skip_checks_local_bias_drift_and_both_chroma_planes() {
    let size = wmedia_core::Video {
        width: 48.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::scalar();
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
    let dsp = wmedia_dsp::h264::DspFns::scalar();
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
    let dsp = wmedia_dsp::h264::DspFns::scalar();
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
fn quiet_band_still_checks_local_motion_and_chroma() {
    let size = wmedia_core::Video {
        width: 64.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::scalar();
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
    let dsp = wmedia_dsp::h264::DspFns::scalar();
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
    let dsp = wmedia_dsp::h264::DspFns::scalar();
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
    let dsp = wmedia_dsp::h264::DspFns::scalar();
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

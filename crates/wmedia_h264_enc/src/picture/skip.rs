//! Test the decoder's inferred P_Skip vector before the full motion search.
use super::{Component, Picture, decision, motion::Mv};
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
            budget.min(16)
        } else {
            budget.min(24)
        };
        let budget = budget.max(min_mse);
        // A failed probe may write inside the current macroblock. The normal
        // path reconstructs it in full and only reads completed neighbours.
        if !self
            .y
            .probe::<16>(&reference.y, planes[0], [x, y], mv, budget)
        {
            return None;
        }
        for i in 0..2 {
            if !self.uv[i].probe::<8>(&reference.uv[i], planes[i + 1], [x / 2, y / 2], mv, budget) {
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
            for (j, line) in pred.iter().enumerate() {
                let start = (y + j) * src.stride + x;
                let row = &src.data[start..][..16];
                error += row
                    .iter()
                    .zip(line)
                    .map(|(&a, &b)| u32::from(a.abs_diff(b)).pow(2))
                    .sum::<u32>();
                if error > limit {
                    return false;
                }
                let start = (y + j) * self.stride + x;
                self.pixels[start..start + 16].copy_from_slice(line);
            }
        } else {
            for j in (y..y + N).step_by(4) {
                for i in (x..x + N).step_by(4) {
                    let pred = reference.predict(i, j, mv, N == 8);
                    let block = self.load(src, i, j);
                    error += pred
                        .iter()
                        .zip(block)
                        .map(|(&a, b)| a.abs_diff(b).pow(2))
                        .sum::<u32>();
                    if error > limit {
                        return false;
                    }
                    self.store(i, j, pred, [0; 16]);
                }
            }
        }
        true
    }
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

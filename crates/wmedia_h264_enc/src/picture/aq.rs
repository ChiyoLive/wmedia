//! Slice-relative luma variance AQ. Use visible pixels only, once per input.
use super::Picture;
use wmedia_core::Plane;

impl Picture {
    pub(crate) fn prepare_aq(&mut self, plane: Plane<'_>, contrast: bool) {
        spatial(
            &mut self.offsets,
            plane,
            self.y.width,
            self.y.height,
            self.y.dsp,
            contrast,
        );
    }

    pub(crate) fn use_spatial(&mut self, offsets: &[i8]) {
        debug_assert_eq!(offsets.len(), self.motion.len());
        self.offsets.clear();
        self.offsets.extend_from_slice(offsets);
    }
}

pub(super) fn spatial(
    offsets: &mut Vec<i8>,
    plane: Plane<'_>,
    width: usize,
    height: usize,
    dsp: &wmedia_dsp::h264::DspFns,
    contrast: bool,
) {
    let cols = width.div_ceil(16);
    offsets.resize(cols * height.div_ceil(16), 0);
    let (mut total, mut weight) = (0, 0);
    let mut textured = 0usize;
    for (idx, activity) in offsets.iter_mut().enumerate() {
        let (x, y) = (idx % cols * 16, idx / cols * 16);
        let w = (width - x).min(16);
        let h = (height - y).min(16);
        let view = wmedia_dsp::h264::Plane8::new(
            Plane {
                data: &plane.data[y * plane.stride + x..],
                stride: plane.stride,
            },
            w,
            h,
        )
        .expect("visible macroblock");
        let variance = dsp.variance_16x16(view).expect("16x16 footprint");
        textured += usize::from(variance >= 256);
        *activity = (1 + variance).ilog2() as i8;
        // Weight the log variance by activity. Uniform areas have no
        // texture bits to give back, even when they dominate a screen.
        let a = i32::from(*activity);
        total += a * a;
        weight += a;
    }
    let mean = ((total + weight / 2) / weight.max(1)) as i8;
    // A few isolated edges can dominate the weighted mean on flat
    // backgrounds. Require a luma standard deviation of at least 16
    // on a quarter of the slice before applying the stronger mapping.
    let strong = contrast && mean >= 8 && textured * 4 >= offsets.len();
    for activity in offsets {
        // Protect low-variance areas. Limit changes to avoid large
        // boundary discontinuities and expensive delta signalling.
        let delta = *activity - mean;
        *activity = if strong {
            delta.clamp(-5, 4)
        } else {
            (delta / 2).clamp(-3, 3)
        };
    }
}

impl Picture {
    pub(crate) fn apply_temporal(&mut self, offsets: &[i8], model: crate::tuning::TemporalModel) {
        use crate::tuning::TemporalModel;
        let floor = match model {
            TemporalModel::Thresholds => -5,
            TemporalModel::Logarithmic | TemporalModel::Visibility => -8,
        };
        debug_assert!(offsets.len() >= self.offsets.len());
        for (spatial, &temporal) in self.offsets.iter_mut().zip(offsets) {
            if model == TemporalModel::Visibility {
                // The frame-wide map already accounts for texture.
                *spatial /= 2;
            }
            *spatial = (*spatial + temporal).clamp(floor, 4);
        }
    }

    // A one-step AQ change can cost two deltas on an isolated P block.
    // Compare with the last signalled QP, including across skipped blocks.
    pub(super) fn anchor_qp(&self, idx: usize, base: u8, previous: u8) -> u8 {
        let target = self.target_qp(idx, base);
        if target.abs_diff(previous) <= 1 {
            previous
        } else {
            target
        }
    }

    pub(super) fn target_qp(&self, idx: usize, base: u8) -> u8 {
        // Keep QP 51 as the final, maximum-compression VBV retry.
        let room = (51 - base) as i8;
        base.saturating_add_signed(self.offsets[idx].clamp(-room, room))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmedia_core::Video;

    #[test]
    fn contrast_mapping_requires_both_density_and_weighted_activity() {
        // Eight blocks, the last only two pixels wide. Padding must not
        // count toward either the variance or the number of textured blocks.
        let map = |contrast, strong: usize, low: u8| {
            let mut pixels = [255; 128 * 16];
            for row in pixels.as_chunks_mut::<128>().0 {
                for (i, pair) in row[..114].as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let amplitude = if i / 8 >= 8 - strong { 16 } else { low };
                    *pair = [128 - amplitude, 128 + amplitude];
                }
            }
            let mut offsets = Vec::new();
            spatial(
                &mut offsets,
                Plane {
                    data: &pixels,
                    stride: 128,
                },
                114,
                16,
                wmedia_dsp::h264::DspFns::scalar(),
                contrast,
            );
            offsets
        };
        assert_eq!(map(true, 1, 0), map(false, 1, 0));
        assert_eq!(map(true, 2, 8), map(false, 2, 8));
        assert_eq!(map(false, 2, 0), [-3, -3, -3, -3, -3, -3, 0, 0]);
        assert_eq!(map(true, 2, 0), [-5, -5, -5, -5, -5, -5, 0, 0]);
    }

    #[test]
    fn anchor_qp_ignores_single_steps_but_follows_sustained_changes() {
        let size = Video {
            width: 64.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let mut picture = Picture::new(size, wmedia_dsp::h264::DspFns::scalar());
        picture.offsets = vec![-1, -2, -1, 1];
        let mut previous = 30;
        let actual = [0, 1, 2, 3].map(|i| {
            previous = picture.anchor_qp(i, 30, previous);
            previous
        });
        assert_eq!(actual, [30, 28, 28, 31]);
        assert_eq!(picture.anchor_qp(1, 51, 51), 51);
        assert_eq!(picture.anchor_qp(1, 0, 0), 0);
    }

    #[test]
    fn variance_ignores_stride_padding_and_protects_flat_regions() {
        let mut picture = Picture::new(
            Video {
                width: 18.try_into().unwrap(),
                height: 10.try_into().unwrap(),
            },
            wmedia_dsp::h264::DspFns::scalar(),
        );
        let mut pixels = [0u8; 320];
        for row in pixels.as_chunks_mut::<32>().0 {
            row[..18].fill(90);
        }
        picture.prepare_aq(
            Plane {
                data: &pixels,
                stride: 32,
            },
            false,
        );
        assert_eq!(picture.offsets, [0, 0]);
        for row in pixels.as_chunks_mut::<32>().0 {
            row[16] = 255;
            row[17] = 0;
        }
        picture.prepare_aq(
            Plane {
                data: &pixels,
                stride: 32,
            },
            false,
        );
        assert_eq!(picture.offsets, [-3, 0]);
        for row in pixels.as_chunks_mut::<32>().0 {
            for pair in row[..16].as_chunks_mut::<2>().0 {
                pair[1] = 114;
            }
        }
        picture.prepare_aq(
            Plane {
                data: &pixels,
                stride: 32,
            },
            false,
        );
        assert!(picture.offsets[0] < 0 && picture.offsets[1] > 0);
        for base in 0..=51 {
            assert!(picture.target_qp(0, base) <= base);
            assert!((base..=51).contains(&picture.target_qp(1, base)));
        }
        picture.apply_temporal(&[-3, -1], Default::default());
        assert_eq!(picture.offsets[0], -5);
        assert_eq!(picture.target_qp(0, 2), 0);
        assert_eq!(picture.target_qp(0, 50), 49);
        assert_eq!(picture.target_qp(0, 51), 51);
        picture.use_spatial(&[-5, 4]);
        picture.apply_temporal(&[-12, -12], crate::tuning::TemporalModel::Logarithmic);
        assert_eq!(picture.offsets, [-8, -8]);
        for i in 0..2 {
            assert_eq!(picture.target_qp(i, 2), 0);
            assert_eq!(picture.target_qp(i, 50), 49);
            assert_eq!(picture.target_qp(i, 51), 51);
        }
    }
}

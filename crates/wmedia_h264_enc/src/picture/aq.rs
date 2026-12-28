//! Slice-relative luma variance AQ. Use visible pixels only, once per input.
use super::Picture;
use wmedia_core::Plane;

// The first coded QP sets the initial CABAC probabilities and the
// predictor for mb_qp_delta. Bias it towards the slice's actual QPs,
// while leaving the frame target used by the rate controller alone.
fn initial_qp(base: u8, offsets: &[i8]) -> u8 {
    if offsets.is_empty() {
        return base;
    }
    let n = offsets.len() as i32;
    let sum = offsets.iter().map(|&v| i32::from(v)).sum::<i32>();
    let average = (sum + sum.signum() * (n / 2)) / n;
    base.saturating_add_signed(average.clamp(-10, 10) as i8)
        .min(51)
}

impl Picture {
    pub(crate) fn slice_qp(&self, job: crate::slices::Job) -> u8 {
        if self.recording_rdo
            && job.weighted_p
            && job.tools.variance_aq
            && job.tools.entropy == crate::Entropy::Cabac
            && (12..=49).contains(&job.qp)
        {
            initial_qp(job.qp, &self.offsets)
        } else {
            job.qp
        }
    }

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
    map_activity(offsets, activities(plane, width, height, dsp), contrast);
}

// Independent of slice layout. Keep the density test separate since
// variances 255 and 256 have the same rounded log activity.
#[derive(Clone, Copy)]
pub(crate) struct Activity {
    log: i8,
    textured: bool,
}

impl Activity {
    pub(crate) fn measure(input: &wmedia_core::Frame<wmedia_core::Yuv420p>) -> Vec<Self> {
        let frame = input.view();
        activities(
            frame.plane(0).expect("I420 luma"),
            frame.size().width.get() as usize,
            frame.size().height.get() as usize,
            wmedia_dsp::h264::DspFns::detect(),
        )
        .collect()
    }
}

impl Picture {
    pub(crate) fn use_activity(&mut self, samples: &[Activity], contrast: bool) {
        let band = &samples[..self.motion.len()];
        map_activity(&mut self.offsets, band.iter().copied(), contrast);
    }
}

fn activities<'a>(
    plane: Plane<'a>,
    width: usize,
    height: usize,
    dsp: &'a wmedia_dsp::h264::DspFns,
) -> impl ExactSizeIterator<Item = Activity> + 'a {
    let cols = width.div_ceil(16);
    (0..cols * height.div_ceil(16)).map(move |idx| {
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
        Activity {
            log: (1 + variance).ilog2() as i8,
            textured: variance >= 256,
        }
    })
}

fn map_activity(
    offsets: &mut Vec<i8>,
    samples: impl ExactSizeIterator<Item = Activity>,
    contrast: bool,
) {
    offsets.resize(samples.len(), 0);
    let (mut total, mut weight) = (0, 0);
    let mut textured = 0usize;
    for (activity, sample) in offsets.iter_mut().zip(samples) {
        textured += usize::from(sample.textured);
        *activity = sample.log;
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
    pub(crate) fn apply_temporal(
        &mut self,
        offsets: &[i8],
        model: crate::tuning::TemporalModel,
        retain_spatial: bool,
    ) {
        use crate::tuning::TemporalModel;
        let floor = match model {
            TemporalModel::Thresholds => -5,
            TemporalModel::Logarithmic | TemporalModel::Visibility => -8,
        };
        debug_assert!(offsets.len() >= self.offsets.len());
        for (spatial, &temporal) in self.offsets.iter_mut().zip(offsets) {
            // Give persistent blocks an extra QP step per four steps of
            // dependency credit. Keep positive visibility penalties intact.
            let temporal = if self.game_detail && temporal < 0 {
                (5 * temporal - 2) / 4
            } else {
                temporal
            };
            if model == TemporalModel::Visibility && !retain_spatial {
                // The frame-wide map already accounts for texture.
                // In a nearly still GOP keep local contrast around
                // sparse updates even when future use is uniform.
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
    fn slice_start_rounds_average_away_from_zero_and_clamps() {
        assert_eq!(initial_qp(27, &[]), 27);
        assert_eq!(initial_qp(30, &[-4, -1, -2, 1]), 28);
        assert_eq!(initial_qp(30, &[4, 1, 2, -1]), 32);
        assert_eq!(initial_qp(25, &[1, 0, 0]), 25);
        assert_eq!(initial_qp(30, &[-11; 3]), 20);
        assert_eq!(initial_qp(49, &[3; 6]), 51);
    }

    #[test]
    fn prepared_activity_follows_the_final_slice_boundaries() {
        let size = Video {
            width: 66.try_into().unwrap(),
            height: 50.try_into().unwrap(),
        };
        let mut pool = wmedia_core::FramePool::new(size, 1).unwrap();
        let mut frame = pool.try_acquire().unwrap();
        let (data, stride) = frame.plane_mut(0).unwrap();
        for (y, row) in data.chunks_mut(stride).enumerate() {
            row.fill(255);
            for (x, p) in row[..66].iter_mut().enumerate() {
                *p = ((x * 41 + y * 19) % (2 + y / 16 * 70)) as u8;
            }
        }
        let frame = frame.freeze();
        let samples = Activity::measure(&frame);
        let view = frame.view();
        let y = view.plane(0).unwrap();
        for cut in [16, 32, 48] {
            for (top, height) in [(0, cut), (cut, 50 - cut)] {
                let band = Video {
                    height: (height as u32).try_into().unwrap(),
                    ..size
                };
                let mut picture = Picture::new(band, wmedia_dsp::h264::DspFns::portable());
                for contrast in [false, true] {
                    picture.prepare_aq(
                        Plane {
                            data: &y.data[top * stride..],
                            stride,
                        },
                        contrast,
                    );
                    let expected = picture.offsets.clone();
                    picture.use_activity(&samples[top / 16 * 5..], contrast);
                    assert_eq!(picture.offsets, expected);
                }
            }
        }
    }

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
                wmedia_dsp::h264::DspFns::portable(),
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
        let mut picture = Picture::new(size, wmedia_dsp::h264::DspFns::portable());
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
            wmedia_dsp::h264::DspFns::portable(),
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
        picture.apply_temporal(&[-3, -1], Default::default(), false);
        assert_eq!(picture.offsets[0], -5);
        assert_eq!(picture.target_qp(0, 2), 0);
        assert_eq!(picture.target_qp(0, 50), 49);
        assert_eq!(picture.target_qp(0, 51), 51);
        picture.use_spatial(&[-5, 4]);
        picture.apply_temporal(
            &[-12, -12],
            crate::tuning::TemporalModel::Logarithmic,
            false,
        );
        assert_eq!(picture.offsets, [-8, -8]);
        picture.game_detail = true;
        picture.use_spatial(&[1, -1]);
        picture.apply_temporal(&[-4, -2], crate::tuning::TemporalModel::Logarithmic, false);
        assert_eq!(picture.offsets, [-4, -4]);
        picture.use_spatial(&[-5, 4]);
        picture.apply_temporal(
            &[-12, -12],
            crate::tuning::TemporalModel::Logarithmic,
            false,
        );
        assert_eq!(picture.offsets, [-8, -8]);
        for i in 0..2 {
            assert_eq!(picture.target_qp(i, 2), 0);
            assert_eq!(picture.target_qp(i, 50), 49);
            assert_eq!(picture.target_qp(i, 51), 51);
        }
        picture.use_spatial(&[0, 0]);
        picture.apply_temporal(&[1, -2], crate::tuning::TemporalModel::Visibility, false);
        assert_eq!(picture.offsets, [1, -3]);
        picture.use_spatial(&[-3, 2]);
        picture.apply_temporal(&[1, -2], crate::tuning::TemporalModel::Visibility, true);
        assert_eq!(picture.offsets, [-2, -1]);
    }
}

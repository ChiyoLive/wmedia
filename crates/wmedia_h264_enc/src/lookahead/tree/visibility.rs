//! Relative sensitivity to luma error. Estimate contrast in four small
//! windows so an edge through one corner cannot mask a whole macroblock.

use super::{Frame, Yuv420p};
use wmedia_core::Plane;
use wmedia_dsp::h264::{DspFns, Plane8};

const ONE: u32 = 1 << 14;

// The contrast term discounts the same error more heavily in a textured
// window. Ignore uniform windows when combining sensitivities within a
// block. A flat block still has high sensitivity, but contributes little
// to the frame mean because it has few texture bits to redistribute.
fn sensitivity(variances: [u32; 4]) -> (u16, u32) {
    const NOISE: u32 = 32 << 12;
    let (mut total, mut count, mut texture) = (0, 0, 0);
    for variance in variances {
        let contrast = ONE * NOISE / (variance + NOISE);
        let mask = ONE - ONE * (NOISE / 4) / (variance + NOISE / 4);
        total += contrast * mask;
        count += mask;
        texture += ONE - contrast;
    }
    let mean = total.checked_div(count).unwrap_or(ONE);
    (mean as u16, texture + ONE / 100)
}

// Round -2.5 * log2(weight / 256) with ties away from zero. The local
// weight starts at 128. Saturate after fifteen steps of protection.
//
// `percent` scales the demand first. See [super::Allocation::demand].
pub(super) fn offset(weight: u32, percent: u32) -> i8 {
    const STEPS: [u32; 18] = [
        129, 169, 223, 295, 389, 512, 676, 892, 1177, 1553, 2048, 2703, 3566, 4706, 6209, 8192,
        10810, 14264,
    ];
    let weight = weight * percent / 100;
    3 - STEPS.partition_point(|&v| v <= weight) as i8
}

#[derive(Default)]
pub(super) struct Map {
    // Q14 sensitivities during admission, Q8 weights thereafter.
    weights: Vec<u16>,
    local: Vec<i8>,
}

impl Map {
    pub(super) fn clear(&mut self) {
        self.weights.clear();
        self.local.clear();
    }

    pub(super) fn weight(&self, index: usize) -> u32 {
        self.weights.get(index).copied().map_or(256, u32::from)
    }

    pub(super) fn offsets(&self) -> Option<&[i8]> {
        (!self.local.is_empty()).then_some(&self.local)
    }

    pub(super) fn analyze(&mut self, frame: &Frame<Yuv420p>, percent: u32) {
        let view = frame.view();
        let src = view.plane(0).expect("I420 luma");
        let size = view.size();
        let w = size.width.get() as usize;
        let h = size.height.get() as usize;
        let dsp = DspFns::detect();
        let mut sum = 0u64;
        let mut count = 0u64;
        self.weights.reserve(w.div_ceil(16) * h.div_ceil(16));
        for y in (0..h).step_by(16) {
            for x in (0..w).step_by(16) {
                let region = Plane8::new(
                    Plane {
                        data: &src.data[y * src.stride + x..],
                        stride: src.stride,
                    },
                    16.min(w - x),
                    16.min(h - y),
                )
                .expect("visible macroblock");
                let (value, activity) = sensitivity(dsp.quadrant_variance_q12(region).unwrap());
                self.weights.push(value);
                sum += u64::from(value) * u64::from(activity);
                count += u64::from(activity);
            }
        }
        // Blend equal parts uniform and frame-relative weight. Keep
        // fractional precision for frames with uniformly high variance.
        let average = ((sum * 256 + count / 2) / count).max(1);
        self.local.reserve(self.weights.len());
        for value in &mut self.weights {
            let relative = (u64::from(*value) * 256 * 128 + average / 2) / average;
            *value = (128 + relative).min(6 * 256) as u16;
            self.local.push(offset(u32::from(*value), percent).max(-6));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmedia_core::{FramePool, Video};

    #[test]
    fn integer_cutoffs_match_the_logarithmic_price() {
        for weight in 128..=65535 + 1536 {
            let exact = -2.5 * (f64::from(weight) / 256.0).log2();
            assert_eq!(
                offset(weight, 100),
                (exact.round() as i8).max(-15),
                "{weight}"
            );
        }
    }

    #[test]
    fn normalize_across_bands_and_reuse_the_map_after_crops() {
        let mut map = Map::default();
        let size = Video {
            width: 18.try_into().unwrap(),
            height: 34.try_into().unwrap(),
        };
        let mut pool = FramePool::<Yuv420p>::new(size, 1).unwrap();
        for peak in [0u8, 255, 2, 0] {
            let mut input = pool.try_acquire().unwrap();
            let (data, stride) = input.plane_mut(0).unwrap();
            data.fill(0);
            for row in data.chunks_exact_mut(stride).skip(16) {
                for x in (0..18).step_by(2) {
                    row[x] = peak;
                }
            }
            map.clear();
            assert_eq!(map.offsets(), None);
            assert_eq!(map.weight(0), 256);
            map.analyze(&input.freeze(), 100);
            let offsets = map.offsets().unwrap();
            assert_eq!(offsets.len(), 6);
            assert_eq!(map.weights[2..], [map.weights[2]; 4]);
            if peak == 0 {
                assert_eq!(map.weights, [256; 6]);
                assert_eq!(offsets, [0; 6]);
            } else {
                assert!(map.weight(0) > map.weight(2));
                assert_eq!(map.weight(0), map.weight(1));
            }
        }
    }
}

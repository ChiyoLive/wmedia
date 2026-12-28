//! Initial shortlist and rate-distortion costs for High-profile anchor macroblocks.
use super::{Component, Picture, Prediction, decision::Decision, motion::Shape};
use crate::EncodingMode;
use wmedia_core::Plane;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Basis {
    Auto,
    Small,
    Sub,
    Large,
    Intra16,
}

#[derive(Clone, Copy)]
pub(super) struct Candidate<'a> {
    pub inter: Option<Prediction<'a>>,
    pub basis: Basis,
}

impl<'a> Decision<'a> {
    pub(super) fn shortlist(
        self,
        mode: Option<EncodingMode>,
        edge: u8,
        qp: u8,
    ) -> (Candidate<'a>, Option<Candidate<'a>>) {
        if let Some(basis) = self.fast_intra {
            debug_assert!(mode.is_some() && self.primary.is_none() && qp >= 12);
            return (Candidate { inter: None, basis }, None);
        }
        let mut first = Candidate {
            inter: self.primary,
            basis: Basis::Auto,
        };
        let other = match (mode, self.contested, self.primary) {
            (None, _, _) => None,
            // Below QP 12 the DC level can exceed the encoder limit.
            // Constant input has no angular structure. One whole-block
            // prediction avoids repeating all 4x4 and 8x8 trials on fills.
            (_, _, None) if edge == 0 && qp >= 12 => {
                first.basis = Basis::Intra16;
                None
            }
            (_, Some(inter), _) => Some(Candidate {
                inter: self.primary.is_none().then_some(inter),
                basis: Basis::Auto,
            }),
            (_, _, None) => {
                // Visit the more likely winner last to keep its CABAC state.
                let (primary, alternative) = match edge {
                    0..=12 if qp >= 12 => (Basis::Large, Basis::Intra16),
                    0..=39 => (Basis::Large, Basis::Small),
                    _ => (Basis::Small, Basis::Large),
                };
                first.basis = primary;
                Some(Candidate {
                    basis: alternative,
                    ..first
                })
            }
            (Some(EncodingMode::Recording), _, Some(p))
                if self.detailed && p.shape == Shape::Whole =>
            {
                first.basis = Basis::Small;
                Some(Candidate {
                    basis: Basis::Large,
                    ..first
                })
            }
            _ => None,
        };
        (first, other)
    }
}

impl Picture {
    /// Compare both predictions in SATD units. Reserve the reconstructed
    /// trial and the CABAC checkpoint for estimates within ten percent.
    pub(super) fn screen_modes<'a>(
        &self,
        trial: &mut super::LumaTrial,
        src: Plane<'_>,
        [x, y]: [usize; 2],
        inter: Prediction<'a>,
        qp: u8,
    ) -> Option<Candidate<'a>> {
        trial.complete(&self.y, src, x, y, inter);
        let price = super::decision::lambda(qp);
        let residual = self
            .y
            .dsp
            .satd_16x16(&trial.src, &trial.pred)
            .into_iter()
            .sum::<u32>();
        let bits = if inter.shape == Shape::Whole && inter.mv[0] == inter.skip {
            0
        } else {
            let starts = inter.shape.starts();
            starts
                .iter()
                .map(|&i| super::decision::bits(inter.mvd[i]))
                .sum::<u32>()
                + 2 * (starts.len() as u32 - 1)
        };
        let cost = residual + price * bits;
        let spatial = self.y.dsp.spatial_satd_16x16(&trial.src) + 12 * price;
        if 11 * cost < 10 * spatial {
            Some(Candidate {
                inter: Some(inter),
                basis: Basis::Auto,
            })
        } else if 9 * cost > 10 * spatial {
            Some(Candidate {
                inter: None,
                basis: Basis::Large,
            })
        } else {
            None
        }
    }
}

impl Component {
    fn structural_distortion(&self, src: Plane<'_>, x: usize, y: usize, strength: u8) -> u32 {
        use wmedia_dsp::h264::Plane8;
        let (width, height) = (16.min(self.width - x), 16.min(self.height - y));
        let input = Plane8::new(
            Plane {
                data: &src.data[y * src.stride + x..],
                stride: src.stride,
            },
            width,
            height,
        )
        .unwrap();
        let recon = Plane8::new(
            Plane {
                data: &self.pixels[y * self.stride + x..],
                stride: self.stride,
            },
            width,
            height,
        )
        .unwrap();
        let moments = self.dsp.quadrant_moments(input, recon).unwrap();
        let mut cost = 0;
        for top in (0..height).step_by(8) {
            for left in (0..width).step_by(8) {
                let w = 8.min(width - left);
                let h = 8.min(height - top);
                let n = (w * h) as u32;
                let [a, b, aa, bb, sse] = moments[top / 8 * 2 + left / 8];
                // The contrast/structure part of SSIM penalizes AC error
                // relative to the sum of both variances. Normalize to SSE
                // at equal contrast. Keep the mean error at its SSE price.
                // Scale the moments and (0.03 * 255)^2 by n^2 throughout.
                let va = n * aa - a * a;
                let vb = n * bb - b * b;
                let dc = (a.abs_diff(b).pow(2) + n / 2) / n;
                let ac = sse - dc;
                let floor = 59 * n * n;
                let den = u64::from(va + vb + floor);
                let normalized =
                    ((u64::from(ac) * u64::from(2 * va + floor) + den / 2) / den) as u32;
                let weight = u32::from(strength);
                cost += dc + ((16 - weight) * ac + weight * normalized + 8) / 16;
            }
        }
        cost
    }

    fn distortion<const SIDE: usize>(&self, src: Plane<'_>, x: usize, y: usize) -> u32 {
        if x + SIDE <= self.width && y + SIDE <= self.height {
            let origin = Plane {
                data: &src.data[y * src.stride + x..],
                stride: src.stride,
            };
            let pred = Plane {
                data: &self.pixels[y * self.stride + x..],
                stride: self.stride,
            };
            return self
                .dsp
                .block_error::<SIDE>(origin, pred, None, u32::MAX)
                .expect("valid RDO square");
        }
        let width = SIDE.min(self.width - x);
        let mut sum = 0;
        for j in y..(y + SIDE).min(self.height) {
            let a = &src.data[j * src.stride + x..][..width];
            let b = &self.pixels[j * self.stride + x..][..width];
            sum += a
                .iter()
                .zip(b)
                .map(|(&a, &b)| u32::from(a.abs_diff(b)).pow(2))
                .sum::<u32>();
        }
        sum
    }
}

pub(super) fn price_q8(qp: u8) -> u64 {
    [14u64, 17, 22][usize::from(qp % 3)] << (qp / 3)
}

pub(super) struct SkipTrial {
    distortion: u64,
    bits: u64,
    rate: u64,
}

impl SkipTrial {
    // Keep the standard price for ranking coded modes. Only the final
    // comparison with an uncoded prediction uses the skip rate scale.
    pub fn wins(&self, qp: u8, coded_cost: u64, coded_bits: u64) -> bool {
        let price = price_q8(qp);
        let distortion = coded_cost - price * coded_bits;
        16 * self.distortion + price * self.rate * self.bits
            <= 16 * distortion + price * self.rate * coded_bits
    }
}

impl Picture {
    pub(super) fn skip_trial(
        &mut self,
        reference: &Picture,
        planes: [Plane<'_>; 3],
        idx: usize,
        qp: u8,
        bits: u64,
        policy: crate::tuning::SkipRdo,
    ) -> Option<SkipTrial> {
        let price = super::decision::lambda(qp);
        let mse = (price * price * u32::from(policy.mse) / 256).min(255 * 255);
        let (_, sse) = self.probe_skip(reference, planes, idx, qp, mse, 0)?;
        let distortion = if self.structural_rdo == 0 {
            // The skip probe already measured all three planes.
            u64::from(sse) << 16
        } else {
            let cols = self.y.stride / 16;
            self.rd_cost(planes, [idx % cols * 16, idx / cols * 16], qp, 0)
        };
        Some(SkipTrial {
            distortion,
            bits,
            rate: u64::from(policy.rate),
        })
    }

    pub(super) fn rd_cost(
        &self,
        [y, u, v]: [Plane<'_>; 3],
        [x, row]: [usize; 2],
        qp: u8,
        bits_q8: u64,
    ) -> u64 {
        let luma = if self.structural_rdo == 0 {
            self.y.distortion::<16>(y, x, row)
        } else {
            self.y.structural_distortion(y, x, row, self.structural_rdo)
        };
        let sse = luma
            + self.uv[0].distortion::<8>(u, x / 2, row / 2)
            + self.uv[1].distortion::<8>(v, x / 2, row / 2);
        // Squared-error price doubles every three QP steps. Keep fractional
        // precision at low QP and enough headroom for PCM-sized trials at 51.
        let lambda_q8 = price_q8(qp);
        (u64::from(sse) << 16) + lambda_q8 * bits_q8
    }
}

#[test]
fn skip_probe_matches_reconstructed_distortion_for_all_pixel_phases_and_crops() {
    use super::motion::Mv;
    let size = wmedia_core::Video {
        width: 50.try_into().unwrap(),
        height: 50.try_into().unwrap(),
    };
    let dsp = wmedia_dsp::h264::DspFns::portable();
    let mut picture = Picture::new(size, dsp);
    let mut reference = Picture::new(size, dsp);
    for component in std::iter::once(&mut reference.y).chain(&mut reference.uv) {
        for (i, value) in component.pixels.iter_mut().enumerate() {
            *value = (i * 71 + i / 11) as u8;
        }
    }
    let planes = [
        Plane {
            data: &[120; 52 * 50],
            stride: 52,
        },
        Plane {
            data: &[100; 26 * 25],
            stride: 26,
        },
        Plane {
            data: &[140; 26 * 25],
            stride: 26,
        },
    ];
    let policy = crate::tuning::SkipRdo { rate: 8, mse: 4096 };
    for idx in [5, 7, 13, 15] {
        let origin = [idx % 4 * 16, idx / 4 * 16];
        // Only zero motion can skip on the cropped right and bottom.
        for phase in 0..if idx == 5 { 64 } else { 1 } {
            let mv = Mv(phase % 8, phase / 8);
            picture.motion.fill(Some([mv; 4]));
            for strength in [0, 8] {
                picture.structural_rdo = strength;
                let trial = picture
                    .skip_trial(&reference, planes, idx, 51, 128, policy)
                    .unwrap();
                assert_eq!(trial.distortion, picture.rd_cost(planes, origin, 51, 0));
            }
        }
    }
}

#[test]
fn structural_cost_penalizes_blur_but_keeps_dc_and_ignores_padding() {
    let size = wmedia_core::Video {
        width: 10.try_into().unwrap(),
        height: 14.try_into().unwrap(),
    };
    let mut picture = Picture::new(size, wmedia_dsp::h264::DspFns::portable());
    let y = &mut picture.y;
    let mut data = [255; 14 * 12];
    for row in data.as_chunks_mut::<12>().0 {
        for pair in row[..10].as_chunks_mut::<2>().0 {
            pair.copy_from_slice(&[88, 168]);
        }
    }
    let src = Plane {
        data: &data,
        stride: 12,
    };
    y.pixels.fill(128);
    let sse = 10 * 14 * 40 * 40;
    let blurred = y.structural_distortion(src, 0, 0, 16);
    assert!(blurred > sse && blurred < 2 * sse);
    assert_eq!(y.structural_distortion(src, 0, 0, 0), sse);
    let half = y.structural_distortion(src, 0, 0, 8);
    assert!(sse < half && half < blurred);
    for row in y.pixels.as_chunks_mut::<16>().0 {
        for pair in row[..10].as_chunks_mut::<2>().0 {
            pair.copy_from_slice(&[89, 169]);
        }
    }
    assert_eq!(y.structural_distortion(src, 0, 0, 16), 140);
}

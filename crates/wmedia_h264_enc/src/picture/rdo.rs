//! A two-entry shortlist for High-profile anchor macroblocks.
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

impl Component {
    fn distortion<const SIDE: usize>(&self, src: Plane<'_>, x: usize, y: usize) -> u32 {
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

impl Picture {
    pub(super) fn rd_cost(
        &self,
        [y, u, v]: [Plane<'_>; 3],
        [x, row]: [usize; 2],
        qp: u8,
        bits_q8: u64,
    ) -> u64 {
        let sse = self.y.distortion::<16>(y, x, row)
            + self.uv[0].distortion::<8>(u, x / 2, row / 2)
            + self.uv[1].distortion::<8>(v, x / 2, row / 2);
        // Squared-error price doubles every three QP steps. Keep fractional
        // precision at low QP and enough headroom for PCM-sized trials at 51.
        let lambda_q8 = price_q8(qp);
        (u64::from(sse) << 16) + lambda_q8 * bits_q8
    }
}

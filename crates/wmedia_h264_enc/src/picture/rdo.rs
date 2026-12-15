//! A two-entry shortlist for High-profile anchor macroblocks.
use super::{Component, Picture, Prediction, decision::Decision, motion::Shape};
use crate::EncodingMode;
use wmedia_core::Plane;

#[derive(Clone, Copy)]
pub(super) struct Candidate<'a> {
    pub inter: Option<Prediction<'a>>,
    pub basis: Option<bool>,
}

impl<'a> Decision<'a> {
    pub(super) fn shortlist(
        self,
        mode: Option<EncodingMode>,
    ) -> (Candidate<'a>, Option<Candidate<'a>>) {
        let mut first = Candidate {
            inter: self.primary,
            basis: None,
        };
        let other = match (mode, self.contested, self.primary) {
            (None, _, _) => None,
            (_, Some(inter), _) => Some(Candidate {
                inter: self.primary.is_none().then_some(inter),
                basis: None,
            }),
            (_, _, None) => {
                first.basis = Some(true);
                Some(Candidate {
                    basis: Some(false),
                    ..first
                })
            }
            (Some(EncodingMode::Recording), _, Some(p))
                if !p.simple && !p.exact_luma && p.shape == Shape::Whole =>
            {
                first.basis = Some(false);
                Some(Candidate {
                    basis: Some(true),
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
        let lambda_q8 = [14u64, 17, 22][usize::from(qp % 3)] << (qp / 3);
        (u64::from(sse) << 16) + lambda_q8 * bits_q8
    }
}

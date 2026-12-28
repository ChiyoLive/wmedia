//! Early residual decision for an unsplit B prediction. Only commit pixels
//! and entropy neighbours after both chroma planes pass the error test.
use super::{LumaTrial, Mix, Motion, MotionSearch, Picture, Plane, Quant, decision};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Limit {
    luma: u32,
    chroma_sse: u32,
}

impl Limit {
    pub(super) fn for_block(
        strategy: MotionSearch,
        reference: bool,
        cost: u32,
        qp: u8,
    ) -> Option<Self> {
        let price = decision::lambda(qp).max(1);
        // A prediction error on the reference B can reach either
        // child. Allow less error there than on a disposable B.
        let allowance = match strategy {
            MotionSearch::Projected => 110,
            MotionSearch::Coupled if reference => 110,
            MotionSearch::Coupled => 140,
            MotionSearch::Thorough => {
                let limit = if reference { 100 } else { 150 };
                // This search includes vector prices. Leave room for
                // motion syntax before testing the unpriced samples.
                if cost > (limit + 50) * price {
                    return None;
                }
                limit
            }
            _ => return None,
        };
        // Luma uses RMS × 64 per quadrant. For 64 chroma samples
        // the same bound at RMS × 256 gives SSE = bound² / 1024.
        let chroma = allowance * decision::lambda(Quant::chroma_qp(qp)).max(1);
        Some(Self {
            luma: allowance * price / 4,
            chroma_sse: chroma.pow(2) / 1024,
        })
    }
}

impl Picture {
    pub(super) fn accept_prediction(
        &mut self,
        refs: [&Picture; 2],
        planes: [Plane<'_>; 3],
        [x, y]: [usize; 2],
        trial: &LumaTrial,
        (motion, mix): (Motion, Mix),
        limit: Limit,
    ) -> bool {
        if self
            .y
            .dsp
            .scaled_rms_16x16(&trial.src, &trial.pred)
            .into_iter()
            .any(|r| r > limit.luma)
        {
            return false;
        }
        let (cx, cy) = (x / 2, y / 2);
        let mut pixels = [[[0; 8]; 8]; 2];
        for (i, pred) in pixels.iter_mut().enumerate() {
            let predict = |l: usize, mv| refs[l].uv[i].predict_chroma_mb(cx, cy, mv);
            *pred = match motion {
                [Some(a), Some(b)] => {
                    let mut first = predict(0, a);
                    mix.blend(&mut first, &predict(1, b));
                    first
                }
                [Some(a), None] => predict(0, a),
                [None, Some(b)] => predict(1, b),
                [None, None] => return false,
            };
            let src = self.uv[i].chroma_source(planes[i + 1], cx, cy);
            let error = src
                .as_flattened()
                .iter()
                .zip(pred.as_flattened())
                .map(|(&s, &p)| u32::from(s.abs_diff(p)).pow(2))
                .sum::<u32>();
            if error > limit.chroma_sse {
                return false;
            }
        }
        for (dst, pred) in self.uv.iter_mut().zip(&pixels) {
            for (j, row) in pred.iter().enumerate() {
                let start = (cy + j) * dst.stride + cx;
                dst.pixels[start..start + 8].copy_from_slice(row);
            }
        }
        for (j, row) in trial.pred.iter().enumerate() {
            let start = (y + j) * self.y.stride + x;
            self.y.pixels[start..start + 16].copy_from_slice(row);
        }
        self.clear_inter(x, y);
        true
    }
}

#[test]
fn reference_b_has_a_stricter_residual_budget() {
    use MotionSearch::*;
    for qp in 0..=51 {
        let price = decision::lambda(qp).max(1);
        let budget = |s, reference, cost| Limit::for_block(s, reference, cost, qp);
        let middle = budget(Thorough, true, 150 * price).unwrap();
        let leaf = budget(Thorough, false, 200 * price).unwrap();
        assert_eq!(budget(Thorough, true, 150 * price + 1), None);
        assert_eq!(budget(Thorough, false, 200 * price + 1), None);
        assert!(middle.luma < leaf.luma);
        assert!(middle.chroma_sse < leaf.chroma_sse);
        let normal = budget(Projected, true, u32::MAX).unwrap();
        assert_eq!(budget(Coupled, true, u32::MAX), Some(normal));
        let fast = budget(Coupled, false, u32::MAX).unwrap();
        assert!(normal.luma < fast.luma);
        for s in [Local, Independent, Hierarchical] {
            assert_eq!(budget(s, false, 0), None);
        }
    }
}

#[test]
fn zero_residual_checks_all_planes_before_committing_a_cropped_prediction() {
    use super::Mv;
    use wmedia_core::Video;
    use wmedia_dsp::h264::DspFns;

    let size = Video {
        width: 14.try_into().unwrap(),
        height: 12.try_into().unwrap(),
    };
    for dsp in [DspFns::portable(), DspFns::detect()] {
        let mut a = Picture::new(size, dsp);
        let mut b = Picture::new(size, dsp);
        let mut dst = Picture::new(size, dsp);
        dst.y.pixels.fill(17);
        dst.y.counts.fill(4);
        dst.y.modes.fill(6);
        for c in 0..2 {
            a.uv[c].pixels.fill(45);
            b.uv[c].pixels.fill(90);
            dst.uv[c].pixels.fill(23);
            dst.uv[c].counts.fill(2);
        }
        let mut trial = LumaTrial {
            src: [[80; 16]; 16],
            pred: [[80; 16]; 16],
            ..Default::default()
        };
        let predict = |dst: &mut Picture, t: &LumaTrial, u: u8, v: u8, mv, limit| {
            let src = [
                Plane {
                    data: &[80; 14 * 12],
                    stride: 14,
                },
                Plane {
                    data: &[u; 7 * 6],
                    stride: 7,
                },
                Plane {
                    data: &[v; 7 * 6],
                    stride: 7,
                },
            ];
            dst.accept_prediction([&a, &b], src, [0, 0], t, (mv, Mix::EVEN), limit)
        };
        let projected = Limit::for_block(MotionSearch::Projected, false, 0, 24).unwrap();
        let attempt =
            |dst: &mut Picture, t: &LumaTrial, u, v, mv| predict(dst, t, u, v, mv, projected);
        let z = Some(Mv::default());
        assert!(!attempt(&mut dst, &trial, 68, 100, [z, z]));
        assert!(!attempt(&mut dst, &trial, 98, 68, [z, z]));
        trial.src[15][15] = 0;
        assert!(!attempt(&mut dst, &trial, 68, 68, [z, z]));
        assert!(dst.y.pixels.iter().all(|&p| p == 17));
        assert!(dst.uv.iter().all(|c| c.pixels.iter().all(|&p| p == 23)));
        assert!(dst.y.modes.iter().all(|&v| v == 6));
        trial.src[15][15] = 80;
        // At QP 24 an RMS of two fits a disposable prediction alone.
        let reference = Limit::for_block(MotionSearch::Thorough, true, 0, 24).unwrap();
        let leaf = Limit::for_block(MotionSearch::Thorough, false, 0, 24).unwrap();
        assert!(!predict(&mut dst, &trial, 68, 70, [z, z], reference));
        trial.src = [[82; 16]; 16];
        assert!(!predict(&mut dst, &trial, 68, 68, [z, z], reference));
        assert!(dst.y.pixels.iter().all(|&p| p == 17));
        assert!(dst.uv.iter().all(|c| c.pixels.iter().all(|&p| p == 23)));
        assert!(predict(&mut dst, &trial, 70, 70, [z, z], leaf));
        trial.src = [[80; 16]; 16];
        for (mv, value) in [([z, z], 68), ([z, None], 45), ([None, z], 90)] {
            assert!(attempt(&mut dst, &trial, value, value, mv));
            assert!(dst.y.pixels.iter().all(|&p| p == 80));
            assert!(dst.y.counts.iter().all(|&v| v == 0));
            assert!(dst.y.modes.iter().all(|&v| v == 2));
            for c in &dst.uv {
                assert!(c.pixels.iter().all(|&p| p == value));
                assert!(c.counts.iter().all(|&v| v == 0));
            }
        }
    }
}

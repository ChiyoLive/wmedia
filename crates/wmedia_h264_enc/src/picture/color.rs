//! Chroma-guided motion for whole P blocks with little luma error.
use super::{Chroma8, Mv, Picture, Plane, Prediction, Quant, decision};
use wmedia_dsp::h264::{Plane8, Sampling};

fn sad(src: &Chroma8, pred: &Chroma8) -> u32 {
    src.as_flattened()
        .iter()
        .zip(pred.as_flattened())
        .map(|(&a, &b)| u32::from(a.abs_diff(b)))
        .sum()
}

impl Picture {
    pub(super) fn color_motion<'a>(
        &self,
        idx: usize,
        [y, u, v]: [Plane<'_>; 3],
        p: Prediction<'a>,
        qp: u8,
    ) -> Option<Prediction<'a>> {
        let reference = p.reference;
        let r = &reference.y;
        let cols = r.stride / 16;
        let (x, row) = (idx % cols * 16, idx / cols * 16);
        let pos = |mv: Mv| [x as i32 * 4 + mv.0, (row + r.origin) as i32 * 4 + mv.1];
        let original = p.mv[0];
        if x + 16 > r.width || row + 16 > r.height || !reference.contains_luma(pos(original)) {
            return None;
        }
        let source = [
            self.uv[0].chroma_source(u, x / 2, row / 2),
            self.uv[1].chroma_source(v, x / 2, row / 2),
        ];
        let chroma = |mv: Mv| -> u32 {
            source
                .iter()
                .zip(&reference.uv)
                .map(|(src, plane)| sad(src, &plane.predict_chroma_mb(x / 2, row / 2, mv)))
                .sum()
        };
        let initial = chroma(original);
        let price = decision::lambda(Quant::chroma_qp(qp)).max(1);
        // Half a unit of the local motion price per chroma sample.
        let noise = price * 64;
        if initial <= noise {
            return None;
        }
        let src = Plane8::new(
            Plane {
                data: &y.data[row * y.stride + x..],
                stride: y.stride,
            },
            16,
            16,
        )?;
        let luma = |mv, limit| {
            r.dsp
                .luma_sad(
                    src,
                    r.coded(),
                    pos(mv).map(|v| v as usize),
                    Sampling::Full,
                    limit,
                )
                .expect("checked whole-block prediction")
        };
        let start = luma(original, initial);
        if start >= initial {
            return None;
        }
        let predicted = original.minus(p.mvd[0]);
        let rate = |mv: Mv| price * decision::bits(mv.minus(predicted));
        let mut best = (initial + start + rate(original), original);
        let check = |mv: Mv, best: &mut (u32, Mv)| {
            if !reference.contains_luma(pos(mv)) || rate(mv) >= best.0 {
                return;
            }
            let partial = rate(mv) + chroma(mv);
            if partial < best.0 {
                let total = partial + luma(mv, best.0 - partial);
                if total < best.0 {
                    *best = (total, mv);
                }
            }
        };
        let seeds = [
            predicted,
            p.skip,
            Mv::default(),
            if x > 0 {
                self.motion[idx - 1].map_or(original, |m| m[1])
            } else {
                original
            },
            if row > 0 {
                self.motion[idx - cols].map_or(original, |m| m[2])
            } else {
                original
            },
            reference.motion[idx].map_or(original, |m| m[0]),
        ];
        for (i, &mv) in seeds.iter().enumerate() {
            if mv != original && !seeds[..i].contains(&mv) {
                check(mv, &mut best);
            }
        }
        // Eight full pixels down to one quarter pixel. Stop when the
        // remaining error is consistent with the luma match and noise.
        for step in [32, 16, 8, 4, 2, 1] {
            if best.0 <= noise + start {
                break;
            }
            let Mv(h, k) = best.1;
            for mv in [
                Mv(h + step, k),
                Mv(h - step, k),
                Mv(h, k + step),
                Mv(h, k - step),
            ] {
                check(mv, &mut best);
            }
        }
        let mv = best.1;
        (mv != original).then_some(Prediction {
            mv: [mv; 4],
            mvd: [mv.minus(predicted); 4],
            exact_luma: false,
            simple: false,
            ..p
        })
    }
}

#[test]
fn isolates_chroma_translation_and_keeps_the_predictor_for_signalling() {
    use super::motion::{Reference, Shape};
    use wmedia_core::Video;
    use wmedia_dsp::h264::DspFns;
    let size = Video {
        width: 48.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let mut reference = Picture::new(size, DspFns::portable());
    reference.y.pixels.fill(80);
    for component in &mut reference.uv {
        for (i, v) in component.pixels.iter_mut().enumerate() {
            *v = (i % 24 * 9) as u8;
        }
    }
    let current = Picture::new(size, DspFns::portable());
    let luma = Plane {
        data: &[80; 48 * 16],
        stride: 48,
    };
    let moved = std::array::from_fn::<_, { 24 * 8 }, _>(|i| ((i % 24 + 4) * 9) as u8);
    let shifted = Plane {
        data: &moved,
        stride: 24,
    };
    let original = Plane {
        data: &reference.uv[0].pixels,
        stride: 24,
    };
    let p = Prediction {
        index: Reference::Explicit(0),
        reference: &reference,
        shape: Shape::Whole,
        mv: [Mv::default(); 4],
        mvd: [Mv(-4, 0); 4],
        skip: Mv::default(),
        simple: true,
        exact_luma: true,
    };
    assert!(
        current
            .color_motion(1, [luma, original, original], p, 24)
            .is_none()
    );
    let other = current
        .color_motion(1, [luma, shifted, shifted], p, 24)
        .unwrap();
    assert_eq!(other.mv, [Mv(32, 0); 4]);
    assert_eq!(other.mvd, [Mv(28, 0); 4]);
    assert!(!other.simple && !other.exact_luma);
    let change = Plane {
        data: &[160; 48 * 16],
        stride: 48,
    };
    assert!(
        current
            .color_motion(1, [change, shifted, shifted], p, 24)
            .is_none()
    );
}

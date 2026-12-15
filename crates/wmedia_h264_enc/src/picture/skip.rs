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
    ) -> Option<Mv> {
        let cols = self.y.stride / 16;
        let (x, y) = (idx % cols * 16, idx / cols * 16);
        if x + 16 > self.y.width || y + 16 > self.y.height {
            return None;
        }
        let (_, mv) = self.predictors(idx);
        let (rx, ry) = (4 * x as i32 + mv.0, 4 * y as i32 + mv.1);
        if !(0..=4 * (self.y.stride as i32 - 16)).contains(&rx)
            || !(0..=4 * (self.y.coded_height as i32 - 16)).contains(&ry)
            || !reference.valid_phase(ry)
        {
            return None;
        }
        let budget = decision::lambda(qp).pow(2)
            / if self.quiet && mv == Mv::default() {
                2
            } else {
                8
            };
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
                (y as i32 + mv.1 / scale) as usize,
            );
            for j in 0..N {
                let a = &src.data[(y + j) * src.stride + x..][..N];
                let b = &reference.pixels[(ry + j) * reference.stride + rx..][..N];
                error += a
                    .iter()
                    .zip(b)
                    .map(|(&a, &b)| u32::from(a.abs_diff(b)).pow(2))
                    .sum::<u32>();
                if error > limit {
                    return false;
                }
                self.pixels[(y + j) * self.stride + x..][..N].copy_from_slice(b);
            }
        } else if N == 16 {
            let mut pred = [[0; 16]; 16];
            let pos = [
                (x as i32 * 4 + mv.0) as usize,
                (y as i32 * 4 + mv.1) as usize,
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
    assert_eq!(decoded.early_skip(&reference, [y, u, v], 0, 30), None);
    assert_eq!(decoded.early_skip(&reference, [y, u, u], 0, 0), None);
    assert_eq!(
        decoded.early_skip(&reference, [y, u, u], 0, 30),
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
    let reference = Picture::new(size, dsp);
    let luma = Plane {
        data: &[4; 64 * 32],
        stride: 64,
    };
    let chroma = Plane {
        data: &[0; 32 * 16],
        stride: 32,
    };
    current.prepare_motion(luma, &reference);
    assert!(current.quiet);
    let change = Plane {
        data: &[120; 32 * 16],
        stride: 32,
    };
    assert!(
        current
            .early_skip(&reference, [luma, chroma, change], 0, 30)
            .is_none()
    );
    assert!(
        current
            .early_skip(&reference, [luma, chroma, chroma], 0, 30)
            .is_some()
    );
    current.prepare_motion(
        Plane {
            data: &[32; 64 * 32],
            stride: 64,
        },
        &reference,
    );
    assert!(!current.quiet);
    assert!(
        current
            .early_skip(&reference, [luma, chroma, chroma], 0, 30)
            .is_none()
    );
}

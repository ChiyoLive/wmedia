//! Motion that straddles a coded picture edge. The normal DSP entry
//! points require the integer part of the block to fit in the plane.
//! Replicate the support samples first, then use the same interpolation.
use super::{Chroma8, Component, Luma16, Picture, Plane};
use wmedia_dsp::h264::Plane8;

impl Picture {
    #[inline]
    pub(super) fn contains_luma(&self, [x, y]: [i32; 2]) -> bool {
        (0..=(self.y.stride as i32 - 16) * 4).contains(&x)
            && (0..=(self.y.rows as i32 - 16) * 4).contains(&y)
            && self.valid_phase(y)
    }

    // Coordinates include the linked rows above this band. A nonempty
    // margin implies another band beyond it. Never extend that seam, even
    // for just a tap of a fractional vertical prediction.
    pub(super) fn can_extend(&self, [x, y]: [i32; 2]) -> bool {
        let r = &self.y;
        if !self.recording_rdo || (self.independent && r.rows == r.coded_height) {
            return false;
        }
        let right = 4 * r.stride as i32;
        let bottom = 4 * r.rows as i32;
        if x <= -64 || x >= right || y <= -64 || y >= bottom {
            return false;
        }
        let pad = if y & 3 == 0 { 0 } else { 12 };
        (r.origin == 0 || y >= pad)
            && (r.origin + r.coded_height == r.rows || y + pad <= bottom - 64)
    }

    #[inline]
    pub(super) fn project_direct(&self, pos: [i32; 2], dst: &mut Luma16) -> Option<()> {
        // Direct mode has always admitted fractional positions on the last
        // integer origin. The explicit search uses a stricter vector bound.
        if !self.recording_rdo {
            if pos[0] < 0 || pos[1] < 0 || !self.valid_phase(pos[1]) {
                return None;
            }
            return self
                .y
                .dsp
                .luma_16x16(self.y.coded(), pos.map(|v| v as usize), dst);
        }
        self.project_luma(pos, dst)
    }

    #[inline]
    pub(super) fn project_luma(&self, pos: [i32; 2], dst: &mut Luma16) -> Option<()> {
        if self.contains_luma(pos) {
            self.y
                .dsp
                .luma_16x16(self.y.coded(), pos.map(|v| v as usize), dst)
        } else if self.can_extend(pos) {
            self.y.extended_luma(pos, dst);
            Some(())
        } else {
            None
        }
    }
}

impl Component {
    fn replicated<const N: usize>(&self, x: i32, y: i32) -> [[u8; N]; N] {
        let mut tile = [[0; N]; N];
        for (j, row) in tile.iter_mut().enumerate() {
            let sy = (y + j as i32).clamp(0, self.rows as i32 - 1) as usize;
            let line = &self.pixels.data[sy * self.stride..][..self.stride];
            if x >= 0 && x as usize + N <= self.stride {
                row.copy_from_slice(&line[x as usize..][..N]);
            } else {
                for (i, pixel) in row.iter_mut().enumerate() {
                    *pixel = line[(x + i as i32).clamp(0, self.stride as i32 - 1) as usize];
                }
            }
        }
        tile
    }

    // Six taps need two extra samples on the left and three on the right.
    pub(super) fn extended_luma(&self, [x, y]: [i32; 2], dst: &mut Luma16) {
        let tile = self.replicated::<21>((x >> 2) - 2, (y >> 2) - 2);
        let phase = [x, y].map(|v| 8 + (v & 3) as usize);
        self.dsp
            .luma_16x16(view(&tile), phase, dst)
            .expect("six-tap window");
    }

    pub(super) fn extended_chroma(&self, [x, y]: [i32; 2]) -> Chroma8 {
        let tile = self.replicated::<9>(x >> 3, y >> 3);
        let phase = [x, y].map(|v| (v & 7) as usize);
        self.dsp
            .chroma_pixels(view(&tile), phase)
            .expect("bilinear window")
    }
}

fn view<const N: usize>(tile: &[[u8; N]; N]) -> Plane8<'_> {
    Plane8::new(
        Plane {
            data: tile.as_flattened(),
            stride: N,
        },
        N,
        N,
    )
    .expect("square tile")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picture::motion::Mv;
    use wmedia_core::Video;
    use wmedia_dsp::h264::DspFns;

    fn square(size: u32) -> Video {
        Video {
            width: size.try_into().unwrap(),
            height: size.try_into().unwrap(),
        }
    }

    // Place a coded block at the centre of a larger portable reference. The
    // whole outer ring is populated independently of the window builder.
    fn pattern(x: usize, y: usize) -> u8 {
        (x * 53 + y * 31 + x * y * 19) as u8
    }

    #[test]
    fn signed_phases_match_a_padded_reference_including_crop_pixels() {
        let mut reference = Picture::new(square(14), DspFns::detect());
        let mut padded = Picture::new(square(80), DspFns::portable());
        reference.recording_rdo = true;
        for (small, large, n) in [
            (&mut reference.y, &mut padded.y, 16),
            (&mut reference.uv[0], &mut padded.uv[0], 8),
        ] {
            for (i, v) in small.pixels.iter_mut().enumerate() {
                *v = pattern(i % n, i / n);
            }
            let pitch = 5 * n;
            for (i, v) in large.pixels.iter_mut().enumerate() {
                let src = |p: usize| p.saturating_sub(2 * n).min(n - 1);
                *v = pattern(src(i % pitch), src(i / pitch));
            }
        }
        for x in [-63, -21, -8, 0, 9, 48] {
            for y in [-61, -8, 0, 17, 55] {
                for h in x..x + 8 {
                    for v in y..y + 8 {
                        let mut result = [[0; 16]; 16];
                        let mut expected = result;
                        reference.project_luma([h, v], &mut result).unwrap();
                        padded
                            .project_luma([128 + h, 128 + v], &mut expected)
                            .unwrap();
                        assert_eq!(result, expected, "luma {h} {v}");
                        let mv = Mv(h, v);
                        let uv = padded.uv[0].predict_chroma_mb(16, 16, mv);
                        assert_eq!(
                            reference.uv[0].predict_chroma_mb(0, 0, mv),
                            uv,
                            "UV {h} {v}"
                        );
                        for (dx, dy) in [(0, 0), (4, 0), (0, 4), (4, 4)] {
                            assert_eq!(
                                reference.uv[0].predict(dx, dy, mv, true),
                                padded.uv[0].predict(dx + 16, dy + 16, mv, true)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn extends_only_at_real_edges_and_respects_filter_support() {
        let mut result = [[0; 16]; 16];
        for margins in [[0, 16], [16, 16], [16, 0]] {
            let mut r = Picture::band(square(16), DspFns::portable(), margins);
            r.independent = true;
            let bottom = (r.y.rows as i32 - 16) * 4;
            assert!(r.project_luma([-1, 64], &mut result).is_none());
            r.recording_rdo = true;
            assert!(r.project_luma([-1, 64], &mut result).is_some());
            assert!(r.project_luma([-64, 64], &mut result).is_none());
            assert!(r.project_luma([64, 64], &mut result).is_none());
            for top in [-9, 1] {
                assert_eq!(
                    r.project_luma([-1, top], &mut result).is_some(),
                    margins[0] == 0
                );
                assert_eq!(
                    r.project_luma([-1, bottom - top], &mut result).is_some(),
                    margins[1] == 0
                );
            }
            assert!(r.project_luma([-1, 13], &mut result).is_some());
            assert!(r.project_luma([-1, bottom - 13], &mut result).is_some());
        }
    }
}

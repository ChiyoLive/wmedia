use super::{Grid, PixelFormat, Plan, Plane, PlaneMut, dimensions};
use wmedia_dsp::pixel::Conversion;

#[inline]
fn row(p: Plane<'_>, y: usize, len: usize) -> &[u8] {
    let start = y * p.stride;
    &p.data[start..start + len]
}

#[inline]
fn output<'a>(p: &'a mut PlaneMut<'_>, y: usize, len: usize) -> &'a mut [u8] {
    let start = y * p.stride;
    &mut p.data[start..start + len]
}

fn copy(src: Plane<'_>, dst: &mut PlaneMut<'_>, w: usize, h: usize) {
    for y in 0..h {
        output(dst, y, w).copy_from_slice(row(src, y, w));
    }
}

impl Plan {
    pub(super) fn run(&self, src: &[Plane<'_>], dst: &mut [PlaneMut<'_>]) {
        if !self.src.rgb() && !self.dst.rgb() && self.chroma.is_none() {
            return self.layout_only(src, dst);
        }
        let (w, h) = dimensions(self.dst.size);
        // At exactly 2:1 every tap is halfway between two samples. Even
        // output dimensions give the same phase on both chroma axes.
        if self.src.format == PixelFormat::Yuv420p
            && self.dst.format == PixelFormat::Yuv420p
            && matches!(&self.chroma, Some(Grid::Linear(..)))
            && dimensions(self.src.size) == (2 * w, 2 * h)
            && w.is_multiple_of(2)
            && h.is_multiple_of(2)
        {
            return self.layout.convert(Conversion::HalfI420, [w, h], src, dst);
        }

        let full = self.full.as_ref().map(Grid::view);
        let chroma = || self.chroma.as_ref().expect("sampled chroma").view();
        let op = match (self.src.rgb(), self.dst.rgb(), self.matrix) {
            (true, false, Some(matrix)) => Conversion::ToYuv {
                full,
                matrix,
                bgr: self.src.format == PixelFormat::Bgra,
            },
            (false, true, Some(matrix)) => Conversion::ToRgb {
                full,
                chroma: chroma(),
                matrix,
                bgr: self.dst.format == PixelFormat::Bgra,
            },
            (true, true, _) => {
                let swap = self.src.format != self.dst.format;
                match full {
                    Some(full) => Conversion::Packed { full, swap },
                    None if swap => Conversion::Swap,
                    None => return copy(src[0], &mut dst[0], 4 * w, h),
                }
            }
            (false, false, _) => Conversion::Planar {
                full: full.expect("resized luma"),
                chroma: chroma(),
            },
            _ => unreachable!("a color conversion requires a resolved matrix"),
        };
        self.layout.convert(op, [w, h], src, dst);
    }

    fn layout_only(&self, src: &[Plane<'_>], dst: &mut [PlaneMut<'_>]) {
        let (w, h) = dimensions(self.dst.size);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        copy(src[0], &mut dst[0], w, h);
        match (src, dst) {
            ([_, u, v], [_, uv]) => {
                for y in 0..ch {
                    self.layout
                        .pack(row(*u, y, cw), row(*v, y, cw), output(uv, y, 2 * cw));
                }
            }
            ([_, uv], [_, u, v]) => {
                for y in 0..ch {
                    self.layout
                        .split(row(*uv, y, 2 * cw), output(u, y, cw), output(v, y, cw));
                }
            }
            (_, out) => {
                let len = if src.len() == 2 { 2 * cw } else { cw };
                for (&p, q) in src[1..].iter().zip(&mut out[1..]) {
                    copy(p, q, len, ch);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Alpha, ColorTags, Filter, Image, Layout, Options, Video};
    use PixelFormat::{Bgra, Nv12, Rgba, Yuv420p, Yuva420p};
    use fearless_simd::Level;

    fn buffers(image: Image) -> Vec<(Vec<u8>, usize)> {
        (0..image.format.planes())
            .map(|i| {
                let (row, h) = image.format.shape(image.size, i).unwrap();
                let stride = row + i + 1;
                let data = (0..stride * (h - 1) + row)
                    .map(|k| (k * 73 + k / 3 + 19 * i) as u8)
                    .collect();
                (data, stride)
            })
            .collect()
    }

    #[test]
    fn fallback_matches_detected_for_nonuniform_frames() {
        let formats = [Bgra, Rgba, Nv12, Yuv420p];
        for filter in [Filter::Bilinear, Filter::Bicubic] {
            for width in [1, 2, 3, 4, 5, 7, 8, 9, 65] {
                let src_size = Video::new(65, 5).unwrap();
                let dst_size = Video::new(width, if width == 65 { 5 } else { 3 }).unwrap();
                let image = |size, format| {
                    let img = Image::new(size, format);
                    if img.rgb() {
                        img
                    } else {
                        img.with_color(ColorTags::BT709)
                    }
                };
                for input in formats.into_iter().chain([Yuva420p]) {
                    let src = image(src_size, input);
                    let data = buffers(src);
                    let planes: Vec<_> = data
                        .iter()
                        .map(|(data, stride)| Plane {
                            data,
                            stride: *stride,
                        })
                        .collect();
                    for output in formats {
                        let dst = image(dst_size, output);
                        if input == Yuva420p && !dst.rgb() {
                            continue;
                        }
                        let mut plan = Plan::new(
                            src,
                            dst,
                            Options {
                                filter,
                                alpha: Alpha::Discard,
                                ..Default::default()
                            },
                        )
                        .unwrap();
                        let run = |plan: &Plan| {
                            let mut out = buffers(dst);
                            let mut dest: Vec<_> = out
                                .iter_mut()
                                .map(|(data, stride)| PlaneMut {
                                    data,
                                    stride: *stride,
                                })
                                .collect();
                            plan.convert(&planes, &mut dest).unwrap();
                            out
                        };
                        let detected = run(&plan);
                        plan.layout = Layout::new(Level::fallback());
                        assert_eq!(
                            detected,
                            run(&plan),
                            "{input:?} to {output:?}, {width}, {filter:?}"
                        );
                    }
                }
            }
        }
    }
}

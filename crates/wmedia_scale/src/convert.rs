use super::{Grid, PixelFormat, Plan, Plane, PlaneMut, dimensions};
use fearless_simd::{Level, dispatch, f32x4 as F, prelude::*};
use wmedia_dsp::pixel::{Matrix, codes, half_row, quantize, store, swap_rb, unpack};

#[inline]
fn row(p: Plane<'_>, y: usize, len: usize) -> &[u8] {
    let start = y * p.stride;
    &p.data[start..start + len]
}

#[inline]
pub(super) fn output<'a>(p: &'a mut PlaneMut<'_>, y: usize, len: usize) -> &'a mut [u8] {
    let start = y * p.stride;
    &mut p.data[start..start + len]
}

fn copy(src: Plane<'_>, dst: &mut PlaneMut<'_>, w: usize, h: usize) {
    for y in 0..h {
        output(dst, y, w).copy_from_slice(row(src, y, w));
    }
}

// Four adjacent outputs share a row. Repeating the final column also gives
// the prescribed right-edge extension for odd-width 4:2:0 chroma cells.
#[inline(always)]
pub(super) fn columns(x: usize, width: usize) -> [usize; 4] {
    std::array::from_fn(|i| (x + i).min(width - 1))
}

#[inline(always)]
fn rgb<S: Simd>(s: S, p: Plane<'_>, x: [usize; 4], y: usize, bgr: bool) -> [F<S>; 4] {
    let r = if bgr { 2 } else { 0 };
    [r, 1, 2 - r, 3].map(|k| F::from_fn(s, |i| p.data[y * p.stride + 4 * x[i] + k] as f32))
}

#[inline(always)]
fn luma<S: Simd>(s: S, p: Plane<'_>, grid: Option<&Grid>, x: [usize; 4], y: usize) -> F<S> {
    let get =
        |cols: [usize; 4], row: usize| [F::from_fn(s, |i| p.data[row * p.stride + cols[i]] as f32)];
    match grid {
        Some(g) => g.sample(s, x, y, get)[0],
        None => get(x, y)[0],
    }
}

#[inline(always)]
fn chroma<S: Simd>(s: S, src: &[Plane<'_>], g: &Grid, x: [usize; 4], y: usize) -> [F<S>; 2] {
    let p = src[1];
    if src.len() == 2 {
        g.sample(s, x, y, |cols, row| {
            [0, 1].map(|k| F::from_fn(s, |i| p.data[row * p.stride + 2 * cols[i] + k] as f32))
        })
    } else {
        g.sample(s, x, y, |cols, row| {
            [p, src[2]]
                .map(|plane| F::from_fn(s, |i| plane.data[row * plane.stride + cols[i]] as f32))
        })
    }
}

#[inline]
fn put_uv(dst: &mut [PlaneMut<'_>], x: usize, y: usize, [u, v]: [f32; 2]) {
    if dst.len() == 2 {
        let at = y * dst[1].stride + 2 * x;
        dst[1].data[at..at + 2].copy_from_slice(&[quantize(u), quantize(v)]);
    } else {
        dst[1].data[y * dst[1].stride + x] = quantize(u);
        dst[2].data[y * dst[2].stride + x] = quantize(v);
    }
}

#[inline(always)]
fn premultiply<S: Simd>([r, g, b, a]: [F<S>; 4]) -> [F<S>; 4] {
    [r * a, g * a, b * a, a]
}

#[inline(always)]
fn filtered<S: Simd>(dst: &mut [u8], [r, g, b, a]: [F<S>; 4], bgr: bool) {
    let zero = F::splat(a.simd, 0.);
    let visible = (a + 0.5).simd_ge(1.);
    let divisor = visible.select(a, F::splat(a.simd, 1.));
    let [r, g, b] = [r, g, b].map(|c| visible.select(c / divisor, zero));
    store(dst, [r, g, b, a], bgr);
}

// Exact bilinear reduction with only one rounding step. The largest
// sum, including the rounding bias, is 1022 and fits in u16.
#[inline(always)]
fn half<S: Simd>(s: S, src: Plane<'_>, dst: &mut PlaneMut<'_>, w: usize, h: usize) {
    for y in 0..h {
        let top = row(src, 2 * y, 2 * w);
        let bottom = row(src, 2 * y + 1, 2 * w);
        let out = output(dst, y, w);
        half_row(s, top, bottom, out);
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
        if let ([l, u, v], [a, b, c]) = (src, &mut *dst)
            && matches!(&self.chroma, Some(Grid::Linear(..)))
            && dimensions(self.src.size) == (2 * w, 2 * h)
            && w.is_multiple_of(2)
            && h.is_multiple_of(2)
        {
            dispatch!(self.layout.level(), s => {
                half(s, *l, a, w, h);
                half(s, *u, b, w / 2, h / 2);
                half(s, *v, c, w / 2, h / 2);
            });
            return;
        }
        // All floating-point batches are 128 bits. Match the ambient target
        // so callbacks in the sampling loop can inline into their callers.
        let level = if self.layout.level().is_fallback() {
            self.layout.level()
        } else {
            Level::baseline()
        };
        dispatch!(level, s => self.convert_pixels(s, src, dst));
    }

    #[inline(always)]
    fn convert_pixels<S: Simd>(&self, s: S, src: &[Plane<'_>], dst: &mut [PlaneMut<'_>]) {
        match (self.src.rgb(), self.dst.rgb(), self.matrix) {
            (true, false, Some(m)) => self.to_yuv(s, src[0], dst, m),
            (false, true, Some(m)) => self.to_rgb(s, src, &mut dst[0], m),
            (true, true, _) => self.packed(s, src[0], &mut dst[0]),
            _ => self.planar(s, src, dst),
        }
    }

    #[inline(always)]
    fn planar<S: Simd>(&self, s: S, src: &[Plane<'_>], dst: &mut [PlaneMut<'_>]) {
        let (w, h) = dimensions(self.dst.size);
        let cw = w.div_ceil(2);
        let grid = self.chroma.as_ref().expect("resized chroma");
        for y in 0..h {
            for (j, p) in output(&mut dst[0], y, w).chunks_mut(4).enumerate() {
                let l = luma(s, src[0], self.full.as_ref(), columns(j * 4, w), y);
                for (i, d) in p.iter_mut().enumerate() {
                    *d = quantize(l[i]);
                }
            }
        }
        for y in 0..h.div_ceil(2) {
            for x in (0..cw).step_by(4) {
                let [u, v] = chroma(s, src, grid, columns(x, cw), y);
                for i in 0..4.min(cw - x) {
                    put_uv(dst, x + i, y, [u[i], v[i]]);
                }
            }
        }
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

    #[inline(always)]
    fn packed<S: Simd>(&self, s: S, src: Plane<'_>, dst: &mut PlaneMut<'_>) {
        let (w, h) = dimensions(self.dst.size);
        let swap = self.src.format != self.dst.format;
        let Some(grid) = &self.full else {
            if !swap {
                return copy(src, dst, w * 4, h);
            }
            dispatch!(self.layout.level(), token => {
                for y in 0..h {
                    swap_rb(token, row(src, y, w * 4), output(dst, y, w * 4));
                }
            });
            return;
        };
        for y in 0..h {
            for (j, d) in output(dst, y, w * 4).chunks_mut(16).enumerate() {
                let x = columns(j * 4, w);
                let value = grid.sample(s, x, y, |x, y| premultiply(rgb(s, src, x, y, false)));
                filtered(d, value, swap);
            }
        }
    }

    #[inline(always)]
    fn to_rgb<S: Simd>(&self, s: S, src: &[Plane<'_>], dst: &mut PlaneMut<'_>, matrix: Matrix) {
        let (w, h) = dimensions(self.dst.size);
        let bgr = self.dst.format == PixelFormat::Bgra;
        let grid = self.chroma.as_ref().expect("YUV to RGB has a chroma grid");
        let straight = |x, y| {
            let l = luma(s, src[0], None, x, y);
            let [u, v] = chroma(s, src, grid, x, y);
            let [r, g, b] = matrix.rgb([l, u, v]).map(|c| c.max(0.).min(255.));
            [r, g, b, luma(s, src[3], None, x, y)]
        };
        for y in 0..h {
            for (j, d) in output(dst, y, w * 4).chunks_mut(16).enumerate() {
                let x = columns(j * 4, w);
                if src.len() == 4 {
                    if let Some(full) = &self.full {
                        let value = full.sample(s, x, y, |x, y| premultiply(straight(x, y)));
                        filtered(d, value, bgr);
                    } else {
                        store(d, straight(x, y), bgr);
                    }
                } else {
                    let l = luma(s, src[0], self.full.as_ref(), x, y);
                    let [u, v] = chroma(s, src, grid, x, y);
                    let [r, g, b] = matrix.rgb([l, u, v]);
                    store(d, [r, g, b, F::splat(s, 255.)], bgr);
                }
            }
        }
    }

    #[inline(always)]
    fn to_yuv<S: Simd>(&self, s: S, src: Plane<'_>, dst: &mut [PlaneMut<'_>], matrix: Matrix) {
        let (w, h) = dimensions(self.dst.size);
        let bgr = self.src.format == PixelFormat::Bgra;
        let get = |x, y| {
            let [r, g, b, _] = rgb(s, src, x, y, bgr);
            [r, g, b]
        };
        let pixel = |x: [usize; 4], y| {
            matrix.yuv(match &self.full {
                Some(g) => g.sample(s, x, y, get),
                None if x[0] + 4 <= w => {
                    let at = y * src.stride + x[0] * 4;
                    unpack(s, src.data[at..at + 16].try_into().unwrap(), bgr)
                }
                None => get(x, y),
            })
        };
        for y in (0..h).step_by(2) {
            let next = (y + 1).min(h - 1);
            for x in (0..w).step_by(4) {
                let cols = columns(x, w);
                let [l, u, v] = pixel(cols, y);
                let [m, p, q] = pixel(cols, next);
                let count = 4.min(w - x);
                let plane = &mut dst[0];
                let (top, bottom) = (codes(l), codes(m));
                for i in 0..count {
                    plane.data[y * plane.stride + x + i] = top[i] as u8;
                    plane.data[next * plane.stride + x + i] = bottom[i] as u8;
                }
                for i in (0..count).step_by(2) {
                    let avg = |a: F<S>, b: F<S>| (a[i] + a[i + 1] + b[i] + b[i + 1]) * 0.25;
                    put_uv(dst, (x + i) / 2, y / 2, [avg(u, p), avg(v, q)]);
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

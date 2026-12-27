use super::{Grid, PixelFormat, Plan, Plane, PlaneMut, dimensions};
use wmedia_dsp::pixel::{Matrix, quantize};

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

#[inline]
fn rgb(p: Plane<'_>, x: usize, y: usize, bgr: bool) -> [f32; 4] {
    let i = y * p.stride + 4 * x;
    let t = &p.data[i..i + 4];
    let r = if bgr { 2 } else { 0 };
    [t[r] as f32, t[1] as f32, t[2 - r] as f32, t[3] as f32]
}

#[inline]
pub(super) fn store(dst: &mut [u8], [r, g, b, a]: [f32; 4], bgr: bool) {
    let bytes = if bgr { [b, g, r, a] } else { [r, g, b, a] };
    dst.copy_from_slice(&bytes.map(quantize));
}

#[inline]
fn luma(p: Plane<'_>, grid: Option<&Grid>, x: usize, y: usize) -> f32 {
    let get = |x: usize, y: usize| [p.data[y * p.stride + x] as f32];
    match grid {
        Some(g) => g.sample(x, y, get)[0],
        None => get(x, y)[0],
    }
}

#[inline]
fn chroma(src: &[Plane<'_>], g: &Grid, x: usize, y: usize) -> [f32; 2] {
    let p = src[1];
    if src.len() == 2 {
        g.sample(x, y, |x, y| {
            let at = y * p.stride + 2 * x;
            [p.data[at] as f32, p.data[at + 1] as f32]
        })
    } else {
        let q = src[2];
        g.sample(x, y, |x, y| {
            [
                p.data[y * p.stride + x] as f32,
                q.data[y * q.stride + x] as f32,
            ]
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

#[inline]
fn filtered(dst: &mut [u8], [r, g, b, a]: [f32; 4], bgr: bool) {
    if quantize(a) == 0 {
        dst.fill(0);
    } else {
        store(dst, [r / a, g / a, b / a, a], bgr);
    }
}

impl Plan {
    pub(super) fn run(&self, src: &[Plane<'_>], dst: &mut [PlaneMut<'_>]) {
        match (self.src.rgb(), self.dst.rgb(), self.matrix) {
            (true, false, Some(matrix)) => self.to_yuv(src[0], dst, matrix),
            (false, true, Some(matrix)) => self.to_rgb(src, &mut dst[0], matrix),
            (true, true, _) => self.packed(src[0], &mut dst[0]),
            _ => self.planar(src, dst),
        }
    }

    fn planar(&self, src: &[Plane<'_>], dst: &mut [PlaneMut<'_>]) {
        let (w, h) = dimensions(self.dst.size);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        if let Some(grid) = &self.chroma {
            for y in 0..h {
                for (x, p) in output(&mut dst[0], y, w).iter_mut().enumerate() {
                    *p = quantize(luma(src[0], self.full.as_ref(), x, y));
                }
            }
            for y in 0..ch {
                for x in 0..cw {
                    put_uv(dst, x, y, chroma(src, grid, x, y));
                }
            }
            return;
        }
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

    fn packed(&self, src: Plane<'_>, dst: &mut PlaneMut<'_>) {
        let (w, h) = dimensions(self.dst.size);
        let swap = self.src.format != self.dst.format;
        let Some(g) = &self.full else {
            if !swap {
                return copy(src, dst, 4 * w, h);
            }
            for y in 0..h {
                for (c, d) in row(src, y, 4 * w)
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(output(dst, y, 4 * w).as_chunks_mut::<4>().0)
                {
                    d.copy_from_slice(&[c[2], c[1], c[0], c[3]]);
                }
            }
            return;
        };
        for y in 0..h {
            for (x, d) in output(dst, y, 4 * w)
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                let value = g.sample(x, y, |x, y| {
                    let [r, g, b, a] = rgb(src, x, y, false);
                    [r * a, g * a, b * a, a]
                });
                filtered(d, value, swap);
            }
        }
    }

    fn to_rgb(&self, src: &[Plane<'_>], dst: &mut PlaneMut<'_>, matrix: Matrix) {
        let (w, h) = dimensions(self.dst.size);
        let bgr = self.dst.format == PixelFormat::Bgra;
        let grid = self.chroma.as_ref().expect("YUV to RGB has a chroma grid");
        if let [_, _, _, alpha] = src {
            let straight = |x: usize, y: usize| {
                let l = luma(src[0], None, x, y);
                let [u, v] = chroma(src, grid, x, y);
                let [r, g, b] = matrix.rgb([l, u, v]).map(|n| n.clamp(0., 255.));
                [r, g, b, alpha.data[y * alpha.stride + x] as f32]
            };
            for y in 0..h {
                for (x, d) in output(dst, y, 4 * w)
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .enumerate()
                {
                    if let Some(full) = &self.full {
                        let value = full.sample(x, y, |x, y| {
                            let [r, g, b, a] = straight(x, y);
                            [r * a, g * a, b * a, a]
                        });
                        filtered(d, value, bgr);
                    } else {
                        store(d, straight(x, y), bgr);
                    }
                }
            }
            return;
        }
        for y in 0..h {
            for (x, d) in output(dst, y, 4 * w)
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                let l = luma(src[0], self.full.as_ref(), x, y);
                let [u, v] = chroma(src, grid, x, y);
                let [r, g, b] = matrix.rgb([l, u, v]);
                store(d, [r, g, b, 255.], bgr);
            }
        }
    }

    // Work on one output chroma cell at a time. Edge pixels contribute twice
    // when only one column or row of the last 2x2 cell is visible.
    fn to_yuv(&self, src: Plane<'_>, dst: &mut [PlaneMut<'_>], matrix: Matrix) {
        let (w, h) = dimensions(self.dst.size);
        let bgr = self.src.format == PixelFormat::Bgra;
        let get = |x, y| {
            let [r, g, b, _] = rgb(src, x, y, bgr);
            [r, g, b]
        };
        let pixel = |x: usize, y: usize| {
            matrix.yuv(match &self.full {
                None => get(x, y),
                Some(g) => g.sample(x, y, get),
            })
        };
        for y in (0..h).step_by(2) {
            let next = (y + 1).min(h - 1);
            for x in (0..w).step_by(2) {
                let right = (x + 1).min(w - 1);
                let a = pixel(x, y);
                let b = pixel(right, y);
                let c = pixel(x, next);
                let d = pixel(right, next);
                let p = &mut dst[0];
                p.data[y * p.stride + x] = quantize(a[0]);
                p.data[y * p.stride + right] = quantize(b[0]);
                p.data[next * p.stride + x] = quantize(c[0]);
                p.data[next * p.stride + right] = quantize(d[0]);
                let avg = |i: usize| (a[i] + b[i] + c[i] + d[i]) * 0.25;
                put_uv(dst, x / 2, y / 2, [avg(1), avg(2)]);
            }
        }
    }
}

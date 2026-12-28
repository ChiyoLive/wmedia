//! Pixel loops over a borrowed sampling plan. No CPU or format detection.
use super::{
    color::{codes, quantize, store, unpack},
    filter::half_row,
    layout::swap_rb,
};
use crate::pixel::{Conversion, Grid};
use fearless_simd::{f32x4 as F, prelude::*};
use wmedia_core::{Plane, PlaneMut};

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

// Four adjacent outputs share a row. Repeating the final column also gives
// the prescribed right-edge extension for odd-width 4:2:0 chroma cells.
#[inline(always)]
fn columns(x: usize, width: usize) -> [usize; 4] {
    std::array::from_fn(|i| (x + i).min(width - 1))
}

#[inline(always)]
fn rgb<S: Simd>(s: S, p: Plane<'_>, x: [usize; 4], y: usize, bgr: bool) -> [F<S>; 4] {
    let r = if bgr { 2 } else { 0 };
    [r, 1, 2 - r, 3].map(|k| F::from_fn(s, |i| p.data[y * p.stride + 4 * x[i] + k] as f32))
}

#[inline(always)]
fn luma<S: Simd>(s: S, p: Plane<'_>, grid: Option<&Grid<'_>>, x: [usize; 4], y: usize) -> F<S> {
    let get =
        |cols: [usize; 4], row: usize| [F::from_fn(s, |i| p.data[row * p.stride + cols[i]] as f32)];
    match grid {
        Some(g) => g.sample(s, x, y, get)[0],
        None => get(x, y)[0],
    }
}

#[inline(always)]
fn chroma<S: Simd>(s: S, src: &[Plane<'_>], g: &Grid<'_>, x: [usize; 4], y: usize) -> [F<S>; 2] {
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

#[inline(always)]
pub(in crate::pixel) fn run<S: Simd>(
    s: S,
    op: Conversion<'_>,
    [w, h]: [usize; 2],
    src: &[Plane<'_>],
    dst: &mut [PlaneMut<'_>],
) {
    match op {
        Conversion::HalfI420 => {
            let ([y, u, v], [a, b, c]) = (src, dst) else {
                panic!("I420 requires three planes");
            };
            assert!(w.is_multiple_of(2) && h.is_multiple_of(2));
            half(s, *y, a, w, h);
            half(s, *u, b, w / 2, h / 2);
            half(s, *v, c, w / 2, h / 2);
        }
        Conversion::Swap => {
            for y in 0..h {
                swap_rb(s, row(src[0], y, w * 4), output(&mut dst[0], y, w * 4));
            }
        }
        Conversion::Planar { full, chroma: grid } => {
            let cw = w.div_ceil(2);
            for y in 0..h {
                for (j, p) in output(&mut dst[0], y, w).chunks_mut(4).enumerate() {
                    let l = luma(s, src[0], Some(&full), columns(j * 4, w), y);
                    for (i, d) in p.iter_mut().enumerate() {
                        *d = quantize(l[i]);
                    }
                }
            }
            for y in 0..h.div_ceil(2) {
                for x in (0..cw).step_by(4) {
                    let [u, v] = chroma(s, src, &grid, columns(x, cw), y);
                    for i in 0..4.min(cw - x) {
                        put_uv(dst, x + i, y, [u[i], v[i]]);
                    }
                }
            }
        }

        Conversion::Packed { full: grid, swap } => {
            let src = src[0];
            let dst = &mut dst[0];
            for y in 0..h {
                for (j, d) in output(dst, y, w * 4).chunks_mut(16).enumerate() {
                    let x = columns(j * 4, w);
                    let value = grid.sample(s, x, y, |x, y| premultiply(rgb(s, src, x, y, false)));
                    filtered(d, value, swap);
                }
            }
        }

        Conversion::ToRgb {
            full,
            chroma: grid,
            matrix,
            bgr,
        } => {
            let dst = &mut dst[0];
            let straight = |x, y| {
                let l = luma(s, src[0], None, x, y);
                let [u, v] = chroma(s, src, &grid, x, y);
                let [r, g, b] = matrix.rgb([l, u, v]).map(|c| c.max(0.).min(255.));
                [r, g, b, luma(s, src[3], None, x, y)]
            };
            for y in 0..h {
                for (j, d) in output(dst, y, w * 4).chunks_mut(16).enumerate() {
                    let x = columns(j * 4, w);
                    if src.len() == 4 {
                        if let Some(full) = &full {
                            let value = full.sample(s, x, y, |x, y| premultiply(straight(x, y)));
                            filtered(d, value, bgr);
                        } else {
                            store(d, straight(x, y), bgr);
                        }
                    } else {
                        let l = luma(s, src[0], full.as_ref(), x, y);
                        let [u, v] = chroma(s, src, &grid, x, y);
                        let [r, g, b] = matrix.rgb([l, u, v]);
                        store(d, [r, g, b, F::splat(s, 255.)], bgr);
                    }
                }
            }
        }

        Conversion::ToYuv { full, matrix, bgr } => {
            let src = src[0];
            let get = |x, y| {
                let [r, g, b, _] = rgb(s, src, x, y, bgr);
                [r, g, b]
            };
            // Select the source reader once. A direct conversion does not
            // need the grid or a filter choice in the inner loop.
            if let Some(grid) = full {
                write_yuv([w, h], dst, |x, y| matrix.yuv(grid.sample(s, x, y, get)));
            } else {
                write_yuv([w, h], dst, |x, y| {
                    let rgb = if x[0] + 4 <= w {
                        let at = y * src.stride + x[0] * 4;
                        unpack(s, src.data[at..at + 16].try_into().unwrap(), bgr)
                    } else {
                        get(x, y)
                    };
                    matrix.yuv(rgb)
                });
            }
        }
        Conversion::Yuy2 {
            full,
            chroma,
            matrix,
            bgr,
        } => {
            let src = src[0];
            let dst = &mut dst[0];
            for y in 0..h {
                for (j, d) in output(dst, y, w * 4).chunks_mut(16).enumerate() {
                    let x = columns(j * 4, w);
                    let [l] = full.sample(s, x, y, |col, row| {
                        [F::from_fn(s, |i| {
                            src.data[src.stride * row + 2 * col[i]] as f32
                        })]
                    });
                    let [u, v] = chroma.sample(s, x, y, |col, row| {
                        [1, 3].map(|k| {
                            F::from_fn(s, |i| src.data[src.stride * row + 4 * col[i] + k] as f32)
                        })
                    });
                    let [r, g, b] = matrix.rgb([l, u, v]);
                    store(d, [r, g, b, F::splat(s, 255.)], bgr);
                }
            }
        }
    }
}

// Adjacent output rows share one chroma sample for each 2×2 cell.
#[inline(always)]
fn write_yuv<S: Simd>(
    [w, h]: [usize; 2],
    dst: &mut [PlaneMut<'_>],
    pixel: impl Fn([usize; 4], usize) -> [F<S>; 3],
) {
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

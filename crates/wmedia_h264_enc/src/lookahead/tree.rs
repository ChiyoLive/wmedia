//! Display-order block dependencies. Rolling quarter-resolution luma grids
//! and one compact motion field per queued successor.
use super::{Entry, Frame, Yuv420p};
use crate::tuning::TemporalModel;
use std::collections::VecDeque;
use std::sync::Arc;

mod visibility;

#[derive(Default)]
struct Image {
    data: Vec<u8>,
    stride: usize,
    rows: usize,
}

const PAN_REACH: usize = 96;
const PAN_MARGIN: usize = 6;
const GRID_SAMPLES: usize = 128;

fn pan_reach(stride: usize) -> usize {
    (stride / 3).min(PAN_REACH)
}

// Jitter a 16 by 8 grid inside the common area. The first two cycles
// already visit every row for the coarse comparison.
fn sample_points(
    stride: usize,
    rows: usize,
    horizontal: usize,
    vertical: usize,
) -> impl Iterator<Item = [usize; 2]> {
    (0..GRID_SAMPLES).map(move |i| {
        let col = i % 16;
        let row = (i % 8 * 3 + i / 16) % 8;
        let x = horizontal + (col * 31 + i * 17 / 16 % 31) * (stride - 2 * horizontal) / (16 * 31);
        let y = vertical + (row * 29 + i * 13 % 29) * (rows - 2 * vertical) / (8 * 29);
        [x, y]
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PanEstimate {
    /// Displacement from the current picture to its reference, in quarter-pels.
    pub shift: [i32; 2],
    /// Reduction in sampled error relative to zero motion, in units of 1/1024.
    pub savings: u32,
}

impl PanEstimate {
    fn from_preview((cells, savings): ([i8; 2], u32)) -> Self {
        // One preview cell spans four luma pixels.
        Self {
            shift: cells.map(|v| i32::from(v) * 16),
            savings,
        }
    }
}

/// Source previews for immediate High. Only a successfully coded picture
/// advances the reference, including when an IDR replaces the previous GOP.
#[derive(Default)]
pub(crate) struct Pan {
    previous: Image,
    current: Image,
    spans: Vec<[usize; 2]>,
    grid: Vec<(usize, u8)>,
}

impl Pan {
    fn setup(&mut self, frame: &Frame<Yuv420p>) -> bool {
        if self.spans.is_empty() {
            let size = frame.view().size();
            let stride = (size.width.get() as usize).div_ceil(16) * 4;
            let rows = (size.height.get() as usize).div_ceil(16) * 4;
            if stride < 24 || rows < 24 {
                return false;
            }
            // The input geometry is fixed. Cache each sample position and
            // the span of each row reachable at any pan offset.
            let reach = pan_reach(stride);
            self.spans.resize(rows, [stride, 0]);
            self.grid.reserve_exact(GRID_SAMPLES);
            for [x, y] in sample_points(stride, rows, reach, PAN_MARGIN) {
                self.grid.push((y * stride + x, 0));
                for [lo, hi] in &mut self.spans[y - PAN_MARGIN..=y + PAN_MARGIN] {
                    *lo = (*lo).min(x - reach);
                    *hi = (*hi).max(x + reach + 1);
                }
            }
            // Round out to complete macroblocks. Rows with no samples
            // become empty ranges and the edge cells still clamp below.
            for [lo, hi] in &mut self.spans {
                *lo = (*lo).min(*hi) / 4 * 4;
                *hi = hi.next_multiple_of(4).min(stride);
            }
        }
        true
    }

    pub(crate) fn prepare(&mut self, frame: &Frame<Yuv420p>, idr: bool) -> PanEstimate {
        if !self.setup(frame) {
            return PanEstimate::default();
        }
        self.current.load_spans(frame, &self.spans);
        if idr || self.previous.data.is_empty() {
            return PanEstimate::default();
        }
        PanEstimate::from_preview(self.current.search_axis(
            &self.previous,
            &mut self.grid,
            pan_reach(self.current.stride),
            PAN_MARGIN,
        ))
    }

    // Only the previous picture needs a complete search window. Read
    // the current samples directly and let the slices build the next one.
    pub(crate) fn prepare_sliced(
        &mut self,
        input: &Frame<Yuv420p>,
        idr: bool,
    ) -> (PanEstimate, Option<PanRows<'_>>) {
        if !self.setup(input) {
            return (PanEstimate::default(), None);
        }
        let frame = input.view();
        let width = frame.size().width.get() as usize;
        let height = frame.size().height.get() as usize;
        self.current.rows = 0;
        let rows = self.current.add_rows(width, height, &self.spans);
        if idr || self.previous.data.is_empty() {
            return (PanEstimate::default(), Some(rows));
        }
        let plane = frame.plane(0).expect("I420 luma");
        let stride = self.previous.stride;
        let estimate =
            self.previous
                .search_samples(&mut self.grid, pan_reach(stride), PAN_MARGIN, |pos| {
                    // The search margins keep this central 2x2 inside the
                    // visible picture even at a partial macroblock.
                    let (x, y) = (pos % stride, pos / stride);
                    let start = (4 * y + 1) * plane.stride + 4 * x + 1;
                    let pair = |i: usize| u16::from(plane.data[i]) + u16::from(plane.data[i + 1]);
                    ((pair(start) + pair(start + plane.stride) + 2) >> 2) as u8
                });
        (PanEstimate::from_preview(estimate), Some(rows))
    }

    pub(crate) fn commit(&mut self) {
        std::mem::swap(&mut self.previous, &mut self.current);
    }

    pub(crate) fn reset(&mut self) {
        self.previous.data.clear();
    }
}

/// Exclusive rows of a reusable quarter-resolution preview.
pub(crate) struct PanRows<'a> {
    data: &'a mut [u8],
    spans: &'a [[usize; 2]],
    stride: usize,
    top: usize,
}

impl PanRows<'_> {
    #[cfg(any(test, all(feature = "rayon", not(target_arch = "wasm32"))))]
    pub(crate) fn split_at(self, luma_row: usize) -> (Self, Self) {
        let top = luma_row / 4;
        let (a, b) = self.data.split_at_mut((top - self.top) * self.stride);
        (
            Self { data: a, ..self },
            Self {
                data: b,
                top,
                ..self
            },
        )
    }

    #[cfg(any(test, all(feature = "rayon", not(target_arch = "wasm32"))))]
    pub(crate) fn fill(self, frame: &wmedia_core::FrameRef<'_, Yuv420p>) {
        self.write(
            frame.plane(0).expect("I420 luma"),
            frame.size().width.get() as usize,
            frame.size().height.get() as usize,
        );
    }

    fn write(self, y: wmedia_core::Plane<'_>, width: usize, height: usize) {
        // Average the centre 2x2 of each 4x4 cell. Extend the visible
        // edge for a partial macroblock, never sample stride padding.
        for (i, row) in self.data.chunks_exact_mut(self.stride).enumerate() {
            let j = self.top + i;
            let top = (4 * j + 1).min(height - 1);
            let bottom = (4 * j + 2).min(height - 1);
            let a = &y.data[top * y.stride..][..width];
            let b = &y.data[bottom * y.stride..][..width];
            // Keep the full cells free of edge clamps so the compiler can
            // vectorize the horizontal reduction, including padded strides.
            let full = width / 4;
            let (cells, edge) = row.split_at_mut(full);
            let [lo, hi] = self.spans.get(j).copied().unwrap_or([0, full]);
            for ((v, a), b) in cells[lo..hi.min(full)]
                .iter_mut()
                .zip(a[4 * lo..].as_chunks::<4>().0)
                .zip(b[4 * lo..].as_chunks::<4>().0)
            {
                // Load whole cells so adjacent pairs share a vector load.
                let pair = |cell| {
                    let pixels = u32::from_le_bytes(cell);
                    ((pixels >> 8) & 255) + ((pixels >> 16) & 255)
                };
                *v = ((pair(*a) + pair(*b) + 2) >> 2) as u8;
            }
            for (i, v) in edge.iter_mut().enumerate() {
                let i = full + i;
                let l = (4 * i + 1).min(width - 1);
                let r = (4 * i + 2).min(width - 1);
                *v = ((u16::from(a[l]) + u16::from(a[r]) + u16::from(b[l]) + u16::from(b[r]) + 2)
                    >> 2) as u8;
            }
        }
    }
}

impl Image {
    fn load(&mut self, input: &Frame<Yuv420p>) {
        self.load_spans(input, &[]);
    }

    fn load_spans(&mut self, input: &Frame<Yuv420p>, spans: &[[usize; 2]]) {
        let frame = input.view();
        let y = frame.plane(0).expect("I420 luma");
        let width = frame.size().width.get() as usize;
        let height = frame.size().height.get() as usize;
        // Keep the length so resize need not clear the previous preview.
        // Every cell the caller can read is overwritten.
        self.rows = 0;
        self.append(y, width, height, spans);
    }

    fn append(
        &mut self,
        y: wmedia_core::Plane<'_>,
        width: usize,
        height: usize,
        spans: &[[usize; 2]],
    ) {
        self.add_rows(width, height, spans).write(y, width, height);
    }

    fn add_rows<'a>(
        &'a mut self,
        width: usize,
        height: usize,
        spans: &'a [[usize; 2]],
    ) -> PanRows<'a> {
        self.stride = width.div_ceil(16) * 4;
        let start = self.stride * self.rows;
        self.rows += height.div_ceil(16) * 4;
        self.data.resize(self.stride * self.rows, 0);
        PanRows {
            data: &mut self.data[start..],
            spans,
            stride: self.stride,
            top: 0,
        }
    }

    // Sample whole 4x4 cells across the quarter-size image. Search each
    // pair at most once. The planning window reuses the resulting costs.
    fn cost(&self, reference: &Self) -> u32 {
        let cols = self.stride / 4;
        let n = self.data.len() / 16;
        let mut seed = Link::default();
        let mut sum = 0;
        for i in (0..n).step_by(n.div_ceil(160)) {
            let (x, y) = (i % cols * 4, i / cols * 4);
            let src = self.block(x, y);
            seed = Link::group_match(src, reference, x, y, seed);
            let pred = reference.block(
                x.wrapping_add_signed(seed.dx as isize),
                y.wrapping_add_signed(seed.dy as isize),
            );
            let err = sad(src, pred);
            sum += 16 + err.min(512);
        }
        sum
    }

    // Propose one translation per pair of source pictures. One cell here
    // spans four luma samples. A fast pan can exceed the local search
    // radius even before the B pictures in a group have been skipped.
    fn translation(&self, reference: &Self) -> [i8; 2] {
        if self.stride < 24 || self.rows < 24 {
            return [0; 2];
        }
        // A common central crop can miss a panning background behind
        // a moving foreground. Keep the transverse field of view wide
        // for each axis and compare their relative error reductions.
        let pan = self.axis_translation(reference, false);
        let scroll = self.axis_translation(reference, true);
        if scroll.1 > pan.1 { scroll.0 } else { pan.0 }
    }

    // Return a displacement and its savings relative to zero motion.
    // A merely plausible pan must not hide a much better scroll.
    fn axis_translation(&self, reference: &Self, vertical_only: bool) -> ([i8; 2], u32) {
        let horizontal = if vertical_only {
            6
        } else {
            pan_reach(self.stride)
        };
        let vertical = if vertical_only {
            (self.rows / 3).min(64)
        } else {
            PAN_MARGIN
        };
        let mut grid = [(0usize, 0u8); GRID_SAMPLES];
        let points = sample_points(self.stride, self.rows, horizontal, vertical);
        for ((pos, _), [x, y]) in grid.iter_mut().zip(points) {
            *pos = y * self.stride + x;
        }
        let reach = if vertical_only { 0 } else { horizontal };
        self.search_axis(reference, &mut grid, reach, vertical)
    }

    fn search_axis(
        &self,
        reference: &Self,
        grid: &mut [(usize, u8)],
        reach: usize,
        vertical: usize,
    ) -> ([i8; 2], u32) {
        reference.search_samples(grid, reach, vertical, |pos| self.data[pos])
    }

    fn search_samples(
        &self,
        grid: &mut [(usize, u8)],
        reach: usize,
        vertical: usize,
        sample: impl Fn(usize) -> u8,
    ) -> ([i8; 2], u32) {
        let mut still = 0u32;
        for (pos, value) in grid.iter_mut() {
            *value = sample(*pos);
            still += u32::from(value.abs_diff(self.data[*pos]).min(64));
        }
        self.score_axis(grid, reach, vertical, still)
    }

    fn score_axis(
        &self,
        grid: &[(usize, u8)],
        reach: usize,
        vertical: usize,
        still: u32,
    ) -> ([i8; 2], u32) {
        let quiet = grid.len() as u32 * 5;
        if still < quiet {
            return ([0; 2], 0u32);
        }
        let cost = |dx: i32, dy: i32, limit: u32, count: usize| {
            let shift = dy as isize * self.stride as isize + dx as isize;
            let mut sum = 0;
            for group in grid[..count].as_chunks::<4>().0 {
                for &(pos, value) in group {
                    // Bound the effect of foreground objects and occlusion.
                    let pixel = self.data[pos.wrapping_add_signed(shift)];
                    sum += u32::from(value.abs_diff(pixel).min(64));
                }
                if sum >= limit {
                    break;
                }
            }
            sum
        };

        // The final nearby-match threshold is always at least tolerance.
        // A short horizontal step below it rules out every distant winner.
        let tolerance = 2 * grid.len() as u32;
        if reach != 0 {
            for x in [-1, 1, -2, 2, -3, 3] {
                if cost(x, 0, tolerance, grid.len()) < tolerance {
                    return ([0; 2], 0);
                }
            }
        }

        // Keep a short list on a subset, then require a clear improvement
        // over the colocated samples on the complete grid. The normal
        // per-block cost still decides whether a link receives credit.
        let mut shortlist = [(u32::MAX, 0, 0); 4];
        // Each coarse score is at most 32 * 64.
        let mut scores = [0u16; 2 * PAN_REACH + 1];
        let row = &mut scores[..2 * reach + 1];
        for y in -(vertical as i32)..=vertical as i32 {
            if reach == 0 {
                row[0] = cost(0, y, shortlist[3].0, 32) as u16;
            } else {
                // Consecutive offsets vectorize. Two clipped errors fit
                // in one byte, so each pair needs just one widening add.
                row.fill(0);
                let shift = y as isize * self.stride as isize - reach as isize;
                let width = row.len();
                let pixels = |pos: usize| {
                    let start = pos.wrapping_add_signed(shift);
                    &self.data[start..start + width]
                };
                for &[(a, va), (b, vb)] in grid[..32].as_chunks::<2>().0 {
                    for ((score, &pa), &pb) in row.iter_mut().zip(pixels(a)).zip(pixels(b)) {
                        *score += u16::from(va.abs_diff(pa).min(64) + vb.abs_diff(pb).min(64));
                    }
                }
            }
            // Visit in scan order. Equal scores at the cutoff keep the
            // earlier candidate even if the later tuple would sort first.
            for (i, &score) in row.iter().enumerate() {
                let score = u32::from(score);
                if score < shortlist[3].0 {
                    shortlist[3] = (score, i as i32 - reach as i32, y);
                    shortlist.sort_unstable();
                }
            }
        }
        let mut limit = still * 91 / 100;
        let mut winner = [0; 2];
        for (_, dx, dy) in shortlist {
            let score = cost(dx, dy, limit, grid.len());
            if score < limit {
                limit = score;
                winner = [dx as i8, dy as i8];
            }
        }
        if winner[0].unsigned_abs() <= 6 && winner[1].unsigned_abs() <= 6 {
            return ([0; 2], 0u32);
        }
        // A distant copy of a repeating pattern can give a slightly
        // better match than the actual motion. Such a link can rule
        // out a useful B group. Prefer a nearby match if it is better
        // or has nearly the same small error on the complete grid.
        let threshold = limit.max((limit + tolerance).min(quiet));
        for y in -3..=3 {
            for x in -3..=3 {
                if cost(x, y, threshold, grid.len()) < threshold {
                    return ([0; 2], 0);
                }
            }
        }
        (winner, (still - limit) * 1024 / still)
    }

    #[inline]
    fn block(&self, x: usize, y: usize) -> [u8; 16] {
        // Establish the complete footprint once for the four row loads.
        let stride = self.stride;
        let source = &self.data[y * stride + x..];
        assert!(stride < usize::MAX / 4 && source.len() >= 3 * stride + 4);
        let mut block = [0; 16];
        for (j, row) in block.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let offset = j * stride;
            row.copy_from_slice(&source[offset..offset + 4]);
        }
        block
    }
}

// Fraction of the cost of coding the current block independently that
// was saved by prediction. Motion is in quarter-macroblock units.
#[derive(Default, Clone, Copy)]
struct Link {
    dx: i8,
    dy: i8,
    weight: u8,
}

const LOG_CEILING: u32 = 240;
const MOTION_PENALTY: u32 = 4;

#[inline]
fn sad(a: [u8; 16], b: [u8; 16]) -> u32 {
    // Keep the 16 differences in byte lanes through the reduction.
    // Widening each pair first prevents a packed SAD on x86-64.
    let mut differences = [0u8; 16];
    for i in 0..16 {
        differences[i] = a[i].max(b[i]) - a[i].min(b[i]);
    }
    differences.into_iter().map(u32::from).sum()
}

impl Link {
    // Group planning and the optional B credit use one running seed
    // and a fixed matching scale, independent of the display-order map.
    fn group_match(src: [u8; 16], reference: &Image, x: usize, y: usize, seed: Self) -> Self {
        Self::estimate(
            src,
            reference,
            x,
            y,
            seed,
            Self::default(),
            Allocation::default(),
        )
        .0
    }

    fn estimate(
        src: [u8; 16],
        reference: &Image,
        x: usize,
        y: usize,
        left: Self,
        top: Self,
        allocation: Allocation,
    ) -> (Self, u32) {
        Self::estimate_with_translation(src, reference, [x, y], [left, top], [0; 2], allocation)
    }

    fn estimate_with_translation(
        src: [u8; 16],
        reference: &Image,
        [x, y]: [usize; 2],
        [left, top]: [Self; 2],
        translation: [i8; 2],
        allocation: Allocation,
    ) -> (Self, u32) {
        let mean = (src.iter().map(|&p| u32::from(p)).sum::<u32>() + 8) >> 4;
        let intra = sad(src, [mean as u8; 16]);
        // Costs sum sixteen preview samples. Keep a one-level
        // deviation in the longer memory model.
        let (noise, ceiling) = match allocation.model {
            TemporalModel::Thresholds => (32, 224),
            TemporalModel::Logarithmic | TemporalModel::Visibility => (16, LOG_CEILING),
        };
        if intra < noise {
            // Flat blocks cannot identify a displacement. In a long
            // window give the colocated block up to 3/4 credit instead.
            // A mean difference of one luma level exhausts that credit.
            if allocation.long_window {
                let difference = sad(src, reference.block(x, y));
                return (
                    Self {
                        weight: (192 * noise.saturating_sub(difference) / noise) as u8,
                        ..Self::default()
                    },
                    0,
                );
            }
            return (Self::default(), 0);
        }
        let mut best = (sad(src, reference.block(x, y)), 0i8, 0i8);
        if best.0 > 16 {
            // Preserve the local limit on either axis unless the frame
            // provides a longer seed. Leave room for the four-cell diamond
            // step in either direction without overflowing the signed link.
            let horizontal = if translation[0].unsigned_abs() > 6 {
                96
            } else {
                12
            };
            let vertical = if translation[1].unsigned_abs() > 6 {
                64
            } else {
                12
            };
            let probe = |best: &mut (u32, i8, i8), dx: i8, dy: i8| {
                let rx = x.wrapping_add_signed(dx as isize);
                let ry = y.wrapping_add_signed(dy as isize);
                if dx.unsigned_abs() > horizontal
                    || dy.unsigned_abs() > vertical
                    || rx > reference.stride - 4
                    || ry > reference.rows - 4
                {
                    return;
                }
                let cost = sad(src, reference.block(rx, ry)) + MOTION_PENALTY;
                if cost < best.0 {
                    *best = (cost, dx, dy);
                }
            };
            // The colocated block is already priced without a motion
            // penalty. Equal seeds can only reproduce the first cost.
            let seeded = |v: Self| v.weight > 0 && (v.dx != 0 || v.dy != 0);
            if seeded(left) {
                probe(&mut best, left.dx, left.dy);
            }
            if seeded(top) && (!seeded(left) || (left.dx, left.dy) != (top.dx, top.dy)) {
                probe(&mut best, top.dx, top.dy);
            }
            if translation != [0; 2] {
                probe(&mut best, translation[0], translation[1]);
            }
            for step in [4, 2, 1] {
                if best.0 <= MOTION_PENALTY {
                    break;
                }
                let (_, a, b) = best;
                for (dx, dy) in [(a - step, b), (a + step, b), (a, b - step), (a, b + step)] {
                    probe(&mut best, dx, dy);
                }
            }
        }
        let weight = intra.saturating_sub(best.0) * ceiling / intra;
        // Charge motion in the coding estimate, but compare only pixel
        // differences with the expected quantization error.
        let residual = if best.1 == 0 && best.2 == 0 {
            best.0
        } else {
            best.0 - MOTION_PENALTY
        };
        // Save the better of the motion estimate (including signalling)
        // and the local mean. Flat cells contribute zero. Keep only the
        // frame sum, so the stored motion grid stays at three bytes per link.
        (
            Self {
                dx: best.1,
                dy: best.2,
                weight: allocation.link_weight(weight, residual),
            },
            best.0.min(intra),
        )
    }

    fn propagate(self, index: usize, cols: usize, future: u32, dst: &mut [u32]) {
        self.distribute(index, cols, 256, future, dst);
    }

    fn distribute(self, index: usize, cols: usize, own: u32, future: u32, dst: &mut [u32]) {
        if self.weight == 0 {
            return;
        }
        // Each dependent block contributes its weight plus its descendants.
        // Saturate dense fan-in before scaling. A zero vector is common.
        let amount = ((own + future.min(65535)) * u32::from(self.weight) + 128) >> 8;
        if self.dx == 0 && self.dy == 0 {
            dst[index] += amount;
            return;
        }
        let (x, y) = (i32::from(self.dx), i32::from(self.dy));
        let origin =
            index.wrapping_add_signed((x >> 2) as isize + (y >> 2) as isize * cols as isize);
        let (u, v) = ((x & 3) as u32, (y & 3) as u32);
        // The search bounds ensure every nonzero overlap is in the grid.
        dst[origin] += (amount * (4 - u) * (4 - v) + 8) >> 4;
        if u != 0 {
            dst[origin + 1] += (amount * u * (4 - v) + 8) >> 4;
        }
        if v != 0 {
            dst[origin + cols] += (amount * (4 - u) * v + 8) >> 4;
            if u != 0 {
                dst[origin + cols + 1] += (amount * u * v + 8) >> 4;
            }
        }
    }
}

// Trace a P anchor back across up to three queued B pictures. A missing
// field denotes a boundary, so never extrapolate through it.
pub(crate) struct MotionPath<'a> {
    fields: [&'a [Link]; 4],
    len: usize,
}

#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
pub(crate) struct OwnedMotion {
    fields: Vec<Vec<Link>>,
}

#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
impl OwnedMotion {
    pub(crate) fn view(&self) -> MotionPath<'_> {
        MotionPath {
            len: self.fields.len(),
            fields: std::array::from_fn(|i| self.fields.get(i).map_or(&[][..], Vec::as_slice)),
        }
    }
}

impl<'a> MotionPath<'a> {
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub(crate) fn owned(&self) -> OwnedMotion {
        OwnedMotion {
            fields: self.fields[..self.len].iter().map(|f| f.to_vec()).collect(),
        }
    }

    pub(super) fn new(queue: &'a VecDeque<Entry>, count: usize) -> Self {
        let mut fields: [&[Link]; 4] = [&[]; 4];
        for i in 0..=count {
            fields[i] = &queue[count - i].analysis.links;
        }
        Self {
            fields,
            len: count + 1,
        }
    }

    fn exceeds(&self, cols: usize, percent: u8, pixels: u8) -> bool {
        let n = self.fields[0].len();
        let allowed = (n as u64 * u64::from(percent) / 100) as usize;
        let threshold = 4 * u32::from(pixels);
        (0..n)
            .filter_map(|i| self.displacement(i, cols))
            .filter(|[x, y]| x.unsigned_abs().max(y.unsigned_abs()) > threshold)
            .nth(allowed)
            .is_some()
    }

    // A long step with a well-supported path can be a cheap pan. A fast
    // object that disappears or changes direction can instead strand a P
    // anchor four frames from its last useful reference. Sample a bounded
    // number of tracks before committing to the longest interval.
    fn loses_support(&self, cols: usize) -> bool {
        debug_assert_eq!(self.len, 4);
        let n = self.fields[0].len();
        let samples = n.min(512);
        let (mut moving, mut lost) = (0, 0);
        for i in 0..samples {
            let index = (i * n + n / 2) / samples;
            let (mut dx, mut dy) = (0i32, 0i32);
            let (mut peak, mut complete) = (0, true);
            for field in &self.fields[..self.len] {
                let x = (index % cols).wrapping_add_signed(((dx + 2) >> 2) as isize);
                let y = (index / cols).wrapping_add_signed(((dy + 2) >> 2) as isize);
                if x >= cols || y >= field.len() / cols {
                    complete = false;
                    break;
                }
                let link = field[y * cols + x];
                // Displacements span four luma pixels. At most one eighth
                // confidence means we hold position and inspect the
                // remaining links for evidence of fast motion.
                if link.weight <= 32 {
                    complete = false;
                    continue;
                }
                peak = peak.max(link.dx.unsigned_abs()).max(link.dy.unsigned_abs());
                dx += i32::from(link.dx);
                dy += i32::from(link.dy);
            }
            moving += usize::from(peak != 0);
            lost += usize::from(peak >= 3 && !complete);
        }
        // At least a fifth of moving tracks, and 5% of the picture.
        // A small cursor alone must not shorten the interval.
        lost > 0 && 5 * lost >= moving.max(samples.div_ceil(4))
    }

    pub(super) fn pyramid_b_count(&self, cols: usize, recording_crf: bool) -> usize {
        if !self.loses_support(cols) {
            3
        } else if recording_crf {
            // Move the P anchor all the way to the midpoint. A disposable
            // B can use both anchors without propagating a poor match.
            1
        } else {
            // Keep the reference B and the lower P cadence under ABR.
            2
        }
    }

    // Work in picture coordinates, including at a slice boundary. An
    // unavailable lower row fails the first field lookup. The right edge
    // needs an explicit check so it does not wrap to the next row.
    pub(crate) fn neighbors(&self, index: usize, cols: usize) -> impl Iterator<Item = [i32; 2]> {
        [
            (index % cols + 1 < cols).then_some(index + 1),
            Some(index + cols),
        ]
        .into_iter()
        .flatten()
        .filter_map(move |i| self.displacement(i, cols))
    }

    pub(crate) fn displacement(&self, index: usize, cols: usize) -> Option<[i32; 2]> {
        let (mut dx, mut dy) = (0i32, 0i32);
        for field in &self.fields[..self.len] {
            // A quarter-resolution pixel spans a quarter of a macroblock.
            // Round the cumulative displacement only at each field lookup.
            let x = (index % cols).checked_add_signed(((dx + 2) >> 2) as isize)?;
            let y = (index / cols).checked_add_signed(((dy + 2) >> 2) as isize)?;
            if x >= cols {
                return None;
            }
            let link = field.get(y * cols + x)?;
            if link.weight == 0 {
                return None;
            }
            dx += i32::from(link.dx);
            dy += i32::from(link.dy);
        }
        Some([dx * 16, dy * 16])
    }
}

#[derive(Default)]
pub(super) struct Field {
    pub(super) activity: Vec<crate::picture::Activity>,
    pub(super) prediction_error: f32,
    links: Vec<Link>,
    costs: [u32; 4],
    // The accepted current image followed by its reachable predecessors.
    // Entries share the same reduced grids throughout the lookahead.
    group_images: Vec<Arc<Image>>,
    offsets: Vec<i8>,
    visibility: visibility::Map,
    // The window around this picture has too little residual for a
    // contrast-based trade. See [Allocation::adapt].
    pub(super) quiet: bool,
}

impl Field {
    // The source stays in the queue until this picture is dispatched.
    // Normalised weights do not depend on the prediction window.
    fn ensure_visibility(&mut self, frame: &Frame<Yuv420p>, allocation: Allocation) {
        if allocation.model == TemporalModel::Visibility && self.visibility.offsets().is_none() {
            self.visibility.analyze(frame, allocation.demand());
        }
    }

    pub(super) fn price_group(&mut self) {
        if let Some((current, previous)) = self.group_images.split_first() {
            for (cost, reference) in self.costs.iter_mut().zip(previous) {
                *cost = current.cost(reference);
            }
            self.group_images.clear();
        }
    }

    pub(super) fn coherent_pan(&self) -> bool {
        // Sample the signed and absolute displacement. A camera move
        // should cover the picture and agree in direction.
        let mut sum = [0i32; 2];
        let mut travel = 0;
        let mut moving = 0;
        let step = self.links.len().div_ceil(128).max(1);
        for link in self.links.iter().step_by(step) {
            if link.weight == 0 || (link.dx == 0 && link.dy == 0) {
                continue;
            }
            let (x, y) = (i32::from(link.dx), i32::from(link.dy));
            sum[0] += x;
            sum[1] += y;
            travel += x.abs() + y.abs();
            moving += 1;
        }
        moving * 4 > self.links.len().div_ceil(step)
            && 4 * (sum[0].abs() + sum[1].abs()) >= 3 * travel
    }

    fn pan_exceeds(&self, percent: u8, pixels: u8) -> bool {
        // One preview sample spans four luma pixels. Ignore matches
        // which could not improve on predicting the local mean.
        let limit = (self.links.len() as u64 * u64::from(percent) / 100) as usize;
        self.links
            .iter()
            .filter(|l| l.weight != 0 && l.dx.unsigned_abs().max(l.dy.unsigned_abs()) > pixels / 4)
            .nth(limit)
            .is_some()
    }

    pub(super) fn offsets(&self) -> Option<&[i8]> {
        (!self.offsets.is_empty()).then_some(&self.offsets)
    }

    pub(super) fn local_offsets(&self) -> Option<&[i8]> {
        self.visibility.offsets().filter(|_| !self.quiet)
    }

    pub(super) fn anchor_offsets(&self) -> Option<&[i8]> {
        self.offsets().or_else(|| self.local_offsets())
    }
}

// Capture the policy once so deferred matching, backward propagation
// and the picture offset all use the same horizon.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Allocation {
    model: TemporalModel,
    thresholds: [u16; 3],
    long_window: bool,
    pub(super) smooth_live: bool,
    noise: u32,
}

impl Default for Allocation {
    fn default() -> Self {
        Self::new(&crate::SearchTuning::default(), super::EncodingMode::Live)
    }
}

impl Allocation {
    pub(super) fn new(policy: &crate::SearchTuning, mode: super::EncodingMode) -> Self {
        Self {
            model: policy.temporal_model,
            thresholds: policy.dependency_thresholds,
            long_window: policy.temporal_model != TemporalModel::Thresholds
                && mode == super::EncodingMode::Recording,
            smooth_live: false,
            noise: 0,
        }
    }

    // Live only sees ten pictures ahead. Its short window misjudges how
    // long flat areas persist, and protecting them at full strength
    // overspends the bit rate. Price slightly less demand there.
    fn demand(self) -> u32 {
        if self.long_window { 100 } else { 87 }
    }

    fn with_noise(mut self, noise: u32) -> Self {
        if self.long_window {
            self.noise = noise;
        }
        self
    }

    // A given prediction error is easier to correct at fine quantization.
    // Blend the saved intra cost and a bounded estimate of how much
    // reference error the residual leaves uncorrected. Never add a link
    // when motion was no cheaper than intra prediction.
    fn link_weight(self, weight: u32, residual: u32) -> u8 {
        if self.noise == 0 || weight == 0 {
            return weight as u8;
        }
        let total = self.noise + residual * residual;
        let fraction = (LOG_CEILING * self.noise + total / 2) / total;
        (weight + fraction).div_ceil(2) as u8
    }

    // Moving bits towards visible detail needs a residual to move. In a
    // Live window that repeats almost exactly, the contrast map only
    // coarsens areas that every later picture inherits. Rely on the
    // dependencies alone there. `error` is the mean absolute difference
    // per reduced luma sample after motion compensation.
    fn adapt(mut self, error: f32) -> Self {
        if self.model == TemporalModel::Visibility && !self.long_window && error < 0.3 {
            self.model = TemporalModel::Logarithmic;
        }
        self
    }

    pub(super) fn origin(self, crf: bool) -> i8 {
        match self.model {
            TemporalModel::Thresholds => 0,
            // One full future use is neutral at +2. A long CRF window
            // also carries credit through sustained flat areas.
            TemporalModel::Logarithmic | TemporalModel::Visibility => {
                2 + i8::from(self.long_window && crf)
            }
        }
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct AnalysisOptions {
    pub(super) boundary: bool,
    pub(super) max_b: usize,
    pub(super) defer_costs: bool,
    pub(super) allocation: Allocation,
}

#[derive(Default)]
pub(super) struct Admission {
    noise: u32,
    previous: Arc<Image>,
    history: [Arc<Image>; 3],
    available: usize,
    current: Arc<Image>,
    pub(super) spare: Field,
}

/// Computes temporal motion fields and spatial AQ activity in display order.
/// Keeps only reduced luma grids, not full-resolution frames.
pub struct InputAnalyzer {
    input: Admission,
    allocation: Allocation,
}

pub(super) struct PreparedPair {
    previous: Arc<Image>,
    current: Arc<Image>,
    allocation: Allocation,
    field: Field,
}

/// An immutable input and its optional temporal analysis. Timing may be
/// assigned after preparation. Rejected submissions return the original frame.
pub struct PreparedFrame {
    pub(crate) frame: Frame<Yuv420p>,
    analysis: Option<PreparedPair>,
}

impl From<Frame<Yuv420p>> for PreparedFrame {
    fn from(frame: Frame<Yuv420p>) -> Self {
        Self {
            frame,
            analysis: None,
        }
    }
}

impl PreparedFrame {
    /// Assign the presentation timestamp without changing the analyzed pixels.
    pub fn set_pts(&mut self, pts: Option<wmedia_core::Timestamp>) {
        self.frame.pts = pts;
    }

    pub(super) fn split(self) -> (Frame<Yuv420p>, Option<PreparedPair>) {
        (self.frame, self.analysis)
    }
}

impl crate::H264Encoder {
    /// Create a producer for buffered temporal AQ. Up to one B frame,
    /// motion groups and full-span groups can all prepare the next input
    /// without borrowing the encoder. The Recording preset prices longer
    /// distances on the encoder from the accepted history when needed.
    /// Submit results in order with [Self::send_prepared].
    pub fn input_analyzer(&self) -> Option<InputAnalyzer> {
        let queue = self.lookahead.as_ref()?;
        let tree = queue.tree.as_ref()?;
        if queue.analysis_depth(&self.tuning) > 1 || self.feedback.target.is_some() {
            return None;
        }
        let allocation = Allocation::new(&self.tuning, queue.mode).with_noise(tree.input.noise);
        Some(InputAnalyzer {
            input: Admission {
                noise: tree.input.noise,
                ..Default::default()
            },
            allocation,
        })
    }
}

impl InputAnalyzer {
    /// Match this input against the previous call. The encoder still decides
    /// all scene, rate and prediction boundaries when accepting the frame.
    pub fn prepare(&mut self, frame: Frame<Yuv420p>) -> PreparedFrame {
        let previous = self.input.previous.clone();
        let size = frame.view().size();
        let boundary = previous.stride != size.width.get().div_ceil(16) as usize * 4
            || previous.rows != size.height.get().div_ceil(16) as usize * 4;
        let mut field = self.input.analyze(
            &frame,
            AnalysisOptions {
                boundary,
                max_b: 0,
                defer_costs: false,
                allocation: self.allocation,
            },
        );
        // A separate producer can do this work off the encoding thread.
        field.ensure_visibility(&frame, self.allocation);
        field.activity = crate::picture::Activity::measure(&frame);
        PreparedFrame {
            frame,
            analysis: Some(PreparedPair {
                previous,
                current: self.input.previous.clone(),
                allocation: self.allocation,
                field,
            }),
        }
    }
}

#[derive(Default)]
pub(super) struct Tree {
    pub(super) input: Admission,
    incoming: Vec<u32>,
    outgoing: Vec<u32>,
    above: Vec<i8>,
    pub(super) scheduled: Scheduled,
}

impl Admission {
    // An ordinary send, dropped input or another producer can break the
    // sequence. Only the exact predecessor used by prepare is interchangeable.
    pub(super) fn accept(
        &mut self,
        mut pair: PreparedPair,
        options: &AnalysisOptions,
    ) -> Option<Field> {
        let allocation = options.allocation.with_noise(self.noise);
        if pair.allocation != allocation {
            return None;
        }
        if options.boundary {
            pair.field.links.clear();
            pair.field.prediction_error = 0.;
        } else if !Arc::ptr_eq(&pair.previous, &self.previous) {
            self.current = pair.current;
            // Both maps describe only this source. A stale predecessor
            // invalidates its motion, not its spatial activity or contrast.
            let mut field = self.match_current(*options);
            field.visibility = pair.field.visibility;
            field.activity = pair.field.activity;
            return Some(field);
        }
        // A producer knows only its predecessor. Calculate the wider
        // history from the actual accepted sequence, just as for send.
        self.current = pair.current;
        self.advance(&mut pair.field, *options);
        Some(pair.field)
    }

    // A successor confirmed the newest picture is an IDR. Keep its image
    // as the sole possible predecessor and discard links to the old scene.
    pub(super) fn start_scene(&mut self, newest: &mut Field) {
        debug_assert!(newest.offsets.is_empty());
        newest.links.clear();
        newest.prediction_error = 0.;
        newest.costs = [0; 4];
        newest.group_images.clear();
        self.available = self.available.min(1);
    }

    pub(super) fn analyze(&mut self, frame: &Frame<Yuv420p>, options: AnalysisOptions) -> Field {
        // A queued preparation may still refer to the old grid. Never
        // mutate it or clone its pixels just to overwrite them.
        if let Some(image) = Arc::get_mut(&mut self.current) {
            image.load(frame);
        } else {
            let mut image = Image::default();
            image.load(frame);
            self.current = Arc::new(image);
        }
        let mut field = self.match_current(options);
        // A low residual often precedes an entire quiet Live window.
        // Defer its contrast pass until the actual window is known.
        // Active inputs and long Recording windows still pay at admission.
        field.ensure_visibility(frame, options.allocation.adapt(field.prediction_error));
        field
    }

    fn match_current(&mut self, options: AnalysisOptions) -> Field {
        let AnalysisOptions {
            boundary,
            allocation,
            ..
        } = options;
        let allocation = allocation.with_noise(self.noise);
        let mut field = std::mem::take(&mut self.spare);
        field.offsets.clear();
        field.activity.clear();
        field.visibility.clear();
        field.quiet = false;
        let links = &mut field.links;
        links.clear();
        let mut error = 0u64;
        if !boundary {
            let cols = self.current.stride / 4;
            let translation = if allocation.long_window {
                self.current.translation(&self.previous)
            } else {
                [0; 2]
            };
            links.reserve(self.current.data.len() / 16);
            for y in (0..self.current.rows).step_by(4) {
                let mut left = Link::default();
                for x in (0..self.current.stride).step_by(4) {
                    let top = if y > 0 {
                        links[links.len() - cols]
                    } else {
                        Link::default()
                    };
                    let (link, cost) = Link::estimate_with_translation(
                        self.current.block(x, y),
                        &self.previous,
                        [x, y],
                        [left, top],
                        translation,
                        allocation,
                    );
                    error += u64::from(cost);
                    left = link;
                    links.push(link);
                }
            }
        }
        field.prediction_error = error as f32 / (16 * links.len()).max(1) as f32;
        self.advance(&mut field, options);
        field
    }

    fn advance(&mut self, field: &mut Field, options: AnalysisOptions) {
        // A group of k B pictures needs distances 1..=k+1. A zero
        // cost marks an unreachable predecessor across a boundary.
        let max_b = options.max_b;
        field.costs = [0; 4];
        field.group_images.clear();
        if max_b > 1 {
            if options.boundary {
                self.available = 0;
            }
            let references = std::iter::once(&self.previous)
                .chain(&self.history)
                .take(self.available);
            if options.defer_costs && self.available > 0 {
                field
                    .group_images
                    .extend(std::iter::once(&self.current).chain(references).cloned());
            } else {
                for (cost, r) in field.costs.iter_mut().zip(references) {
                    *cost = self.current.cost(r);
                }
            }
            std::mem::swap(&mut self.history[max_b - 1], &mut self.previous);
            self.history[..max_b].rotate_right(1);
            self.available = (self.available + 1).min(max_b + 1);
        } else {
            self.available = 0;
        }
        std::mem::swap(&mut self.previous, &mut self.current);
    }
}

impl TemporalModel {
    // The incoming score and the link to the preceding picture use
    // 256 units per fully dependent block. An IDR inherits nothing.
    fn offset(
        self,
        importance: u32,
        inherited: u32,
        thresholds: [u16; 3],
        [own, percent]: [u32; 2],
    ) -> i8 {
        match self {
            Self::Visibility => {
                let benefit = (importance.min(65535) * (256 - inherited / 2)) >> 8;
                visibility::offset(own + benefit, percent)
            }
            Self::Thresholds => {
                let benefit = (importance * (256 - inherited)) >> 8;
                -(thresholds.partition_point(|&v| u32::from(v) <= benefit) as i8)
            }
            Self::Logarithmic => {
                // A good predictor still benefits from a better residual.
                // Discount at most half the incoming credit. The cutoffs
                // round 2 * log2(1 + benefit / 256) to the nearest step.
                // Even with +4 spatial AQ the twelfth step hits the floor.
                const LEVELS: [u32; 12] = [
                    49, 175, 353, 606, 962, 1467, 2180, 3189, 4615, 6633, 9486, 13522,
                ];
                let benefit = importance.saturating_mul(256 - inherited / 2) >> 8;
                -(LEVELS.partition_point(|&v| v <= benefit) as i8)
            }
        }
    }
}

impl Tree {
    pub(super) fn new(crf: Option<u8>) -> Self {
        let mut tree = Self::default();
        if let Some(qp) = crf {
            // CRF stays fixed for the stream. For a sixteen-sample SAD,
            // use a mean error of Qstep / 4 as the half-weight point.
            // The inverse DC scale is 16 * Qstep, at most 3584 for 8-bit.
            let scale = crate::quant::Quant::new(qp).scale(0) as u32;
            tree.input.noise = (scale * scale + 8) / 16;
        }
        tree
    }

    pub(super) fn plan(
        &mut self,
        queue: &mut VecDeque<Entry>,
        start: usize,
        remaining: u32,
        idr: bool,
        allocation: Allocation,
        settled_cuts: bool,
    ) {
        // Pictures before the anchor are coded as B pictures. Even a
        // cached anchor may have new siblings needing a local map.
        for entry in queue.iter_mut().take(start) {
            if !entry.analysis.quiet {
                entry.analysis.ensure_visibility(&entry.frame, allocation);
            }
        }
        if queue[start].analysis.offsets().is_some() {
            return;
        }
        // A large layout change may keep the same histogram. Once a
        // successor confirms the cut, stop before caching a P map for
        // the new IDR. The last input itself never gets a cached map.
        let count = queue
            .iter()
            .enumerate()
            .skip(start + 1)
            .take(remaining as usize)
            .take_while(|&(i, e)| {
                if e.analysis.links.is_empty() {
                    return false;
                }
                !settled_cuts
                    || i - start == remaining as usize
                    || !queue[i - 1]
                        .preview
                        .settled_cut(&e.preview, queue.get(i + 1))
            })
            .count();
        if count == 0 {
            // A lone anchor has no future credit. It falls back to its
            // local offsets unless a previous window disabled them.
            let entry = &mut queue[start];
            if !entry.analysis.quiet {
                entry.analysis.ensure_visibility(&entry.frame, allocation);
            }
            return;
        }
        let error = queue
            .iter()
            .skip(start + 1)
            .take(count)
            .map(|e| e.analysis.prediction_error)
            .sum::<f32>()
            / count as f32;
        let adapted = allocation.adapt(error);
        let quiet = adapted.model != allocation.model;
        let allocation = adapted;
        for entry in queue.iter_mut().skip(start).take(count + 1) {
            // A moving successor can make an earlier quiet input count
            // towards the new window. Materialise its weights before
            // propagating dependencies, even if its own offsets are final.
            entry.analysis.ensure_visibility(&entry.frame, allocation);
            // Finished maps keep the policy they were computed with.
            if entry.analysis.offsets.is_empty() {
                entry.analysis.quiet = quiet;
            }
        }
        let cols = self.input.previous.stride / 4;
        let n = self.input.previous.data.len() / 16;
        self.incoming.resize(n, 0);
        self.outgoing.resize(n, 0);
        self.incoming.fill(0);
        for i in (start + 1..=start + count).rev() {
            self.outgoing.fill(0);
            for (j, (&link, &future)) in queue[i]
                .analysis
                .links
                .iter()
                .zip(&self.incoming)
                .enumerate()
            {
                let own = if quiet {
                    256
                } else {
                    queue[i].analysis.visibility.weight(j)
                };
                link.distribute(j, cols, own, future, &mut self.outgoing);
            }
            std::mem::swap(&mut self.incoming, &mut self.outgoing);
            // Plan the front quarter together. As new inputs arrive the
            // next batch will use a fresh window. Never cross a boundary.
            if i - start <= count.div_ceil(4) {
                let Field {
                    links,
                    offsets,
                    visibility,
                    ..
                } = &mut queue[i - 1].analysis;
                let independent = (idr && i == start + 1) || links.is_empty();
                offsets.resize(n, 0);
                for (j, (qp, &importance)) in offsets.iter_mut().zip(&self.incoming).enumerate() {
                    // Prefer new detail that later pictures will depend on.
                    let inherited = if independent {
                        0
                    } else {
                        u32::from(links[j].weight)
                    };
                    *qp = allocation.model.offset(
                        importance,
                        inherited,
                        allocation.thresholds,
                        [visibility.weight(j), allocation.demand()],
                    );
                }
                // In Live, avoid spreading a local change into a nearly
                // static background. Reuse the compensated window error.
                if allocation.long_window
                    || (allocation.smooth_live
                        && allocation.model == TemporalModel::Visibility
                        && error >= 0.5)
                {
                    smooth_offsets(offsets, cols, &mut self.above, allocation.long_window);
                }
            }
        }
    }
}

/// One pass over the raw temporal offsets. Use the four original
/// neighbours of each block, replicating the edges. Retain
/// just one row of input as the output overwrites it.
fn smooth_offsets(values: &mut [i8], cols: usize, above: &mut Vec<i8>, long_window: bool) {
    debug_assert!(cols > 0 && values.len().is_multiple_of(cols));
    above.clear();
    above.extend_from_slice(&values[..cols]);
    let mut rest = values;
    while !rest.is_empty() {
        let (row, next) = rest.split_at_mut(cols);
        let mut left = row[0];
        for x in 0..cols {
            let centre = row[x];
            let right = row.get(x + 1).copied().unwrap_or(centre);
            let below = next.get(x).copied().unwrap_or(centre);
            // Visibility offsets span −15..=3. Preserve both signs in
            // Live and retain the existing rounding bias in Recording.
            let sum = 4 * centre + left + right + above[x] + below;
            let bias = if !long_window && sum > 0 { 4 } else { -4 };
            row[x] = (sum + bias) / 8;
            above[x] = centre;
            left = centre;
        }
        rest = next;
    }
}

// Evaluate only the group selected by the scheduler. The earlier anchor
// is immutable. Credit the future anchor for B prediction that the earlier
// anchor cannot supply, using reconstructed samples for the latter.
#[derive(Default)]
pub(super) struct Scheduled {
    past: Image,
    future: Image,
    source: Image,
    middle: Image,
    middle_benefit: Vec<u32>,
    pub(super) middle_offsets: Vec<i8>,
    benefit: Vec<u32>,
    offsets: Vec<i8>,
}

impl Scheduled {
    pub fn offsets(
        &mut self,
        queue: &VecDeque<Entry>,
        group: crate::dpb::Group,
        bands: &[crate::slices::Band],
        strength: u8,
        pyramid: bool,
    ) -> &[i8] {
        let anchor = &queue[group.count];
        self.future.load(&anchor.frame);
        let width = anchor.frame.view().size().width.get() as usize;
        self.past.data.clear();
        self.past.rows = 0;
        for band in bands {
            let (y, height) = band.anchor_luma();
            self.past.append(y, width, height, &[]);
        }
        let n = self.future.data.len() / 16;
        self.benefit.resize(n, 0);
        self.benefit.fill(0);
        if pyramid && group.count >= 2 {
            // Evaluate the leaves first. Their contributions flow to
            // B2, then through its match to P3 or P4. Past pixels are fixed.
            self.middle.load(&queue[1].frame);
            self.middle_benefit.resize(n, 0);
            self.middle_benefit.fill(0);
            self.source.load(&queue[0].frame);
            credit(
                &self.source,
                &self.past,
                &self.middle,
                [group.distances(0)[0], 1],
                None,
                None,
                &mut self.middle_benefit,
            );
            if group.count == 3 {
                self.source.load(&queue[2].frame);
                credit(
                    &self.source,
                    &self.middle,
                    &self.future,
                    [1, 1],
                    None,
                    Some(&mut self.middle_benefit),
                    &mut self.benefit,
                );
            }
            credit(
                &self.middle,
                &self.past,
                &self.future,
                group.distances(1),
                Some(&self.middle_benefit),
                None,
                &mut self.benefit,
            );
            self.middle_offsets.resize(n, 0);
            let local = queue[1].analysis.local_offsets();
            for (j, (v, &weight)) in self
                .middle_offsets
                .iter_mut()
                .zip(&self.middle_benefit)
                .enumerate()
            {
                *v = local.map_or(0, |a| a[j]) - protection(weight, strength);
            }
        } else {
            for (i, b) in queue.iter().take(group.count).enumerate() {
                self.source.load(&b.frame);
                credit(
                    &self.source,
                    &self.past,
                    &self.future,
                    group.distances(i),
                    None,
                    None,
                    &mut self.benefit,
                );
            }
        }
        // Leave the cached display-order map intact for retries.
        self.offsets.resize(n, 0);
        let anchor_offsets = anchor.analysis.anchor_offsets();
        for (j, offset) in self.offsets.iter_mut().enumerate() {
            let base = anchor_offsets.map_or(0, |map| map[j]);
            // Cap the extra scheduled credit without weakening a
            // stronger offset from display-order propagation.
            *offset = (base - protection(self.benefit[j], strength)).max(base.min(-5));
        }
        &self.offsets
    }
}

fn protection(weight: u32, strength: u8) -> i8 {
    ((u64::from(weight) * u64::from(strength) + 2048) / 4096).min(3) as i8
}

// Apportion dependency according to distance and prediction strength.
// Only references still awaiting encoding can receive a QP change.
fn credit(
    source: &Image,
    past: &Image,
    future: &Image,
    [left, right]: [usize; 2],
    incoming: Option<&[u32]>,
    mut to_past: Option<&mut [u32]>,
    to_future: &mut [u32],
) {
    let cols = source.stride / 4;
    let mut earlier = Link::default();
    let mut later = Link::default();
    for j in 0..to_future.len() {
        let (x, y) = (j % cols * 4, j / cols * 4);
        let src = source.block(x, y);
        earlier = Link::group_match(src, past, x, y, earlier);
        later = Link::group_match(src, future, x, y, later);
        let a = u64::from(earlier.weight) * right as u64;
        let b = u64::from(later.weight) * left as u64;
        let share = |link: Link, w: u64| Link {
            weight: (u64::from(link.weight) * w / (a + b).max(1)) as u8,
            ..link
        };
        let descendants = incoming.map_or(0, |v| v[j]);
        if let Some(dst) = to_past.as_deref_mut() {
            share(earlier, a).propagate(j, cols, descendants, dst);
        }
        share(later, b).propagate(j, cols, descendants, to_future);
    }
}

pub(super) const HORIZON: usize = 12;

// Four consecutive links must agree locally. A one-cell tolerance allows
// the coarse search to alternate between neighbouring integer positions.
// Stop once a majority is certain either way.
pub(super) fn consistent_motion(queue: &VecDeque<Entry>) -> bool {
    let fields: [&[Link]; 4] = std::array::from_fn(|i| &queue[i].analysis.links[..]);
    let n = fields[0].len();
    if n == 0 || fields.iter().any(|field| field.len() != n) {
        return false;
    }
    let mut need = n.div_ceil(2);
    for (i, first) in fields[0].iter().enumerate() {
        if first.weight != 0
            && fields[1..].iter().all(|field| {
                let v = field[i];
                v.weight != 0 && v.dx.abs_diff(first.dx) <= 1 && v.dy.abs_diff(first.dy) <= 1
            })
        {
            need -= 1;
            if need == 0 {
                return true;
            }
        } else if need > n - i - 1 {
            return false;
        }
    }
    false
}

// Adjacent references are cheap on a clean sequence. On a noisy
// sequence an unreliable link alone is a poor reason to shorten the
// group. Require evidence of motion on the same interval as well.
pub(super) fn prefer_motion_groups(
    queue: &VecDeque<Entry>,
    remaining: u32,
    peak: f32,
    step: crate::tuning::StepLimit,
) -> bool {
    if peak < 4.0 {
        return true;
    }
    if remaining < 3 || queue.len() < 4 {
        return false;
    }
    let mut group = queue.iter().take(4);
    if group.clone().any(|e| e.force || e.rate.is_some()) {
        return false;
    }
    let cols = (queue[0].frame.view().size().width.get() as usize).div_ceil(16);
    let path = MotionPath::new(queue, 3);
    // When many tracks disappear, fewer long steps remain visible.
    // Half the normal share suffices to request a closer look at the
    // cadence. The actual group still has to pass the full path check.
    let long_step = group.any(|e| e.analysis.pan_exceeds(step.percent / 2, step.pixels.get()));
    long_step && path.loses_support(cols)
}

pub(super) fn group_limit(
    queue: &VecDeque<Entry>,
    max_b: usize,
    remaining: u32,
    tuning: crate::tuning::GroupTuning,
) -> usize {
    // A long translation can be easy over one step yet leave too few
    // reliable vectors when the anchor has to cross a group of B pictures.
    // Step limits treat any large jump as evidence. Path limits allow
    // cancellation and count only trajectories supported at every step.
    use crate::tuning::PanLimit;
    // A group of k B pictures crosses k+1 steps. A large first or
    // second step rules out even a single B. Check steps once before
    // tracing the longer paths through the surviving prefixes.
    let step_bound = |percent, pixels| {
        queue
            .iter()
            .take(max_b + 1)
            .take_while(|e| !e.analysis.pan_exceeds(percent, pixels))
            .count()
            .saturating_sub(1)
    };
    let max_b = tuning
        .step_limit
        .map_or(max_b, |s| step_bound(s.percent, s.pixels.get()));
    let max_b = match tuning.pan_limit {
        Some(PanLimit::PerStep { percent }) => max_b.min(step_bound(percent, 8)),
        Some(PanLimit::AnchorPath { percent, pixels }) => {
            let cols = (queue[0].frame.view().size().width.get() as usize).div_ceil(16);
            let last = max_b.min(queue.len() - 1).min(remaining as usize);
            (1..=last)
                .take_while(|&count| {
                    !MotionPath::new(queue, count).exceeds(cols, percent, pixels.get())
                })
                .count()
        }
        None => max_b,
    };
    if tuning.full_span || max_b == 0 || queue[0].analysis.costs[0] == 0 {
        return max_b;
    }
    let mut costs = [[0; 4]; HORIZON];
    let mut n = 0;
    for entry in queue
        .iter()
        .take(HORIZON.min(remaining.saturating_add(1) as usize))
    {
        if entry.analysis.costs[0] == 0 {
            break;
        }
        costs[n] = entry.analysis.costs;
        n += 1;
    }
    select(&costs[..n], max_b, tuning)
}

// Compare complete groups over a common horizon. A B picture can
// predict from either end, at a coarser QP than its anchor. The endpoint
// is fixed, so a long interval cannot win simply by deferring its cost.
fn select(costs: &[[u32; 4]], max_b: usize, tuning: crate::tuning::GroupTuning) -> usize {
    // The sparse search underprices occlusion and motion beyond its
    // radius. Increase the anchor cost for wider gaps. A disposable B
    // picture at +9 QP is provisionally priced at a third of its best
    // one-sided prediction. These are relative costs, not VBV budgets.

    let mut best = [0; HORIZON + 1];
    let mut first = 0;
    for start in (0..costs.len()).rev() {
        best[start] = u32::MAX;
        for b in 0..=max_b.min(costs.len() - start - 1) {
            let end = start + b;
            let mut cost = costs[end][b] * u32::from(tuning.anchor_tenths[b]) / 10;
            if cost == 0 {
                continue;
            }
            for i in start..end {
                cost += costs[i][i - start].min(costs[end][end - i - 1])
                    / u32::from(tuning.b_cost_divisor);
            }
            cost += best[end + 1];
            if cost < best[start] {
                best[start] = cost;
                if start == 0 {
                    first = b;
                }
            }
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_sad_preserves_every_byte_difference() {
        for a in 0..=u8::MAX {
            for b in (0..=u8::MAX).step_by(16) {
                let row = std::array::from_fn(|i| b + i as u8);
                let expected: u32 = row.iter().map(|&v| u32::from(a.abs_diff(v))).sum();
                assert_eq!(sad([a; 16], row), expected);
                assert_eq!(sad(row, [a; 16]), expected);
            }
        }
        assert_eq!(sad([0; 16], [255; 16]), 4080);
    }

    #[test]
    fn repeated_spatial_seeds_match_a_single_translation_at_preview_edges() {
        let (stride, rows) = (23, 15);
        let mut state = 43u32;
        let data = (0..stride * rows)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect();
        let image = Image { data, stride, rows };
        let empty = Link::default();
        let still = Link {
            weight: 80,
            ..empty
        };
        for y in 0..=rows - 4 {
            for x in 0..=stride - 4 {
                let block =
                    |x, y| std::array::from_fn(|i| image.data[(y + i / 4) * stride + x + i % 4]);
                assert_eq!(image.block(x, y), block(x, y));
                let dx = if x < 5 { 5 } else { -5 };
                let dy = if y < 3 { 3 } else { -3 };
                let src = block(x.wrapping_add_signed(dx), y.wrapping_add_signed(dy));
                let (dx, dy) = (dx as i8, dy as i8);
                let seed = Link {
                    dx,
                    dy,
                    weight: 120,
                };
                let inactive = Link { weight: 0, ..seed };
                let estimate = |seeds, shift| {
                    let (link, cost) = Link::estimate_with_translation(
                        src,
                        &image,
                        [x, y],
                        seeds,
                        shift,
                        Allocation::default(),
                    );
                    (link.dx, link.dy, link.weight, cost)
                };
                let expected = estimate([empty; 2], [dx, dy]);
                assert_eq!(
                    (expected.0, expected.1, expected.3),
                    (dx, dy, MOTION_PENALTY)
                );
                for seeds in [[seed; 2], [inactive, seed], [still, seed], [seed, still]] {
                    assert_eq!(estimate(seeds, [0; 2]), expected);
                }
                assert_eq!(estimate([still; 2], [0; 2]), estimate([empty; 2], [0; 2]));
            }
        }
    }

    #[test]
    fn coherent_pan_requires_coverage_and_agreement() {
        let right = Link {
            dx: 4,
            dy: 1,
            weight: 1,
        };
        let left = Link {
            dx: -4,
            dy: -1,
            weight: 1,
        };
        let mut field = Field::default();
        assert!(!field.coherent_pan());
        field.links.resize(256, right);
        assert!(field.coherent_pan());
        field.links[..128].fill(left);
        assert!(!field.coherent_pan());
        field.links[..192].fill(Link::default());
        assert!(!field.coherent_pan());
        field.links.fill(Link { weight: 0, ..left });
        assert!(!field.coherent_pan());
    }

    fn translated_preview(dx: i32, dy: i32) -> Image {
        let (stride, rows) = (288, 204);
        let data = (0..stride * rows)
            .map(|i| {
                let x = (i % stride) as i32 + dx;
                let y = (i / stride) as i32 + dy;
                let a = (x as u32).wrapping_mul(0x9e37_79b9) ^ (y as u32).wrapping_mul(0x7f4a_7c15);
                (a.wrapping_mul(a ^ 0x85eb_ca6b) >> 24) as u8
            })
            .collect();
        Image { data, stride, rows }
    }

    #[test]
    fn pan_preview_covers_every_reachable_cell() {
        for (width, height) in [(80, 144), (82, 82), (510, 130), (1918, 1082)] {
            let size = wmedia_core::Video {
                width: width.try_into().unwrap(),
                height: height.try_into().unwrap(),
            };
            let mut pool = wmedia_core::FramePool::<Yuv420p>::new(size, 1).unwrap();
            let mut frame = pool.try_acquire().unwrap();
            frame.plane_mut(0).unwrap().0.fill(255);
            let mut pan = Pan::default();
            assert_eq!(pan.prepare(&frame.freeze(), true), PanEstimate::default());
            let image = &pan.current;
            if width == 80 {
                assert!(image.data.is_empty());
                continue;
            }
            let reach = pan_reach(image.stride);
            assert_eq!(pan.grid.len(), GRID_SAMPLES);
            let points = sample_points(image.stride, image.rows, reach, PAN_MARGIN);
            for (&(pos, _), [x, y]) in pan.grid.iter().zip(points) {
                assert_eq!(pos, y * image.stride + x);
                for row in y - PAN_MARGIN..=y + PAN_MARGIN {
                    let pos = row * image.stride + x;
                    assert!(
                        image.data[pos - reach..=pos + reach]
                            .iter()
                            .all(|&v| v == 255)
                    );
                }
            }
            if width == 1918 {
                assert!(image.data.contains(&0));
            }
        }
    }

    #[test]
    fn sliced_pan_matches_serial_samples_and_preview() {
        for (width, height) in [(80, 144), (82, 82), (254, 254), (1918, 1082)] {
            let size = wmedia_core::Video {
                width: width.try_into().unwrap(),
                height: height.try_into().unwrap(),
            };
            let mut pool = wmedia_core::FramePool::<Yuv420p>::new(size, 1).unwrap();
            let (mut serial, mut sliced) = (Pan::default(), Pan::default());
            for (offset, idr) in [(0, true), (32, false), (28, false)] {
                let mut frame = pool.try_acquire().unwrap();
                let (data, stride) = frame.plane_mut(0).unwrap();
                for (j, row) in data.chunks_mut(stride).enumerate() {
                    for (i, value) in row.iter_mut().enumerate() {
                        let x = (i + offset) as u32;
                        let y = j as u32;
                        let hash = x.wrapping_mul(0x9e37_79b9) ^ y.wrapping_mul(0x7f4a_7c15);
                        *value = (hash.wrapping_mul(hash ^ 0x85eb_ca6b) >> 24) as u8;
                    }
                }
                let frame = frame.freeze();
                let expected = serial.prepare(&frame, idr);
                let (estimate, rows) = sliced.prepare_sliced(&frame, idr);
                assert_eq!(estimate, expected);
                if width == 80 {
                    assert!(rows.is_none());
                    continue;
                }
                if offset == 32 {
                    assert_eq!(estimate.shift, [128, 0]);
                    // Some displaced samples fall on replicated edge pixels
                    // when the rightmost macroblock is only two pixels wide.
                    assert!((1..=1024).contains(&estimate.savings));
                    if width == 82 {
                        assert!(estimate.savings < 512);
                    }
                }
                // Split the lower branch again, including the partial bottom
                // macroblock in the last slice. Workers can finish out of order.
                let (a, rest) = rows.unwrap().split_at(16);
                let (b, c) = rest.split_at(64);
                for part in [c, a, b] {
                    part.fill(&frame.view());
                }
                assert_eq!(serial.grid, sliced.grid);
                assert!(serial.current.data == sliced.current.data);
                serial.commit();
                sliced.commit();
            }
        }
    }

    #[test]
    fn immediate_pan_uses_only_the_last_committed_input() {
        let size = wmedia_core::Video {
            width: 512.try_into().unwrap(),
            height: 128.try_into().unwrap(),
        };
        let mut pool = wmedia_core::FramePool::<Yuv420p>::new(size, 1).unwrap();
        let mut input = |shift| {
            let preview = translated_preview(shift, 0);
            let mut f = pool.try_acquire().unwrap();
            let (y, stride) = f.plane_mut(0).unwrap();
            for (j, row) in y.chunks_mut(stride).take(128).enumerate() {
                for (i, value) in row[..512].iter_mut().enumerate() {
                    *value = preview.data[j / 4 * preview.stride + i / 4];
                }
            }
            f.freeze()
        };
        let mut pan = Pan::default();
        assert_eq!(pan.prepare(&input(0), true), PanEstimate::default());
        pan.commit();
        // Discard the first trial. The next one must still compare to shift 0.
        assert_eq!(pan.prepare(&input(-24), false).shift, [-384, 0]);
        assert_eq!(
            pan.prepare(&input(32), false),
            PanEstimate {
                shift: [512, 0],
                savings: 1024
            }
        );
        pan.commit();
        assert_eq!(pan.prepare(&input(0), false).shift, [-512, 0]);
        assert_eq!(pan.prepare(&input(0), true), PanEstimate::default());
        pan.reset();
        assert_eq!(pan.prepare(&input(0), false), PanEstimate::default());
    }

    #[test]
    fn translation_requires_a_supported_long_step() {
        let reference = translated_preview(0, 0);
        assert_eq!(reference.translation(&reference), [0; 2]);
        assert_eq!(translated_preview(2, 0).translation(&reference), [0; 2]);
        for [x, y] in [[-83, 1], [96, -1], [16, 0], [0, 64], [0, -33]] {
            let current = translated_preview(x, y);
            assert_eq!(current.translation(&reference), [x as i8, y as i8]);
        }
        let tiny = Image {
            stride: 8,
            rows: 12,
            data: vec![0; 96],
        };
        assert_eq!(tiny.translation(&tiny), [0; 2]);
    }

    #[test]
    fn coarse_pan_keeps_the_first_four_ties_in_scan_order() {
        // Every row has more than four perfect matches. Later rows
        // contain smaller x offsets, but the first row filled the list.
        let grating = |shift: usize| {
            let (stride, rows) = (288, 96);
            let data = (0..stride * rows)
                .map(|i| ((i % stride + i / stride + shift) % 17 * 15) as u8)
                .collect();
            Image { data, stride, rows }
        };
        assert_eq!(
            grating(8).axis_translation(&grating(0), false),
            ([-88, -6], 1024)
        );
    }

    #[test]
    fn a_nearly_equal_short_step_disqualifies_a_distant_copy() {
        // Moving by a whole period plus one cell has an exact long match.
        let grating = |dx: usize, step: usize| {
            let (stride, rows) = (180, 96);
            let data = (0..stride * rows)
                .map(|i| {
                    let x = i % stride + dx;
                    let y = i / stride;
                    let texture = (x % 17 * 79 + y * 31 + (y / 5) * 29) % 208;
                    (texture + step * (x / 17)) as u8
                })
                .collect();
            Image { data, stride, rows }
        };
        let reference = grating(0, 1);
        let current = grating(18, 1);
        assert_eq!(current.block(20, 8), reference.block(38, 8));
        assert_ne!(current.block(20, 8), reference.block(21, 8));
        assert_eq!(current.translation(&reference), [0; 2]);
        // At exactly two levels per sample the strict cutoff keeps the
        // distant match, even for the largest short step tested early.
        let reference = grating(0, 2);
        for dx in [14, 16, 18, 20] {
            assert_eq!(
                grating(dx, 2).axis_translation(&reference, false),
                ([dx as i8, 0], 1024)
            );
        }
    }

    #[test]
    fn long_link_is_checked_at_each_block_and_can_propagate_to_the_edge() {
        let r = translated_preview(0, 0);
        let seed = Link::default();
        let options = Allocation::default();
        let last = r.stride - 4;
        let src = r.block(last, 0);
        let (link, _) =
            Link::estimate_with_translation(src, &r, [last - 95, 0], [seed; 2], [95, 0], options);
        assert_eq!((link.dx, link.dy), (95, 0));
        assert!(link.weight > 0);
        let cols = r.stride / 4;
        let mut dst = vec![0; cols * (r.rows / 4)];
        // Use a legal aligned origin for the propagation test.
        let (link, _) =
            Link::estimate_with_translation(src, &r, [last - 96, 0], [seed; 2], [96, 0], options);
        link.propagate((last - 96) / 4, cols, 1, &mut dst);
        assert_eq!(dst.iter().filter(|&&n| n > 0).count(), 1);
        assert!(dst[cols - 1] > 0);
        for [dx, dy] in [[-95, 0], [96, 0], [0, -64]] {
            let (zero, _) = Link::estimate_with_translation(
                r.block(0, 0),
                &r,
                [0, 0],
                [seed; 2],
                [dx, dy],
                options,
            );
            assert_eq!((zero.dx, zero.dy), (0, 0));
        }
        let (guarded, _) = Link::estimate_with_translation(
            r.block(4, 0),
            &r,
            [0, 0],
            [seed; 2],
            [-95, -12],
            options,
        );
        assert_eq!((guarded.dx, guarded.dy), (4, 0));
    }

    #[test]
    fn prepared_fields_require_the_same_predecessor_and_policy() {
        let size = wmedia_core::Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let mut pool = wmedia_core::FramePool::<Yuv420p>::new(size, 1).unwrap();
        let mut producer = InputAnalyzer {
            input: Admission::default(),
            allocation: Allocation::default(),
        };
        let mut prepare = |flat| {
            let mut frame = pool.try_acquire().unwrap();
            let (pixels, stride) = frame.plane_mut(0).unwrap();
            for row in pixels.chunks_mut(stride) {
                row[..8].fill(0);
                row[8..16].fill(if flat { 0 } else { 240 });
            }
            producer.prepare(frame.freeze()).analysis.unwrap()
        };
        let mut input = Admission::default();
        let start = AnalysisOptions {
            boundary: true,
            ..Default::default()
        };
        let next = AnalysisOptions::default();
        let first = input.accept(prepare(false), &start).unwrap();
        assert!(first.links.is_empty());
        assert_eq!(first.activity.len(), 1);
        // The producer saw an extra black frame. Recompute from the
        // detailed picture actually accepted, then resume direct reuse.
        drop(prepare(true));
        let stale = prepare(false);
        assert_eq!(stale.field.links[0].weight, 0);
        let matched = input.accept(stale, &next).unwrap();
        assert!(matched.links[0].weight > 0);
        assert_eq!(
            input.accept(prepare(false), &next).unwrap().activity.len(),
            1
        );
        assert!(
            input
                .accept(prepare(false), &start)
                .unwrap()
                .links
                .is_empty()
        );
        let mut changed = next;
        changed.allocation.model = TemporalModel::Logarithmic;
        assert!(input.accept(prepare(false), &changed).is_none());
        let groups = AnalysisOptions { max_b: 2, ..next };
        // Never reuse costs from a producer. The accepted history
        // starts with the most recent boundary and grows on each call.
        let group_start = AnalysisOptions {
            boundary: true,
            ..groups
        };
        assert_eq!(
            input.accept(prepare(false), &group_start).unwrap().costs,
            [0; 4]
        );
        assert_eq!(
            input.accept(prepare(false), &groups).unwrap().costs,
            [16, 0, 0, 0]
        );
        assert_eq!(
            input.accept(prepare(false), &groups).unwrap().costs,
            [16, 16, 0, 0]
        );
        let lazy = AnalysisOptions {
            defer_costs: true,
            ..groups
        };
        let mut saved = input.accept(prepare(false), &lazy).unwrap();
        assert_eq!(saved.costs, [0; 4]);
        assert_eq!(saved.group_images.len(), 4);
        let mut newest = input.accept(prepare(true), &lazy).unwrap();
        input.start_scene(&mut newest);
        newest.price_group();
        assert_eq!(newest.costs, [0; 4]);
        assert!(newest.group_images.is_empty());
        saved.price_group();
        assert!(saved.group_images.is_empty());
        saved.price_group();
        assert_eq!(saved.costs, [16, 16, 16, 0]);
        let mut after = input.accept(prepare(true), &lazy).unwrap();
        after.price_group();
        assert_eq!(after.costs, [16, 0, 0, 0]);
    }

    #[test]
    fn groups_charge_each_intermediate_and_optimize_the_remaining_suffix() {
        let select = |costs: &[[u32; 4]], n| super::select(costs, n, Default::default());
        let flat = [90; 4];
        assert_eq!(select(&[flat], 3), 0);
        assert_eq!(select(&[flat; 2], 3), 1);
        // The first pair wins alone. Over three frames the second
        // pair has a much cheaper endpoint, so a P should come first.
        let cheap = [90, 10, 300, 0];
        assert_eq!(select(&[flat, flat, cheap], 2), 0);
        assert_eq!(select(&[flat, flat, [90, 90, 5, 0]], 2), 2);
        assert_eq!(select(&[flat, flat, flat, [90, 90, 90, 5]], 3), 3);
        assert_eq!(select(&[flat, flat, flat, [90, 90, 90, 5]], 1), 1);
    }

    #[test]
    fn anchor_history_rotates_at_admission_and_clears_at_cuts() {
        let size = wmedia_core::Video {
            width: 16.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let mut pool = wmedia_core::FramePool::<Yuv420p>::new(size, 1).unwrap();
        let mut tree = Tree::default();
        let mut push = |value: u8, boundary| {
            let mut f = pool.try_acquire().unwrap();
            f.plane_mut(0).unwrap().0.fill(value);
            tree.input
                .analyze(
                    &f.freeze(),
                    AnalysisOptions {
                        boundary,
                        max_b: 3,
                        ..Default::default()
                    },
                )
                .costs
        };
        assert_eq!(push(0, true), [0; 4]);
        for value in 1..4 {
            push(value, false);
        }
        assert_eq!(push(4, false), [32, 48, 64, 80]);
        assert_eq!(push(5, true), [0; 4]);
        assert_eq!(push(6, false), [32, 0, 0, 0]);
    }

    #[test]
    fn pan_limit_counts_only_supported_long_translations() {
        let field = Field {
            links: vec![
                Link {
                    dx: -3,
                    dy: 0,
                    weight: 180,
                },
                Link {
                    dx: 0,
                    dy: 5,
                    weight: 50,
                },
                Link {
                    dx: 2,
                    dy: -2,
                    weight: 224,
                },
                Link {
                    dx: 5,
                    dy: 0,
                    weight: 0,
                },
            ],
            ..Default::default()
        };
        assert!(field.pan_exceeds(49, 8));
        assert!(!field.pan_exceeds(50, 8));
        assert!(field.pan_exceeds(24, 19));
        assert!(!field.pan_exceeds(0, 20));
        assert!(!Field::default().pan_exceeds(0, 8));
    }

    #[test]
    fn only_unreliable_fast_motion_shortens_a_pyramid() {
        let quiet = Link {
            weight: 200,
            ..Default::default()
        };
        let test = |step: i8, weak: u8, affected: usize, active: usize| {
            let mut next = [quiet; 100];
            let mut old = [quiet; 100];
            // All sample positions are real cells. Starting at 0 here
            // lets the displaced link land one cell to the right.
            for link in &mut next[..active] {
                link.dx = 1;
            }
            for link in &mut next[..affected] {
                link.dx = step;
            }
            for link in &mut old[1..=affected] {
                link.weight = weak;
            }
            let path = MotionPath {
                fields: [&next, &old, &[quiet; 100], &[quiet; 100]],
                len: 4,
            };
            [false, true].map(|recording| path.pyramid_b_count(100, recording))
        };
        assert_eq!(test(3, 33, 20, 100), [3, 3]);
        assert_eq!(test(3, 32, 19, 100), [3, 3]);
        assert_eq!(test(3, 32, 20, 100), [2, 1]);
        assert_eq!(test(2, 0, 20, 100), [3, 3]);
        assert_eq!(test(3, 0, 4, 4), [3, 3]);
        assert_eq!(test(3, 0, 5, 5), [2, 1]);
        let empty = MotionPath {
            fields: [&[]; 4],
            len: 4,
        };
        assert_eq!(empty.pyramid_b_count(1, true), 3);
    }

    #[test]
    fn anchor_pan_limit_counts_supported_paths_and_allows_reversals() {
        let mut newer = [Link::default(); 4];
        let mut older = newer;
        newer[0] = Link {
            dx: 4,
            dy: 0,
            weight: 180,
        };
        newer[1] = newer[0];
        older[1] = newer[0];
        let path = MotionPath {
            fields: [&newer, &older, &[], &[]],
            len: 2,
        };
        // One of four blocks travels 32 luma pixels. The other has no
        // match on its second step. Both comparisons are strict.
        assert!(path.exceeds(4, 24, 24));
        assert!(!path.exceeds(4, 25, 24));
        assert!(!path.exceeds(4, 0, 32));
        older[1].dx = -4;
        let reverse = MotionPath {
            fields: [&newer, &older, &[], &[]],
            len: 2,
        };
        assert!(!reverse.exceeds(4, 0, 1));
    }

    fn four_pictures() -> VecDeque<Entry> {
        let size = wmedia_core::Video {
            width: 128.try_into().unwrap(),
            height: 16.try_into().unwrap(),
        };
        let mut pool = wmedia_core::FramePool::new(size, 4).unwrap();
        (0..4)
            .map(|_| {
                let frame = pool.try_acquire().unwrap().freeze();
                Entry {
                    preview: super::super::Preview::new(&frame),
                    frame,
                    repeated: Vec::new(),
                    scroll: false,
                    prefer_intra: false,
                    force: false,
                    rate: None,
                    dts: None,
                    analysis: Field::default(),
                }
            })
            .collect()
    }

    #[test]
    fn deferred_live_contrast_survives_window_changes_and_drain() {
        let policy = Allocation {
            model: TemporalModel::Visibility,
            ..Default::default()
        };
        let setup = || {
            let mut tree = Tree::default();
            let mut queue = four_pictures();
            for (i, entry) in queue.iter_mut().enumerate() {
                entry.analysis = tree.input.analyze(
                    &entry.frame,
                    AnalysisOptions {
                        boundary: i == 0,
                        allocation: policy,
                        ..Default::default()
                    },
                );
            }
            (tree, queue)
        };
        let (mut tree, mut queue) = setup();
        tree.plan(&mut queue, 0, 2, true, policy, false);
        assert!(
            queue
                .iter()
                .all(|e| e.analysis.visibility.offsets().is_none())
        );
        // Shift a moving successor into the window. Weights are now
        // needed even for the formerly quiet entries.
        queue[3].analysis.prediction_error = 1.0;
        tree.plan(&mut queue, 1, 2, false, policy, false);
        assert!(queue[0].analysis.local_offsets().is_none());
        assert!(
            queue
                .iter()
                .skip(1)
                .all(|e| e.analysis.local_offsets().is_some())
        );

        // At the tail there may be no successor at all, but the B
        // pictures and the final anchor still use their local maps.
        let (mut tree, mut queue) = setup();
        tree.plan(&mut queue, 3, 0, false, policy, false);
        assert!(queue.iter().all(|e| e.analysis.local_offsets().is_some()));
    }

    #[test]
    fn adaptive_motion_groups_need_evidence_for_shortening() {
        let mut queue = four_pictures();
        let step = crate::tuning::StepLimit {
            percent: 6,
            pixels: 24.try_into().unwrap(),
        };
        let prefer =
            |q: &VecDeque<Entry>, remaining, peak| prefer_motion_groups(q, remaining, peak, step);
        // A cheap adjacent prediction is sufficient even at the GOP tail.
        assert!(prefer(&queue, 1, 3.99));
        assert!(!prefer(&queue, 3, 4.0));

        // One broken trajectory among eight moving blocks does not
        // cross the one-fifth threshold. Two lost tracks do.
        for e in &mut queue {
            e.analysis.links = vec![
                Link {
                    dx: 0,
                    dy: 0,
                    weight: 192
                };
                8
            ];
        }
        for link in &mut queue[3].analysis.links {
            link.dx = -3;
        }
        queue[3].analysis.links[7].dx = -8;
        assert!(!prefer(&queue, 3, 6.0));
        queue[2].analysis.links[4].weight = 0;
        assert!(prefer(&queue, 3, 6.0));
        // One long step out of eight exceeds half a 20% allowance,
        // but stays below half a 26% allowance.
        for (percent, expected) in [(20, true), (26, false)] {
            let limit = crate::tuning::StepLimit { percent, ..step };
            assert_eq!(prefer_motion_groups(&queue, 3, 6.0, limit), expected);
        }
        assert!(!prefer(&queue, 2, 6.0));
        queue[1].force = true;
        assert!(!prefer(&queue, 3, 6.0));
        queue[1].force = false;
        queue[2].rate = Some(1_000_000);
        assert!(!prefer(&queue, 3, 6.0));
        queue[2].rate = None;
        // Broken short tracks on a fine texture are insufficient.
        queue[3].analysis.links[7].dx = -3;
        assert!(!prefer(&queue, 3, 6.0));
        queue.pop_back();
        assert!(!prefer(&queue, 3, 6.0));
    }

    #[test]
    fn both_motion_limits_guard_the_entire_group() {
        use crate::tuning::{GroupTuning, PanLimit, StepLimit};
        let mut queue = four_pictures();
        let links = |dx: i8| {
            (0..8)
                .map(|i| Link {
                    dx,
                    dy: 0,
                    weight: if (0..32).contains(&(4 * i + dx)) {
                        192
                    } else {
                        0
                    },
                })
                .collect::<Vec<_>>()
        };
        let path = GroupTuning {
            full_span: true,
            pan_limit: Some(PanLimit::AnchorPath {
                percent: 12,
                pixels: 48.try_into().unwrap(),
            }),
            ..Default::default()
        };
        let both = GroupTuning {
            step_limit: Some(StepLimit {
                percent: 6,
                pixels: 24.try_into().unwrap(),
            }),
            ..path
        };
        assert_eq!(both.adaptive_step(), None);
        let mut adaptive = GroupTuning {
            motion_groups: true,
            ..both
        };
        assert_eq!(adaptive.adaptive_step(), both.step_limit);
        adaptive.step_limit.as_mut().unwrap().pixels = 49.try_into().unwrap();
        assert_eq!(adaptive.adaptive_step(), None);
        adaptive.step_limit = both.step_limit;
        adaptive.step_limit.as_mut().unwrap().percent = 13;
        assert_eq!(adaptive.adaptive_step(), None);
        // Four steady 16-pixel steps would cross the anchor limit.
        for entry in &mut queue {
            entry.analysis.links = links(4);
        }
        assert_eq!(group_limit(&queue, 3, 3, both), 2);
        assert_eq!(group_limit(&queue, 3, 1, both), 1);
        // A reversal hides two 32-pixel jumps from the net displacement.
        queue[0].analysis.links = links(8);
        queue[1].analysis.links = links(-8);
        assert_eq!(group_limit(&queue, 3, 3, path), 3);
        assert_eq!(group_limit(&queue, 3, 3, both), 0);
        // A missing match prevents tracing across the jump. Its own
        // step still rules out the last B, at any position in the group.
        for jump in 0..4 {
            for (i, entry) in queue.iter_mut().enumerate() {
                entry.analysis.links = if i == jump {
                    links(-8)
                } else {
                    vec![Link::default(); 8]
                };
            }
            assert_eq!(group_limit(&queue, 3, 3, path), 3);
            assert_eq!(group_limit(&queue, 3, 3, both), jump.saturating_sub(1));
        }
    }

    #[test]
    fn neighbor_paths_do_not_wrap_or_cross_missing_fields() {
        let links = [1, 2, 3, 4].map(|dx| Link {
            dx,
            dy: 0,
            weight: 96,
        });
        let mut path = MotionPath {
            fields: [&links, &[], &[], &[]],
            len: 1,
        };
        assert!(path.neighbors(0, 2).eq([[32, 0], [48, 0]]));
        assert!(path.neighbors(1, 2).eq([[64, 0]]));
        assert!(path.neighbors(2, 2).eq([[64, 0]]));
        assert!(path.neighbors(3, 2).next().is_none());
        path.len = 2;
        assert!(path.neighbors(0, 2).next().is_none());
    }

    #[test]
    fn temporal_seed_tracks_the_displaced_block_and_stops_at_boundaries() {
        let mut newer = [Link::default(); 6];
        let mut older = newer;
        newer[4] = Link {
            dx: 3,
            dy: -4,
            weight: 180,
        };
        older[2] = Link {
            dx: -1,
            dy: 0,
            weight: 120,
        };
        let mut path = MotionPath {
            fields: [&newer, &older, &[], &[]],
            len: 2,
        };
        // (3 - 1, -4) preview samples in quarter-luma units.
        assert_eq!(path.displacement(4, 3), Some([32, -64]));
        assert_eq!(path.displacement(3, 3), None);
        path.len = 3;
        assert_eq!(path.displacement(4, 3), None);
    }

    #[test]
    fn fractional_motion_splits_dependency_and_bounds_fan_in() {
        let mut dst = [0; 4];
        let link = Link {
            dx: -1,
            dy: -1,
            weight: 128,
        };
        link.propagate(3, 2, 0, &mut dst);
        assert_eq!(dst, [8, 24, 24, 72]);
        let mut weighted = [0; 4];
        link.distribute(3, 2, 384, 128, &mut weighted);
        assert_eq!(weighted, [16, 48, 48, 144]);
        let mut reverse = [0; 4];
        Link {
            dx: 1,
            dy: 1,
            weight: 128,
        }
        .propagate(0, 2, 256, &mut reverse);
        assert_eq!(reverse, [144, 48, 48, 16]);

        let mut bounded = [0];
        Link {
            weight: 224,
            ..Link::default()
        }
        .propagate(0, 1, u32::MAX, &mut bounded);
        assert_eq!(bounded, [57567]);
    }

    #[test]
    fn preview_matches_clamped_samples_across_cell_and_stride_boundaries() {
        for width in [2, 4, 14, 16, 18, 60, 62, 64, 66, 130, 1920] {
            let height = 22;
            let stride = width + 17;
            let data: Vec<u8> = (0..stride * height)
                .map(|i| ((i * 73 + i / 23) & 255) as u8)
                .collect();
            let mut preview = Image::default();
            preview.append(
                wmedia_core::Plane {
                    data: &data,
                    stride,
                },
                width,
                height,
                &[],
            );
            for (i, &value) in preview.data.iter().enumerate() {
                let x = 4 * (i % preview.stride);
                let y = 4 * (i / preview.stride);
                let sample = |dx: usize, dy: usize| {
                    u16::from(data[(y + dy).min(height - 1) * stride + (x + dx).min(width - 1)])
                };
                let total = sample(1, 1) + sample(1, 2) + sample(2, 1) + sample(2, 2);
                assert_eq!(u16::from(value), (total + 2) / 4);
            }
        }
    }

    #[test]
    fn downsampling_extends_visible_pixels_at_both_edges() {
        let size = wmedia_core::Video {
            width: 18.try_into().unwrap(),
            height: 18.try_into().unwrap(),
        };
        let mut pool = wmedia_core::FramePool::<Yuv420p>::new(size, 1).unwrap();
        let mut frame = pool.try_acquire().unwrap();
        let (data, stride) = frame.plane_mut(0).unwrap();
        data.fill(255);
        for (y, row) in data.chunks_mut(stride).take(18).enumerate() {
            for (x, v) in row[..18].iter_mut().enumerate() {
                *v = (x + 2 * y) as u8;
            }
        }
        let mut preview = Image::default();
        preview.load(&frame.freeze());
        assert_eq!(preview.block(4, 4), [51; 16]);
        assert_eq!(preview.data[0], 5);
    }

    #[test]
    fn flat_static_and_translated_detail_have_distinct_dependencies() {
        let reference = Image {
            data: (0..32).map(|i| ((i % 8) * 27) as u8).collect(),
            stride: 8,
            rows: 4,
        };
        let estimate = |src| {
            Link::estimate(
                src,
                &reference,
                4,
                0,
                Link::default(),
                Link::default(),
                Allocation::default(),
            )
            .0
        };
        assert_eq!(estimate([128; 16]).weight, 0);
        let still = estimate(reference.block(4, 0));
        assert_eq!((still.dx, still.dy, still.weight), (0, 0, 224));
        let shifted = estimate(reference.block(3, 0));
        assert_eq!((shifted.dx, shifted.dy), (-1, 0));
        assert!(shifted.weight > 200);
    }
}

#[test]
fn motion_groups_respect_repeats_motion_and_control_boundaries() {
    use crate::{EncodingMode, H264Encoder, RateControl};
    use wmedia_core::{FramePool, TimeBase, Video};

    let size = Video {
        width: 48.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 60).unwrap();
    let mut enc = H264Encoder::new(
        crate::H264Config {
            keyframe_interval: Some(60),
            ..crate::H264Config::basic(RateControl::Crf(27))
        },
        size,
        time,
        time,
    )
    .unwrap();
    enc.change(|c| c.mode = EncodingMode::Recording).unwrap();
    let look = enc.lookahead.as_mut().unwrap();
    let groups = crate::SearchTuning::default().groups;
    let mut pool = FramePool::<Yuv420p>::new(size, 5).unwrap();
    let mut make = |level| {
        let mut frame = pool.try_acquire().unwrap();
        frame.plane_mut(0).unwrap().0.fill(level);
        frame.freeze()
    };
    look.previous = Some(super::Preview::new(&make(40)));
    for level in [42, 44, 46, 48] {
        assert_eq!(look.motion_group(3, groups), 1);
        let frame = make(level);
        look.queue.push_back(Entry {
            repeated: Vec::new(),
            scroll: false,
            prefer_intra: false,
            preview: super::Preview::new(&frame),
            frame,
            force: false,
            rate: None,
            dts: None,
            analysis: Field {
                links: vec![
                    Link {
                        dx: 1,
                        dy: 0,
                        weight: 150
                    };
                    3
                ],
                ..Default::default()
            },
        });
    }
    assert_eq!(look.motion_group(3, groups), 3);
    assert_eq!(look.motion_group(2, groups), 1);
    look.queue[3].analysis.links[0].weight = 0;
    assert_eq!(look.motion_group(3, groups), 3);
    look.queue[1].analysis.links[1].dy = 2;
    assert_eq!(look.motion_group(3, groups), 1);
    look.queue[0].preview.luma.fill(40);
    assert_eq!(look.motion_group(3, groups), 1);
    look.queue[2].preview.luma.fill(44);
    assert_eq!(look.motion_group(3, groups), 3);
    look.queue[3].force = true;
    assert_eq!(look.motion_group(3, groups), 1);
    look.queue[3].force = false;
    look.queue[2].rate = Some(1_000_000);
    assert_eq!(look.motion_group(3, groups), 1);
    look.queue[2].rate = None;
    look.queue[3].preview = super::Preview::new(&make(220));
    assert_eq!(look.motion_group(3, groups), 1);

    let groups = crate::tuning::GroupTuning {
        motion_floor: 0,
        ..groups
    };
    for (e, level) in look.queue.iter_mut().zip([44, 44, 48, 52]) {
        e.preview = super::Preview::new(&make(level));
    }
    assert_eq!(look.motion_group(1, groups), 1);
    assert_eq!(look.motion_group(2, groups), 2);
    assert_eq!(look.motion_group(3, groups), 2);
    look.queue[3].force = true;
    assert_eq!(look.motion_group(3, groups), 2);
    look.queue[3].force = false;
    for i in 0..3 {
        look.queue[i].force = true;
        assert_eq!(look.motion_group(3, groups), 1);
        look.queue[i].force = false;
        look.queue[i].rate = Some(1_000_000);
        assert_eq!(look.motion_group(3, groups), 1);
        look.queue[i].rate = None;
    }
    look.queue[2].preview = super::Preview::new(&make(220));
    assert_eq!(look.motion_group(3, groups), 1);
    for (i, e) in look.queue.iter_mut().enumerate() {
        e.preview = super::Preview::new(&make(40));
        e.preview.luma[i] = 90;
        e.analysis.links.clear();
    }
    assert_eq!(look.motion_group(3, groups), 3);
    assert_eq!(look.motion_group(2, groups), 1);
    look.previous = Some(super::Preview::new(&make(45)));
    assert_eq!(look.motion_group(3, groups), 1);
}

#[test]
fn scheduled_credit_is_local_and_retries_do_not_accumulate() {
    use crate::dpb::{Dpb, PictureId};
    let size = wmedia_core::Video {
        width: 16.try_into().unwrap(),
        height: 18.try_into().unwrap(),
    };
    let bands = crate::slices::Band::split(size, 2.try_into().unwrap(), true).unwrap();
    let mut pool = wmedia_core::FramePool::new(size, 2).unwrap();
    let mut queue: VecDeque<_> = (0..2)
        .map(|_| {
            let mut frame = pool.try_acquire().unwrap();
            let (data, stride) = frame.plane_mut(0).unwrap();
            for row in data.chunks_mut(stride).take(16) {
                row[..8].fill(220);
            }
            let frame = frame.freeze();
            Entry {
                repeated: Vec::new(),
                scroll: false,
                prefer_intra: false,
                preview: super::Preview::new(&frame),
                frame,
                force: false,
                rate: None,
                dts: None,
                analysis: Field {
                    offsets: vec![-1, 0],
                    ..Default::default()
                },
            }
        })
        .collect();
    let mut dpb = Dpb::default();
    dpb.commit(PictureId(0), 0);
    let group = dpb.plan_group(1, 1).unwrap();
    let mut scheduled = Scheduled::default();
    for _ in 0..2 {
        assert_eq!(
            scheduled.offsets(&queue, group, &bands, 16, false),
            &[-2, 0]
        );
        assert_eq!(queue[1].analysis.offsets, [-1, 0]);
    }
    queue[1].analysis.offsets[0] = -7;
    assert_eq!(
        scheduled.offsets(&queue, group, &bands, 16, false),
        &[-7, 0]
    );
}

#[test]
fn midpoint_descendants_propagate_through_both_lists() {
    let texture = Image {
        data: [0, 0, 200, 200].repeat(4),
        stride: 4,
        rows: 4,
    };
    let flat = Image {
        data: vec![64; 16],
        stride: 4,
        rows: 4,
    };
    let mut mid = [0];
    let mut future = [0];
    credit(&texture, &flat, &texture, [1, 1], None, None, &mut mid);
    assert_eq!(mid, [224]);
    credit(
        &texture,
        &texture,
        &texture,
        [1, 1],
        None,
        Some(&mut mid),
        &mut future,
    );
    assert_eq!(mid, [336]);
    assert_eq!(future, [112]);
    credit(
        &texture,
        &flat,
        &texture,
        [2, 2],
        Some(&mid),
        None,
        &mut future,
    );
    assert_eq!(future, [630]);
    assert_eq!(protection(mid[0], 16), 1);
    assert_eq!(protection(future[0], 16), 2);
}

#[test]
fn logarithmic_steps_round_the_full_dependency_ratio() {
    let model = TemporalModel::Logarithmic;
    let thresholds = crate::SearchTuning::default().dependency_thresholds;
    for score in 0u32..=16_384 {
        let rounded = (2. * (1. + f64::from(score) / 256.).log2()).round() as i8;
        assert_eq!(
            model.offset(score, 0, thresholds, [256, 100]),
            -rounded.min(12)
        );
    }
    assert_eq!(model.offset(u32::MAX, 240, thresholds, [256, 100]), -12);
    assert_eq!(model.offset(256, 0, thresholds, [256, 100]), -2);
    assert_eq!(model.offset(256, 240, thresholds, [256, 100]), -1);
    assert_eq!(model.offset(0, 0, thresholds, [256, 100]), 0);
}

#[test]
fn logarithmic_allocation_keeps_reused_detail_on_predicted_blocks() {
    use TemporalModel::{Logarithmic, Thresholds};
    let texture = Image {
        data: [99, 101, 99, 101].repeat(4),
        stride: 4,
        rows: 4,
    };
    let estimate = |model| {
        Link::estimate(
            texture.block(0, 0),
            &texture,
            0,
            0,
            Link::default(),
            Link::default(),
            Allocation {
                model,
                ..Default::default()
            },
        )
        .0
    };
    assert_eq!(estimate(Thresholds).weight, 0);
    let link = estimate(Logarithmic);
    assert_eq!(link.weight, 240);
    let thresholds = crate::SearchTuning::default().dependency_thresholds;
    let repeated = |link: Link, model: TemporalModel| {
        let mut total = 0;
        for _ in 0..super::EncodingMode::Recording.lookahead() {
            let mut credit = [0];
            link.propagate(0, 1, total, &mut credit);
            total = credit[0];
        }
        model.offset(total, u32::from(link.weight), thresholds, [256, 100])
    };
    assert_eq!(
        repeated(
            Link {
                weight: 224,
                ..link
            },
            Thresholds
        ),
        0
    );
    assert_eq!(repeated(link, Logarithmic), -6);
    assert_eq!(repeated(Link::default(), Logarithmic), 0);
}

#[test]
fn a_settled_layout_change_cannot_cache_a_p_map_for_the_new_idr() {
    let size = wmedia_core::Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let mut pool = wmedia_core::FramePool::new(size, 2).unwrap();
    let mut layout = |swap| {
        let mut input = pool.try_acquire().unwrap();
        let (data, stride) = input.plane_mut(0).unwrap();
        for row in data.chunks_mut(stride).take(32) {
            for (x, sample) in row[..32].iter_mut().enumerate() {
                let level = if (x < 16) ^ swap { 32 } else { 192 };
                *sample = level + (x / 4 % 2) as u8 * 32;
            }
        }
        input.freeze()
    };
    let old = layout(false);
    let new = layout(true);
    let mut tree = Tree::default();
    let mut queue: VecDeque<_> = (0..7)
        .map(|i| {
            let frame = if i == 0 { old.clone() } else { new.clone() };
            Entry {
                repeated: Vec::new(),
                scroll: false,
                prefer_intra: false,
                preview: super::Preview::new(&frame),
                analysis: tree.input.analyze(
                    &frame,
                    AnalysisOptions {
                        boundary: i == 0,
                        max_b: 1,
                        ..Default::default()
                    },
                ),
                frame,
                force: false,
                rate: None,
                dts: None,
            }
        })
        .collect();
    let before = &queue[0].preview;
    let after = &queue[1].preview;
    assert!(!before.cut(after));
    assert!(before.settled_cut(after, queue.get(2)));
    assert!(queue[1].analysis.links.iter().all(|link| link.weight > 0));
    let policy = Allocation::new(&crate::SearchTuning::default(), super::EncodingMode::Live);
    // Six successors normally prepare two maps. The second has an
    // incoming link to the old scene and would be priced as a P picture.
    tree.plan(&mut queue, 0, 6, true, policy, false);
    assert_eq!(queue[1].analysis.offsets(), Some(&[0; 4][..]));
    for entry in &mut queue {
        entry.analysis.offsets.clear();
    }
    tree.plan(&mut queue, 0, 6, true, policy, true);
    assert!(queue.iter().all(|e| e.analysis.offsets().is_none()));
    queue.pop_front();
    tree.plan(&mut queue, 0, 5, true, policy, true);
    assert_eq!(queue[0].analysis.offsets(), Some(&[-2; 4][..]));
}

#[test]
fn live_visibility_follows_dependencies_while_the_window_repeats() {
    use super::EncodingMode::{Live, Recording};
    let size = wmedia_core::Video {
        width: 64.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let mut pool = wmedia_core::FramePool::new(size, 8).unwrap();
    let mut picture = |n: usize| {
        let mut input = pool.try_acquire().unwrap();
        let (data, stride) = input.plane_mut(0).unwrap();
        for (y, row) in data.chunks_mut(stride).take(32).enumerate() {
            for (x, sample) in row[..64].iter_mut().enumerate() {
                // Texture on the left, a gentle ramp on the right.
                *sample = if x < 32 {
                    64 + ((x / 4 * 31 + y / 4 * 17) % 96) as u8
                } else {
                    (100 + x / 8 + n * (x / 4 % 2)) as u8
                };
            }
        }
        input.freeze()
    };
    let still = vec![picture(0); 6];
    let moving: Vec<_> = (0..6).map(|i| picture(4 * i)).collect();
    let plan = |frames: &[Frame<Yuv420p>], model, mode| {
        let policy = crate::SearchTuning {
            temporal_model: model,
            ..Default::default()
        };
        let allocation = Allocation::new(&policy, mode);
        let mut tree = Tree::default();
        let mut queue: VecDeque<_> = frames
            .iter()
            .enumerate()
            .map(|(i, frame)| Entry {
                repeated: Vec::new(),
                scroll: false,
                prefer_intra: false,
                preview: super::Preview::new(frame),
                analysis: tree.input.analyze(
                    frame,
                    AnalysisOptions {
                        boundary: i == 0,
                        max_b: 1,
                        defer_costs: false,
                        allocation,
                    },
                ),
                frame: frame.clone(),
                force: false,
                rate: None,
                dts: None,
            })
            .collect();
        tree.plan(&mut queue, 0, 5, true, allocation, false);
        let head = &queue[0].analysis;
        let last = &queue[5].analysis;
        (
            head.offsets().unwrap().to_vec(),
            [head.quiet, last.quiet],
            last.local_offsets().is_some(),
        )
    };
    use TemporalModel::{Logarithmic, Visibility};
    let expected = plan(&still, Logarithmic, Live).0;
    // The whole window switches, including pictures without a map yet.
    assert_eq!(plan(&still, Visibility, Live), (expected, [true; 2], false));
    let (offsets, quiet, local) = plan(&moving, Visibility, Live);
    assert!(quiet == [false; 2] && local);
    assert_ne!(offsets, plan(&moving, Logarithmic, Live).0);
    // Forty pictures of context keep the contrast map everywhere.
    let (_, quiet, local) = plan(&still, Visibility, Recording);
    assert!(quiet == [false; 2] && local);
}

#[test]
fn reference_credit_depends_on_residual_size_in_recording_crf() {
    use super::EncodingMode::{Live, Recording};
    let mut policy = crate::SearchTuning::default();
    let prior = Allocation::new(&policy, Recording);
    policy.temporal_model = TemporalModel::Logarithmic;
    let live = Allocation::new(&policy, Live);
    let long = Allocation::new(&policy, Recording);
    let size = wmedia_core::Video {
        width: 16.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let mut pool = wmedia_core::FramePool::new(size, 2).unwrap();
    let mut sample = |delta| {
        let mut frame = pool.try_acquire().unwrap();
        let (data, stride) = frame.plane_mut(0).unwrap();
        for row in data.chunks_mut(stride) {
            row[..8].fill(64 + delta);
            row[8..16].fill(192 + delta);
        }
        frame.freeze()
    };
    let (past, current) = (sample(0u8), sample(4));
    let weight = |allocation, crf| {
        let mut input = Tree::new(crf).input;
        let start = || AnalysisOptions {
            boundary: true,
            allocation,
            ..Default::default()
        };
        assert!(input.analyze(&past, start()).links.is_empty());
        let field = input.analyze(
            &current,
            AnalysisOptions {
                boundary: false,
                ..start()
            },
        );
        assert!(input.analyze(&current, start()).links.is_empty());
        field.links[0].weight
    };
    // Intra SAD 1024, residual SAD 64. At CRF 28 this is exactly
    // the half-weight point, so average 225 and 120.
    assert_eq!(weight(prior, Some(28)), 210);
    assert_eq!(weight(live, Some(28)), 225);
    assert_eq!(weight(long, None), 225);
    assert_eq!(weight(long, Some(28)), 173);
    let weights: Vec<_> = (0..=51).map(|qp| weight(long, Some(qp))).collect();
    assert!(weights.windows(2).all(|w| w[0] <= w[1]));
    assert!(weights[0] < weights[28] && weights[28] < weights[51]);
}

#[test]
fn quantization_preserves_unsupported_and_perfect_motion_links() {
    let policy = crate::SearchTuning {
        temporal_model: TemporalModel::Logarithmic,
        ..Default::default()
    };
    let mut allocation = Allocation::new(&policy, super::EncodingMode::Recording);
    allocation.noise = Tree::new(Some(0)).input.noise;
    assert_eq!(allocation.link_weight(0, 1), 0);
    assert_eq!(allocation.link_weight(1, 16 * 255), 1);
    let reference = Image {
        data: [32, 32, 160, 160, 64, 64, 64, 64].repeat(4),
        stride: 8,
        rows: 4,
    };
    let link = Link::estimate(
        reference.block(0, 0),
        &reference,
        4,
        0,
        Link::default(),
        Link::default(),
        allocation,
    )
    .0;
    // The motion penalty belongs only to the rate estimate.
    assert_eq!((link.dx, link.dy, link.weight), (-4, 0, 240));
}

#[test]
fn only_the_long_logarithmic_window_carries_flat_reuse() {
    use super::EncodingMode::{Live, Recording};
    let mut tuning = crate::SearchTuning::default();
    let base = Allocation::new(&tuning, Recording);
    tuning.temporal_model = TemporalModel::Logarithmic;
    let live = Allocation::new(&tuning, Live);
    let long = Allocation::new(&tuning, Recording);
    assert_eq!(
        (base.origin(true), live.origin(true), long.origin(true)),
        (0, 2, 3)
    );
    assert_eq!(long.origin(false), 2);
    let reference = Image {
        data: vec![100; 16],
        stride: 4,
        rows: 4,
    };
    let estimate = |profile, changes: usize| {
        let mut src = [100; 16];
        src[..changes].fill(101);
        let seed = Link {
            dx: 4,
            dy: 0,
            weight: 224,
        };
        let link = Link::estimate(src, &reference, 0, 0, seed, seed, profile).0;
        assert_eq!((link.dx, link.dy), (0, 0));
        link.weight
    };
    assert_eq!(estimate(base, 0), 0);
    assert_eq!(estimate(live, 0), 0);
    for changes in 0..=16 {
        assert_eq!(estimate(long, changes), (12 * (16 - changes)) as u8);
    }
}

#[test]
fn smoothing_uses_unmodified_neighbours_and_replicates_edges() {
    let mut above = Vec::new();
    for cols in [1, 7, 2, 8, 3] {
        for rows in [1, 2, 5] {
            let n = cols * rows;
            let raw: Vec<i8> = (0..n).map(|i| -((i * 5 % 13) as i8)).collect();
            let mut result = raw.clone();
            smooth_offsets(&mut result, cols, &mut above, true);
            for (i, &v) in result.iter().enumerate() {
                let (x, y) = (i % cols, i / cols);
                let sample = |x, y| f64::from(raw[y * cols + x]);
                let avg = sample(x, y) * 0.5
                    + (sample(x.saturating_sub(1), y)
                        + sample((x + 1).min(cols - 1), y)
                        + sample(x, y.saturating_sub(1))
                        + sample(x, (y + 1).min(rows - 1)))
                        * 0.125;
                assert_eq!(v, avg.round() as i8);
            }
            result.fill(-12);
            smooth_offsets(&mut result, cols, &mut above, true);
            assert_eq!(result, vec![-12; n]);
        }
    }
}

#[test]
fn live_smoothing_keeps_constant_offsets_and_rounds_halves_away_from_zero() {
    let mut above = Vec::new();
    for offset in -15..=3 {
        let mut field = [offset; 6];
        smooth_offsets(&mut field, 3, &mut above, false);
        assert_eq!(field, [offset; 6]);
    }
    // The centre carries half the weight. Use opposite signs in
    // successive maps to check both directions of a half-step.
    for sign in [-1, 1] {
        let mut field = [0, 0, 0, 0, sign, 0, 0, 0, 0];
        smooth_offsets(&mut field, 3, &mut above, false);
        assert_eq!(field, [0, 0, 0, 0, sign, 0, 0, 0, 0]);
    }
}

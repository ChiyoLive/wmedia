//! Samples from the results of the macroblock layer (clauses 8.3 to 8.5).
use crate::{
    macroblock::{Coefficients, Kind, LEFT, Mb, RASTER, Split, Syntax, TOP, TOP_LEFT, TOP_RIGHT},
    picture::{Layout, MotionRows, Outcome, Picture},
    slice::{Scale, Slice, Weighting},
};
use wmedia_dsp::h264::BlockFns;

/// The current picture, which is not deblocked yet.
pub(crate) struct Target<'a> {
    /// The samples that still change.
    pub planes: [&'a mut [u8]; 3],
    pub sources: &'a [[&'a [u8]; 3]],
    /// Position of the first of them in the whole plane.
    pub first: [usize; 3],
    pub layout: Layout,
    pub kernels: &'static BlockFns,
    pub outcome: &'a mut Outcome,
    /// Room for the prediction from list 1.
    pub second: [u8; 256],
}

/// Fill the macroblocks of a row that no slice contained, with what was there
/// in the last picture.
pub(crate) fn conceal_row(
    target: &mut Target<'_>,
    syntax: &Syntax,
    motion: &mut MotionRows<'_>,
    last: Option<&Picture>,
    row: usize,
) {
    let width = target.layout.width;
    for (x, mb) in syntax.mbs.iter().enumerate() {
        let at = row * width + x;
        if mb.kind != Kind::Lost {
            continue;
        }
        target.outcome.lost = true;
        motion.clear(at);
        for (i, plane) in target.planes.iter_mut().enumerate() {
            let size = if i == 0 { 16 } else { 8 };
            let stride = target.layout.stride(i);
            for y in 0..size {
                let start = (row * size + y) * stride + x * size;
                let samples = &mut plane[start - target.first[i]..][..size];
                match last {
                    Some(last) => samples.copy_from_slice(&last.plane(i)[start..][..size]),
                    None => samples.fill(128),
                }
            }
        }
    }
}

/// Reconstruct one row of macroblocks. Lost ones are left alone.
pub(crate) fn reconstruct_row(
    target: &mut Target<'_>,
    syntax: &Syntax,
    slices: &[Slice],
    motion: &MotionRows<'_>,
    row: usize,
) {
    let width = target.layout.width;
    for (x, mb) in syntax.mbs.iter().enumerate() {
        let at = row * width + x;
        let Some(slice) = usize::from(mb.slice)
            .checked_sub(1)
            .and_then(|i| slices.get(i))
        else {
            continue;
        };
        let blocks = &syntax.blocks[mb.blocks as usize..];
        match mb.kind {
            Kind::Lost => {}
            Kind::Pcm => target.pcm(blocks, x, row),
            Kind::Inter => {
                target.inter(mb, slice, motion, at, [x, row]);
                target.luma_residual(mb, blocks, x, row);
                target.chroma_residual(mb, blocks, x, row);
            }
            _ => {
                target.intra_luma(mb, blocks, x, row, &syntax.last_line[0]);
                target.intra_chroma(mb, x, row, &syntax.last_line);
                target.chroma_residual(mb, blocks, x, row);
            }
        }
    }
}

type Source<'a> = (&'a [&'a [u8]; 3], [i32; 2]);

/// Position and size in whole luma samples, reference origins in quarters.
struct Partition<'a> {
    position: [usize; 2],
    size: [usize; 2],
    first: Source<'a>,
    second: Option<Source<'a>>,
}

// Side of the largest window of reference samples, and its row length here.
const WINDOW: usize = 21;
const WINDOW_STRIDE: usize = 32;

/// Reference samples of one component.
struct Reference<'a> {
    data: &'a [u8],
    stride: usize,
    // Without the padding of the rows.
    size: [usize; 2],
}

impl Reference<'_> {
    // Call `f` with a window at any position. Samples outside the picture
    // repeat its border.
    #[inline(always)]
    fn window(&self, [x, y]: [i32; 2], [w, h]: [usize; 2], f: impl FnOnce(&[u8], usize)) {
        let [width, height] = self.size;
        if let (Ok(left), Ok(top)) = (usize::try_from(x), usize::try_from(y))
            && left + w <= width
            && top + h <= height
        {
            return f(&self.data[top * self.stride + left..], self.stride);
        }
        self.border([x, y], [w, h], f);
    }

    #[inline(never)]
    fn border(&self, [x, y]: [i32; 2], [w, h]: [usize; 2], f: impl FnOnce(&[u8], usize)) {
        let [width, height] = self.size;
        let mut copy = [0; WINDOW * WINDOW_STRIDE];
        // The same interval of every source row is inside the picture.
        // Copy it as a span and extend the two ends independently. A window
        // may lie entirely to either side.
        let left = (-x).clamp(0, w as i32) as usize;
        let start = x.clamp(0, width as i32) as usize;
        let count = (width - start).min(w - left);
        for (row, y) in copy
            .as_chunks_mut::<WINDOW_STRIDE>()
            .0
            .iter_mut()
            .zip(y..)
            .take(h)
        {
            let line = &self.data[y.clamp(0, height as i32 - 1) as usize * self.stride..][..width];
            row[..left].fill(line[0]);
            row[left..left + count].copy_from_slice(&line[start..start + count]);
            row[left + count..w].fill(line[width - 1]);
        }
        f(&copy, WINDOW_STRIDE);
    }
}

impl Target<'_> {
    fn pcm(&mut self, blocks: &[Coefficients], x: usize, y: usize) {
        let samples = blocks[..24].as_flattened();
        let (luma, chroma) = samples.split_at(256);
        let (cb, cr) = chroma.split_at(64);
        for (i, (samples, size)) in [(luma, 16), (cb, 8), (cr, 8)].into_iter().enumerate() {
            let stride = self.layout.stride(i);
            let rows = self.planes[i][(y * stride + x) * size - self.first[i]..].chunks_mut(stride);
            for (row, samples) in rows.zip(samples.chunks_exact(size)) {
                for (v, &s) in row.iter_mut().zip(samples) {
                    *v = s as u8;
                }
            }
        }
    }

    fn inter(
        &mut self,
        mb: &Mb,
        slice: &Slice,
        motion: &MotionRows<'_>,
        at: usize,
        place: [usize; 2],
    ) {
        let mut part = |x: usize, y: usize, w: usize, h: usize| {
            self.predict::<false>(slice, motion, at, place, [x, y, w, h]);
        };
        match mb.split {
            Split::Whole => self.predict::<true>(slice, motion, at, place, [0, 0, 4, 4]),
            Split::Rows => {
                part(0, 0, 4, 2);
                part(0, 2, 4, 2);
            }
            Split::Columns => {
                part(0, 0, 2, 4);
                part(2, 0, 2, 4);
            }
            Split::Quarters => {
                for (i, split) in mb.quarters.into_iter().enumerate() {
                    let (x, y) = (i % 2 * 2, i / 2 * 2);
                    match split {
                        Split::Whole => part(x, y, 2, 2),
                        Split::Rows => {
                            part(x, y, 2, 1);
                            part(x, y + 1, 2, 1);
                        }
                        Split::Columns => {
                            part(x, y, 1, 2);
                            part(x + 1, y, 1, 2);
                        }
                        Split::Quarters => {
                            for j in 0..4 {
                                part(x + j % 2, y + j / 2, 1, 1);
                            }
                        }
                    }
                }
            }
        }
    }

    // A stationary macroblock can use the reference planes directly.
    // There is no interpolation window to extend, even at the border.
    fn stationary(
        &mut self,
        [x, y]: [usize; 2],
        first: &[&[u8]; 3],
        second: Option<&[&[u8]; 3]>,
        scale: Option<Scale>,
    ) {
        let mut plane = |i: usize, size: usize| {
            let stride = self.layout.stride(i);
            let at = (y * stride + x) * size;
            let a = &first[i][at..];
            let dst = &mut self.planes[i][at - self.first[i]..];
            let copy = |dst: &mut [u8], n: usize| {
                for j in 0..n {
                    dst[j * stride..][..n].copy_from_slice(&a[j * stride..][..n]);
                }
            };
            if size == 16 {
                copy(dst, 16)
            } else {
                copy(dst, 8)
            }
            if let Some(b) = second {
                let b = &b[i][at..];
                if let Some(s) = scale {
                    self.kernels.combine(
                        dst,
                        stride,
                        b,
                        stride,
                        [size, size],
                        s.weights,
                        s.offset,
                        s.shift,
                    );
                } else {
                    self.kernels.average(dst, stride, b, stride, [size, size]);
                }
            }
        };
        plane(0, 16);
        plane(1, 8);
        plane(2, 8);
    }

    // `part` is in 4×4 blocks.
    fn predict<const WHOLE: bool>(
        &mut self,
        slice: &Slice,
        motion: &MotionRows<'_>,
        at: usize,
        place: [usize; 2],
        part: [usize; 4],
    ) {
        let [bx, by, w, h] = if WHOLE { [0, 0, 4, 4] } else { part };
        let at = at - motion.first;
        let quarter = bx / 2 + by / 2 * 2;
        let indices = [0, 1].map(|l| usize::try_from(motion.references[at][l][quarter]).ok());
        let position = [place[0] * 16 + 4 * bx, place[1] * 16 + 4 * by];
        let entries = [0, 1].map(|list: usize| {
            let index = indices[list]?;
            let entry = slice.lists[list].get(index)?;
            self.outcome.missing |= entry.missing;
            let slot = usize::from(slice.slots[list][index & 31]);
            if let Some(used) = self.outcome.used.get_mut(slot) {
                *used = true;
            }
            let mv = motion.vectors[list][at][4 * by + bx];
            let origin: [i32; 2] =
                std::array::from_fn(|i| (position[i] * 4) as i32 + i32::from(mv[i]));
            Some((self.sources.get(slot)?, origin))
        });
        let (first, second) = match entries {
            [Some(a), b] => (a, b),
            [None, Some(b)] => (b, None),
            [None, None] => return,
        };
        // Implicit weights depend only on the two reference pictures.
        let scale = slice.scale(0, indices);
        let here = position.map(|v| (4 * v) as i32);
        if WHOLE
            && first.1 == here
            && second.is_none_or(|s| s.1 == here)
            && !matches!(slice.weighting, Weighting::Explicit { .. })
        {
            return self.stationary(place, first.0, second.map(|s| s.0), scale);
        }
        let part = Partition {
            position,
            size: [4 * w, 4 * h],
            first,
            second,
        };
        self.plane::<false>(&part, 0, scale);
        for component in 1..3 {
            let weights = if matches!(slice.weighting, Weighting::Explicit { .. }) {
                slice.scale(component, indices)
            } else {
                scale
            };
            self.plane::<true>(&part, component, weights);
        }
    }

    #[inline(always)]
    fn plane<const CHROMA: bool>(
        &mut self,
        part: &Partition<'_>,
        component: usize,
        weights: Option<Scale>,
    ) {
        let Partition {
            position,
            size: [w, h],
            first,
            second,
        } = *part;
        let shift = usize::from(CHROMA);
        let stride = self.layout.stride(component);
        let size = [w >> shift, h >> shift];
        let start = (position[1] >> shift) * stride + (position[0] >> shift);
        let start = start - self.first[component];
        let dst = &mut self.planes[component][start..];
        let predict = |(picture, origin): Source<'_>, dst: &mut [u8], dst_stride: usize| {
            let reference = Reference {
                data: picture[component],
                stride,
                size: [
                    (self.layout.width * 16) >> shift,
                    (self.layout.height * 16) >> shift,
                ],
            };
            // The same origin is in quarters of luma and eighths of chroma.
            let units = 2 + shift as u32;
            let position = origin.map(|v| v >> units);
            let phase = origin.map(|v| (v & ((1 << units) - 1)) as u8);
            if !CHROMA {
                let position = position.map(|v| v - 2);
                reference.window(position, [WINDOW, size[1] + 5], |src, stride| {
                    self.kernels.luma(dst, dst_stride, src, stride, size, phase);
                });
            } else {
                reference.window(position, [size[0] + 1, size[1] + 1], |src, stride| {
                    self.kernels
                        .chroma(dst, dst_stride, src, stride, size, phase);
                });
            }
        };
        predict(first, dst, stride);
        if let Some(second) = second {
            predict(second, &mut self.second, 16);
            if let Some(Scale {
                weights,
                offset,
                shift,
            }) = weights
            {
                self.kernels
                    .combine(dst, stride, &self.second, 16, size, weights, offset, shift);
            } else {
                self.kernels.average(dst, stride, &self.second, 16, size);
            }
        } else if let Some(s) = weights {
            self.kernels
                .scale(dst, stride, size, s.weights[0], s.offset, s.shift);
        }
    }

    fn luma_residual(&mut self, mb: &Mb, blocks: &[Coefficients], x: usize, y: usize) {
        if mb.coded & 0xffff == 0 {
            return;
        }
        let stride = self.layout.stride(0);
        let start = 16 * (y * stride + x) - self.first[0];
        let mut blocks = blocks;
        let step = if mb.transform_8x8 { 4 } else { 1 };
        for &at in RASTER.iter().step_by(step) {
            if mb.coded >> at & 1 != 0 {
                let at = usize::from(at);
                let dst = &mut self.planes[0][start + at / 4 * 4 * stride + at % 4 * 4..];
                blocks = add(
                    self.kernels,
                    dst,
                    stride,
                    blocks,
                    step,
                    mb.ac >> at & 1 != 0,
                );
            }
        }
    }

    fn chroma_residual(&mut self, mb: &Mb, blocks: &[Coefficients], x: usize, y: usize) {
        if mb.coded >> 16 == 0 {
            return;
        }
        let luma = if mb.dc_grid {
            1
        } else {
            (mb.coded & 0xffff).count_ones() as usize
        };
        let mut blocks = &blocks[luma..];
        for i in 0..8 {
            if mb.coded >> (16 + i) & 1 != 0 {
                let component = 1 + i / 4;
                let stride = self.layout.stride(component);
                let start = 8 * (y * stride + x) + i % 4 / 2 * 4 * stride + i % 2 * 4;
                let start = start - self.first[component];
                let dst = &mut self.planes[component][start..];
                let ac = mb.ac >> (16 + i) & 1 != 0;
                blocks = add(self.kernels, dst, stride, blocks, 1, ac);
            }
        }
    }

    fn intra_luma(&mut self, mb: &Mb, blocks: &[Coefficients], x: usize, y: usize, top: &[u8]) {
        let stride = self.layout.stride(0);
        let start = 16 * (y * stride + x) - self.first[0];
        if mb.kind == Kind::Intra16 {
            let edges = Edges::<16>::new(self.planes[0], stride, start, mb.available, top, 16 * x);
            let dst = &mut self.planes[0][start..];
            let adjust = |p| (i16::from(p) + mb.flat[0]).clamp(0, 255) as u8;
            match mb.luma_mode {
                0 => {
                    let top = edges.top.map(adjust);
                    fill::<16>(dst, stride, |x, _| top[x]);
                }
                1 => fill::<16>(dst, stride, |_, y| adjust(edges.left[y])),
                2 => {
                    let dc = adjust(edges.dc());
                    fill::<16>(dst, stride, |_, _| dc);
                }
                _ => edges.plane(dst, stride, 5, 6),
            }
            if mb.dc_grid {
                for (by, dc) in blocks[0].as_chunks::<4>().0.iter().enumerate() {
                    for row in 4 * by..4 * by + 4 {
                        let line = &mut dst[row * stride..][..16];
                        for (x, v) in line.iter_mut().enumerate() {
                            *v = (i16::from(*v) + dc[x / 4]).clamp(0, 255) as u8;
                        }
                    }
                }
                return;
            }
            return self.luma_residual(mb, blocks, x, y);
        }
        let mut blocks = blocks;
        let eight = mb.kind == Kind::Intra8;
        let step = if eight { 4 } else { 1 };
        for (i, &at) in RASTER.iter().enumerate().step_by(step) {
            let at = usize::from(at);
            let (bx, by) = (at % 4, at / 4);
            let start = start + 4 * (by * stride + bx);
            // Inside the macroblock everything to the left and above exists.
            let has = |bit| mb.available & bit != 0;
            let corner = match (bx, by) {
                (0, 0) => has(TOP_LEFT),
                (0, _) => has(LEFT),
                (_, 0) => has(TOP),
                _ => true,
            };
            let mut available = (u8::from(bx > 0 || has(LEFT)) * LEFT)
                | (u8::from(by > 0 || has(TOP)) * TOP)
                | (u8::from(corner) * TOP_LEFT);
            // Blocks behind the current one in coding order do not count.
            let right = if by == 0 {
                let last = if eight { bx == 2 } else { bx == 3 };
                mb.available & if last { TOP_RIGHT } else { TOP } != 0
            } else if eight {
                i == 8
            } else {
                !matches!(i, 3 | 5 | 7 | 11 | 13 | 15)
            };
            if right {
                available |= TOP_RIGHT;
            }
            let plane = &mut *self.planes[0];
            let above = (by == 0).then_some((top, 16 * x + 4 * bx));
            if eight {
                predict_8x8(plane, stride, start, available, mb.modes[at], above);
            } else {
                predict_4x4(plane, stride, start, available, mb.modes[at], above);
            }
            if mb.coded >> at & 1 != 0 {
                let ac = mb.ac >> at & 1 != 0;
                let dst = &mut self.planes[0][start..];
                blocks = add(self.kernels, dst, stride, blocks, step, ac);
            }
        }
    }

    fn intra_chroma(&mut self, mb: &Mb, x: usize, y: usize, lines: &[Vec<u8>; 3]) {
        for (component, top) in lines.iter().enumerate().skip(1) {
            let stride = self.layout.stride(component);
            let start = 8 * (y * stride + x) - self.first[component];
            let plane = &mut *self.planes[component];
            let edges = Edges::<8>::new(plane, stride, start, mb.available, top, 8 * x);
            let dst = &mut plane[start..];
            let adjust = |p| (i16::from(p) + mb.flat[component]).clamp(0, 255) as u8;
            match mb.chroma_mode {
                0 => {
                    let dc = edges.chroma_dc().map(adjust);
                    fill::<8>(dst, stride, |x, y| dc[x / 4 + y / 4 * 2]);
                }
                1 => fill::<8>(dst, stride, |_, y| adjust(edges.left[y])),
                2 => {
                    let top = edges.top.map(adjust);
                    fill::<8>(dst, stride, |x, _| top[x]);
                }
                _ => edges.plane(dst, stride, 34, 6),
            }
        }
    }
}

// Add the first block, which has `step` parts, and return the others.
#[inline]
fn add<'a>(
    kernels: &BlockFns,
    dst: &mut [u8],
    stride: usize,
    blocks: &'a [Coefficients],
    step: usize,
    ac: bool,
) -> &'a [Coefficients] {
    let (block, rest) = blocks.split_at(step);
    if !ac {
        kernels.add_flat(dst, stride, if step == 4 { 8 } else { 4 }, block[0][0]);
    } else if let Ok(block) = <&[i16; 64]>::try_from(block.as_flattened()) {
        kernels.add_8x8(dst, stride, block);
    } else {
        kernels.add_4x4(dst, stride, &block[0]);
    }
    rest
}

#[inline(always)]
fn fill<const N: usize>(dst: &mut [u8], stride: usize, sample: impl Fn(usize, usize) -> u8) {
    for y in 0..N {
        let row: &mut [u8; N] = dst[y * stride..].first_chunk_mut().unwrap();
        for (x, v) in row.iter_mut().enumerate() {
            *v = sample(x, y);
        }
    }
}

// Neighbours of a 16×16 or 8×8 block. Missing ones are 128, which valid
// streams never notice.
struct Edges<const N: usize> {
    top: [u8; N],
    left: [u8; N],
    corner: u8,
    available: u8,
}

impl<const N: usize> Edges<N> {
    fn new(plane: &[u8], stride: usize, start: usize, available: u8, top: &[u8], x: usize) -> Self {
        let mut edges = Self {
            top: [128; N],
            left: [128; N],
            corner: 128,
            available,
        };
        if available & TOP != 0 {
            edges.top.copy_from_slice(&top[x..][..N]);
        }
        if available & LEFT != 0 {
            for (y, v) in edges.left.iter_mut().enumerate() {
                *v = plane[start + y * stride - 1];
            }
        }
        if available & TOP_LEFT != 0 {
            edges.corner = top[x - 1];
        }
        edges
    }

    fn dc(&self) -> u8 {
        let sum = |edge: &[u8]| edge.iter().map(|&v| u32::from(v)).sum::<u32>();
        let n = N as u32;
        let mean = match (self.available & LEFT != 0, self.available & TOP != 0) {
            (true, true) => (sum(&self.left) + sum(&self.top) + n) / (2 * n),
            (true, false) => (sum(&self.left) + n / 2) / n,
            (false, true) => (sum(&self.top) + n / 2) / n,
            (false, false) => 128,
        };
        mean as u8
    }

    // Clause 8.3.4.1. Each quarter has its own rule.
    fn chroma_dc(&self) -> [u8; 4] {
        std::array::from_fn(|i| {
            let (x, y) = (i % 2 * 4, i / 2 * 4);
            let sum = |edge: &[u8]| edge.iter().map(|&v| u32::from(v)).sum::<u32>();
            let left = (self.available & LEFT != 0).then(|| sum(&self.left[y..y + 4]));
            let top = (self.available & TOP != 0).then(|| sum(&self.top[x..x + 4]));
            let mean = match (left, top) {
                (Some(a), Some(b)) if x == y => (a + b + 4) >> 3,
                (_, Some(b)) if x > y => (b + 2) >> 2,
                (Some(a), _) => (a + 2) >> 2,
                (None, Some(b)) => (b + 2) >> 2,
                (None, None) => 128,
            };
            mean as u8
        })
    }

    fn plane(&self, dst: &mut [u8], stride: usize, factor: i32, shift: u32) {
        let half = N / 2;
        let slope = |edge: &[u8; N]| {
            let before = |i: usize| match (half - 1).checked_sub(i) {
                Some(i) => edge[i],
                None => self.corner,
            };
            let sum: i32 = (1..=half)
                .map(|i| i as i32 * (i32::from(edge[half - 1 + i]) - i32::from(before(i))))
                .sum();
            (factor * sum + 32) >> shift
        };
        let (b, c) = (slope(&self.top), slope(&self.left));
        let base = 16 * (i32::from(self.left[N - 1]) + i32::from(self.top[N - 1]));
        let centre = half as i32 - 1;
        fill::<N>(dst, stride, |x, y| {
            let v = base + b * (x as i32 - centre) + c * (y as i32 - centre) + 16;
            (v >> 5).clamp(0, 255) as u8
        });
    }
}

#[inline(always)]
fn mean2(a: u8, b: u8) -> u8 {
    ((u16::from(a) + u16::from(b) + 1) >> 1) as u8
}

#[inline(always)]
fn mean3(a: u8, b: u8, c: u8) -> u8 {
    ((u16::from(a) + 2 * u16::from(b) + u16::from(c) + 2) >> 2) as u8
}

// Directional modes of both block sizes (clauses 8.3.1.2 and 8.3.2.2). `edge`
// runs from the lowest left sample over the corner at N to the last one at
// the top right, 2N samples behind the corner.
#[inline(always)]
fn directional<const N: usize>(dst: &mut [u8], stride: usize, mode: u8, edge: &[u8; 32]) {
    let e = |i: usize| edge[i & 31];
    let smooth = |i: usize| mean3(e(i - 1), e(i), e(i + 1));
    let top = N + 1;
    let left = N - 1;
    match mode {
        0 => fill::<N>(dst, stride, |x, _| e(top + x)),
        1 => fill::<N>(dst, stride, |_, y| e(left - y)),
        3 => fill::<N>(dst, stride, |x, y| {
            let i = top + x + y;
            if x + y == 2 * N - 2 {
                mean3(e(i), e(i + 1), e(i + 1))
            } else {
                smooth(i + 1)
            }
        }),
        4 => fill::<N>(dst, stride, |x, y| smooth(N + x - y)),
        5 => fill::<N>(dst, stride, |x, y| {
            // Two rows down are one column to the left.
            if 2 * x >= y {
                let i = N + x - y / 2;
                if y % 2 == 0 {
                    mean2(e(i), e(i + 1))
                } else {
                    smooth(i)
                }
            } else if 2 * x + 1 == y {
                smooth(N)
            } else {
                smooth(N + 1 + 2 * x - y)
            }
        }),
        6 => fill::<N>(dst, stride, |x, y| {
            if 2 * y >= x {
                let i = N + x / 2 - y;
                if x % 2 == 0 {
                    mean2(e(i), e(i - 1))
                } else {
                    smooth(i)
                }
            } else if 2 * y + 1 == x {
                smooth(N)
            } else {
                smooth(N + x - 2 * y - 1)
            }
        }),
        7 => fill::<N>(dst, stride, |x, y| {
            let i = top + x + y / 2;
            if y % 2 == 0 {
                mean2(e(i), e(i + 1))
            } else {
                smooth(i + 1)
            }
        }),
        _ => fill::<N>(dst, stride, |x, y| {
            let z = x + 2 * y;
            let last = e(0);
            match z {
                _ if z > 2 * N - 3 => last,
                _ if z == 2 * N - 3 => mean3(e(1), last, last),
                _ => {
                    let i = left - (y + x / 2);
                    if z % 2 == 0 {
                        mean2(e(i), e(i - 1))
                    } else {
                        smooth(i - 1)
                    }
                }
            }
        }),
    }
}

// Samples around a block of N in the order that `directional` expects.
#[inline(always)]
fn collect<const N: usize>(
    plane: &[u8],
    stride: usize,
    start: usize,
    available: u8,
    above: Option<(&[u8], usize)>,
) -> [u8; 32] {
    let (top, x) = above.unwrap_or_else(|| (plane, start - stride));
    let mut edge = [128; 32];
    if available & LEFT != 0 {
        for y in 0..N {
            edge[N - 1 - y] = plane[start + y * stride - 1];
        }
    }
    if available & TOP_LEFT != 0 {
        edge[N] = top[x - 1];
    }
    if available & TOP != 0 {
        let n = if available & TOP_RIGHT != 0 { 2 * N } else { N };
        edge[N + 1..][..n].copy_from_slice(&top[x..][..n]);
        let last = edge[2 * N];
        edge[N + 1 + n..][..2 * N - n].fill(last);
    }
    edge
}

// DC of the N samples at the left and top of `edge`.
fn edge_dc<const N: usize>(edge: &[u8; 32], available: u8) -> u8 {
    Edges::<N> {
        left: std::array::from_fn(|i| edge[i]),
        top: std::array::from_fn(|i| edge[N + 1 + i]),
        corner: 0,
        available,
    }
    .dc()
}

fn predict_4x4(
    plane: &mut [u8],
    stride: usize,
    start: usize,
    available: u8,
    mode: u8,
    above: Option<(&[u8], usize)>,
) {
    let edge = collect::<4>(plane, stride, start, available, above);
    let dst = &mut plane[start..];
    if mode == 2 {
        let dc = edge_dc::<4>(&edge, available);
        fill::<4>(dst, stride, |_, _| dc);
    } else {
        directional::<4>(dst, stride, mode, &edge);
    }
}

// The neighbours of 8×8 blocks are smoothed first (clause 8.3.2.2.1).
fn predict_8x8(
    plane: &mut [u8],
    stride: usize,
    start: usize,
    available: u8,
    mode: u8,
    above: Option<(&[u8], usize)>,
) {
    let raw = collect::<8>(plane, stride, start, available, above);
    let mut edge = raw;
    let [left, top, corner] = [LEFT, TOP, TOP_LEFT].map(|bit| available & bit != 0);
    if left {
        edge[0] = mean3(raw[1], raw[0], raw[0]);
        for i in 1..7 {
            edge[i] = mean3(raw[i - 1], raw[i], raw[i + 1]);
        }
        edge[7] = mean3(raw[6], raw[7], if corner { raw[8] } else { raw[7] });
    }
    if corner {
        let side = |known: bool, i: usize| if known { raw[i] } else { raw[8] };
        edge[8] = mean3(side(left, 7), raw[8], side(top, 9));
    }
    if top {
        edge[9] = mean3(if corner { raw[8] } else { raw[9] }, raw[9], raw[10]);
        for i in 10..24 {
            edge[i] = mean3(raw[i - 1], raw[i], raw[i + 1]);
        }
        edge[24] = mean3(raw[23], raw[24], raw[24]);
    }
    let dst = &mut plane[start..];
    if mode == 2 {
        let dc = edge_dc::<8>(&edge, available);
        fill::<8>(dst, stride, |_, _| dc);
    } else {
        directional::<8>(dst, stride, mode, &edge);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_extend_each_border_without_using_padding() {
        let data: Vec<_> = (0..19 * 15 + 16).map(|i| (i * 17) as u8).collect();
        let reference = Reference {
            data: &data,
            stride: 19,
            size: [16, 16],
        };
        for [w, h] in [[21, 21], [21, 9], [9, 9], [3, 5]] {
            for x in [-8192, -21, -1, 0, 6, 15, 16, 8192] {
                for y in [-8192, -1, 0, 7, 15, 16, 8192] {
                    reference.window([x, y], [w, h], |pixels, stride| {
                        for j in 0..h {
                            for i in 0..w {
                                let sx = (x + i as i32).clamp(0, 15) as usize;
                                let sy = (y + j as i32).clamp(0, 15) as usize;
                                assert_eq!(pixels[j * stride + i], data[sy * 19 + sx]);
                            }
                        }
                    });
                }
            }
        }
    }

    #[test]
    fn dc_grid_matches_sixteen_separate_blocks() {
        let layout = Layout {
            width: 2,
            height: 2,
        };
        let stride = layout.stride(0);
        let grid: [i16; 16] = std::array::from_fn(|i| (i as i16 - 8) * 3400);
        let mut separate = [[0; 16]; 16];
        for (&i, block) in RASTER.iter().zip(&mut separate) {
            block[0] = grid[usize::from(i)];
        }
        for mode in 0..4 {
            let plane = |packed: bool| {
                let mut y: Vec<_> = (0..stride * 32)
                    .map(|i| (i * 37 + i / stride) as u8)
                    .collect();
                let top = y[stride * 15..stride * 16].to_vec();
                let mut target = Target {
                    sources: &[],
                    planes: [&mut y, &mut [], &mut []],
                    first: [0; 3],
                    layout,
                    kernels: BlockFns::detect(),
                    outcome: &mut Outcome::default(),
                    second: [0; 256],
                };
                let mb = Mb {
                    kind: Kind::Intra16,
                    available: TOP | LEFT | TOP_LEFT,
                    luma_mode: mode,
                    coded: if packed { 0 } else { 65535 },
                    dc_grid: packed,
                    ..Mb::default()
                };
                let dc = [grid.map(|v| v.wrapping_add(32) >> 6)];
                target.intra_luma(&mb, if packed { &dc } else { &separate }, 1, 1, &top);
                y
            };
            assert_eq!(plane(true), plane(false));
        }
    }
}

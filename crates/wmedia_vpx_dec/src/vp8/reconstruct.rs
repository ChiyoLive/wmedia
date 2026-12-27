//! Samples of macroblocks (RFC 6386, sections 14, 15 and 18).
use super::{
    header::Header,
    intra,
    modes::{Mb, Mode, Vector},
    tokens::Coefficients,
};
use crate::picture::{Layout, Reference};
use wmedia_dsp::vp8::{AROUND, BEFORE, Edge, Limits, Vp8Fns};

/// The last line of the row above before the loop filter, for each plane.
/// Four more samples follow it. In the first row there is a fixed value.
#[derive(Default)]
pub(crate) struct Above {
    lines: [Vec<u8>; 3],
}

impl Above {
    pub fn new(layout: Layout) -> Self {
        let line = |i: usize| vec![127; (layout.width >> usize::from(i > 0)) + 4];
        Self {
            lines: [0, 1, 2].map(line),
        }
    }
}

/// The current row of macroblocks.
pub(crate) struct Target<'a> {
    pub planes: [&'a mut [u8]; 3],
    /// Position of the first sample of the row in them.
    pub start: [usize; 3],
    pub layout: Layout,
    pub kernels: &'static Vp8Fns,
    pub header: &'a Header,
    pub row: usize,
    /// The last, the golden and the alternate picture.
    pub references: [[&'a [u8]; 3]; 3],
}

// Room for a window of 16×16 samples and what the filters read around it.
const ROW: usize = 32;
const WINDOW: usize = (16 + AROUND) * ROW;

impl Target<'_> {
    fn stride(&self, plane: usize) -> usize {
        self.layout.stride(plane)
    }

    fn at(&mut self, plane: usize, x: usize) -> &mut [u8] {
        let size = if plane == 0 { 16 } else { 8 };
        &mut self.planes[plane][self.start[plane] + x * size..]
    }

    pub fn macroblock(
        &mut self,
        mb: &Mb,
        x: usize,
        above: &Above,
        coefficients: &mut Coefficients,
    ) {
        if mb.reference == 0 {
            self.intra(mb.chroma, x, above);
            if mb.mode == Mode::Blocks {
                self.blocks(mb, x, above, coefficients);
            } else {
                self.intra_plane::<16>(0, mb.mode, x, above);
            }
        } else {
            self.inter(mb, x);
        }
        if mb.skip {
            return;
        }
        if mb.mode != Mode::Blocks {
            if mb.mode != Mode::Split {
                let dc = self.kernels.walsh(&coefficients.blocks[24]);
                for (block, dc) in coefficients.blocks.iter_mut().zip(dc) {
                    block[0] = dc;
                }
            }
            for row in 0..4 {
                for column in [0, 2] {
                    self.residual(coefficients, 4 * row + column, 0, x, [column, row]);
                }
            }
        }
        for plane in [1, 2] {
            for row in 0..2 {
                self.residual(coefficients, 12 + 4 * plane + 2 * row, plane, x, [0, row]);
            }
        }
    }

    // Add two blocks side by side.
    fn residual(
        &mut self,
        coefficients: &Coefficients,
        first: usize,
        plane: usize,
        x: usize,
        [column, row]: [usize; 2],
    ) {
        let blocks: &[[i16; 16]; 2] = coefficients.blocks[first..].first_chunk().unwrap();
        if coefficients.rich >> first & 3 == 0 && blocks[0][0] == 0 && blocks[1][0] == 0 {
            return;
        }
        let (kernels, stride) = (self.kernels, self.stride(plane));
        let dst = &mut self.at(plane, x)[4 * (row * stride + column)..];
        kernels.add_pair(dst, stride, blocks.as_flattened().try_into().unwrap());
    }

    fn intra(&mut self, mode: Mode, x: usize, above: &Above) {
        self.intra_plane::<8>(1, mode, x, above);
        self.intra_plane::<8>(2, mode, x, above);
    }

    fn intra_plane<const N: usize>(&mut self, plane: usize, mode: Mode, x: usize, above: &Above) {
        let (row, stride) = (self.row, self.stride(plane));
        let line = &above.lines[plane];
        let corner = corner(line, x * N, row);
        let edge = line[x * N..].first_chunk::<N>().unwrap();
        let start = self.start[plane] + x * N;
        let samples = &mut self.planes[plane];
        let left: [u8; N] = std::array::from_fn(|y| match x {
            0 => 129,
            _ => samples[start + y * stride - 1],
        });
        let has = [row > 0, x > 0];
        intra::predict(
            &mut samples[start..],
            stride,
            mode,
            edge,
            &left,
            corner,
            has,
        );
    }

    // Every block needs the samples of those before it.
    fn blocks(&mut self, mb: &Mb, x: usize, above: &Above, coefficients: &Coefficients) {
        const ROW: usize = 32;
        // The macroblock with one row above, one sample to the left and four
        // to the right.
        let mut work = [0u8; 17 * ROW];
        let stride = self.stride(0);
        let line = &above.lines[0];
        work[0] = corner(line, x * 16, self.row);
        work[1..21].copy_from_slice(&line[x * 16..][..20]);
        let start = self.start[0] + x * 16;
        for (y, row) in work.as_chunks_mut::<ROW>().0[1..].iter_mut().enumerate() {
            row[0] = match x {
                0 => 129,
                _ => self.planes[0][start + y * stride - 1],
            };
            // All lower blocks use the samples of the row above, too.
            if y % 4 == 3 {
                row[17..21].copy_from_slice(&line[x * 16 + 16..][..4]);
            }
        }
        for (i, &mode) in mb.blocks.iter().enumerate() {
            let at = i / 4 * 4 * ROW + i % 4 * 4;
            let mut edge = [0; 13];
            for y in 0..4 {
                edge[3 - y] = work[at + (y + 1) * ROW];
            }
            edge[4..].copy_from_slice(&work[at..][..9]);
            for (y, row) in intra::block(mode, &edge).iter().enumerate() {
                work[at + (y + 1) * ROW + 1..][..4].copy_from_slice(row);
            }
            let block = &coefficients.blocks[i];
            if !mb.skip && (coefficients.rich >> i & 1 != 0 || block[0] != 0) {
                self.kernels.add(&mut work[at + ROW + 1..], ROW, block);
            }
        }
        let rows = self.planes[0][start..].chunks_mut(stride);
        for (row, work) in rows.zip(&work.as_chunks::<ROW>().0[1..]) {
            row[..16].copy_from_slice(&work[1..17]);
        }
    }

    fn inter(&mut self, mb: &Mb, x: usize) {
        let mask = if self.header.full_sample { !7 } else { !0 };
        if mb.mode != Mode::Split {
            self.part(mb, 0, x, [0, 0], 16, mb.vector);
            // Halved and rounded away from zero.
            let half = |v: i16| {
                let v = i32::from(v);
                (((v + if v < 0 { -1 } else { 1 }) / 2) & mask) as i16
            };
            let vector = Vector {
                y: half(mb.vector.y),
                x: half(mb.vector.x),
            };
            self.part(mb, 1, x, [0, 0], 8, vector);
            self.part(mb, 2, x, [0, 0], 8, vector);
            return;
        }
        if mb.small {
            for (i, &vector) in mb.vectors.iter().enumerate() {
                self.part(mb, 0, x, [i % 4 * 4, i / 4 * 4], 4, vector);
            }
        } else {
            for i in [0, 2, 8, 10] {
                self.part(mb, 0, x, [i % 4 * 4, i / 4 * 4], 8, mb.vectors[i]);
            }
        }
        for i in 0..4 {
            let first = i / 2 * 8 + i % 2 * 2;
            let four = [0, 1, 4, 5].map(|k| mb.vectors[first + k]);
            // The average, rounded away from zero.
            let average = |sum: i32| {
                let sum = sum + if sum < 0 { -4 } else { 4 };
                ((sum / 8) & mask) as i16
            };
            let vector = Vector {
                y: average(four.iter().map(|v| i32::from(v.y)).sum()),
                x: average(four.iter().map(|v| i32::from(v.x)).sum()),
            };
            for plane in [1, 2] {
                self.part(mb, plane, x, [i % 2 * 4, i / 2 * 4], 4, vector);
            }
        }
    }

    // Predict a square part of a plane.
    fn part(
        &mut self,
        mb: &Mb,
        plane: usize,
        x: usize,
        offset: [usize; 2],
        size: usize,
        vector: Vector,
    ) {
        let shift = usize::from(plane > 0);
        let (kernels, stride) = (self.kernels, self.stride(plane));
        let reference = Reference {
            data: self.references[usize::from(mb.reference - 1)][plane],
            stride,
            size: [self.layout.width >> shift, self.layout.height >> shift],
        };
        let place = [
            ((16 * x) >> shift) + offset[0],
            ((16 * self.row) >> shift) + offset[1],
        ];
        let bilinear = self.header.bilinear;
        let dst = &mut self.at(plane, x)[offset[1] * stride + offset[0]..];
        let before = BEFORE as i32;
        let first = [
            place[0] as i32 + i32::from(vector.x >> 3) - before,
            place[1] as i32 + i32::from(vector.y >> 3) - before,
        ];
        let phase = [(vector.x & 7) as u8, (vector.y & 7) as u8];
        let window = [size + AROUND; 2];
        reference.window::<WINDOW, ROW, _>(first, window, |src, from| match bilinear {
            true => kernels.bilinear(dst, stride, src, from, [size, size], phase),
            false => kernels.six_tap(dst, stride, src, from, [size, size], phase),
        });
    }

    /// Keep the last line for the next row.
    pub fn save(&self, above: &mut Above) {
        for (i, line) in above.lines.iter_mut().enumerate() {
            let (size, width) = match i {
                0 => (16, self.layout.width),
                _ => (8, self.layout.width / 2),
            };
            let start = self.start[i] + (size - 1) * self.stride(i);
            line[..width].copy_from_slice(&self.planes[i][start..][..width]);
            let last = line[width - 1];
            line[width..].fill(last);
        }
    }

    /// Filter the edges of a macroblock. `inner` is set if it has edges
    /// inside.
    pub fn filter(&mut self, x: usize, [outer, block]: [Limits; 2], inner: bool) {
        let kernels = self.kernels;
        if self.header.simple_filter {
            let (start, stride) = (self.start[0] + 16 * x, self.stride(0));
            let plane = &mut *self.planes[0];
            if x > 0 {
                kernels.simple(&mut plane[start - 2..], stride, Edge::Vertical, outer);
            }
            if inner {
                for i in [4, 8, 12] {
                    kernels.simple(&mut plane[start + i - 2..], stride, Edge::Vertical, block);
                }
            }
            if self.row > 0 {
                let above = &mut plane[start - 2 * stride..];
                kernels.simple(above, stride, Edge::Horizontal, outer);
            }
            if inner {
                for i in [4, 8, 12] {
                    let above = &mut plane[start + (i - 2) * stride..];
                    kernels.simple(above, stride, Edge::Horizontal, block);
                }
            }
            return;
        }
        let first = [
            self.start[0] + 16 * x,
            self.start[1] + 8 * x,
            self.start[2] + 8 * x,
        ];
        let strides = [self.stride(0), self.stride(1)];
        let mut edge = |edge, at: usize, limits| {
            let wide = at == 0;
            let back = |stride: usize| match edge {
                Edge::Vertical => (1, 4),
                Edge::Horizontal => (stride, 4 * stride),
            };
            let (step, before) = back(strides[0]);
            let luma = &mut self.planes[0][first[0] + at * step - before..];
            kernels.luma(luma, strides[0], edge, wide, limits);
            if !at.is_multiple_of(8) {
                return;
            }
            let (step, before) = back(strides[1]);
            let [_, cb, cr] = &mut self.planes;
            let chroma = [
                &mut cb[first[1] + at / 2 * step - before..],
                &mut cr[first[2] + at / 2 * step - before..],
            ];
            kernels.chroma(chroma, strides[1], edge, wide, limits);
        };
        if x > 0 {
            edge(Edge::Vertical, 0, outer);
        }
        if inner {
            for at in [4, 8, 12] {
                edge(Edge::Vertical, at, block);
            }
        }
        if self.row > 0 {
            edge(Edge::Horizontal, 0, outer);
        }
        if inner {
            for at in [4, 8, 12] {
                edge(Edge::Horizontal, at, block);
            }
        }
    }
}

// The sample above and to the left.
fn corner(line: &[u8], x: usize, row: usize) -> u8 {
    match (x, row) {
        (_, 0) => 127,
        (0, _) => 129,
        _ => line[x - 1],
    }
}

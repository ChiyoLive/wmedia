//! Samples of blocks: prediction and residuals.
use super::Sample;
use super::parse::{Block, EIGHT, Frame, KINDS, POSITION_BITS, SIZES, Symbols, Vector};
use crate::picture::Reference;
use wmedia_dsp::vp9::{AROUND, BEFORE, Coefficient, FILTERS, Intra, Vp9Fns};

/// A picture that blocks are predicted from.
#[derive(Clone, Copy)]
pub(super) struct Source<'a, S> {
    pub planes: [Reference<'a, S>; 3],
    pub scale: Option<Scale>,
}

/// How the size of a reference differs from that of the picture, horizontally
/// and vertically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Scale {
    // Times 2¹⁴.
    factors: [i64; 2],
    // Distance of the samples in sixteenths.
    steps: [i32; 2],
}

impl Scale {
    /// None if the sizes are the same.
    pub fn new(size: [u32; 2], reference: [u32; 2]) -> Option<Self> {
        let factors = [0, 1].map(|i| (i64::from(reference[i]) << 14) / i64::from(size[i]));
        (size != reference).then(|| Self {
            factors,
            steps: factors.map(|f| ((16 * f) >> 14) as i32),
        })
    }

    fn apply(&self, axis: usize, v: i32) -> i32 {
        ((i64::from(v) * self.factors[axis]) >> 14) as i32
    }
}

/// The current row of superblocks.
pub(super) struct Target<'a, 'b, S: Sample> {
    pub planes: [&'a mut [S]; 3],
    /// Position of the first sample of the row in them.
    pub start: [usize; 3],
    pub strides: [usize; 3],
    pub kernels: &'static Vp9Fns<S>,
    pub frame: &'a Frame,
    /// The last lines of the row above before the loop filter.
    pub above: &'b [Vec<S>; 3],
    pub sources: [Option<Source<'a, S>>; 3],
    /// Zero between two blocks.
    pub coefficients: &'a mut [S::Coefficient; 1024],
}

// Room for the source of a block with what the filters read around it, and
// with twice the size.
const ROW: usize = 80;
const WINDOW: usize = (64 + AROUND) * ROW;
const SCALED_ROW: usize = 144;
const SCALED_WINDOW: usize = (128 + AROUND) * SCALED_ROW;

impl<S: Sample> Target<'_, '_, S> {
    /// Reconstruct all blocks of a column of tiles.
    pub fn blocks(&mut self, symbols: &Symbols) {
        let mut counts = symbols.counts.iter();
        let mut coefficients = &symbols.coefficients[..];
        let mut next = || usize::from(*counts.next().unwrap_or(&0));
        for block in &symbols.blocks {
            if block.is_inter() {
                self.inter(block);
            }
            if block.is_inter() && block.skip {
                continue;
            }
            for plane in 0..3 {
                self.plane(block, plane, symbols.start, &mut next, &mut coefficients);
            }
        }
    }

    // Intra prediction and residuals of a plane.
    fn plane(
        &mut self,
        block: &Block,
        plane: usize,
        tile: usize,
        next: &mut impl FnMut() -> usize,
        coefficients: &mut &[u32],
    ) {
        let chroma = usize::from(plane > 0);
        let scale = 2 - chroma;
        let size = usize::from(block.transforms[chroma]);
        let [w, h] = SIZES[usize::from(block.size)].map(usize::from);
        let (row, column) = (usize::from(block.row), usize::from(block.column));
        let [columns, rows] = self.frame.size;
        let visible = [w.min(columns - column), h.min(rows - row)].map(|n| n * scale);
        let stride = self.strides[plane];
        let start = self.start[plane] + 4 * scale * ((row & 7) * stride + column);
        for y in (0..visible[1]).step_by(1 << size) {
            for x in (0..visible[0]).step_by(1 << size) {
                let at = start + 4 * (y * stride + x);
                let mut kind = 0;
                if !block.is_inter() {
                    let mode = match plane {
                        0 if block.size < EIGHT => block.modes[2 * y + x],
                        0 => block.modes[0],
                        _ => block.chroma_mode,
                    };
                    let has = [
                        y > 0 || row > 0,
                        x > 0 || column > tile,
                        x + (1 << size) < w * scale,
                    ];
                    let place = [column * scale + x, row * scale + y].map(|v| 4 * v);
                    self.intra(plane, size, mode, at, place, has);
                    if plane == 0 && size < 3 {
                        kind = usize::from(KINDS[usize::from(mode)]);
                    }
                }
                if !block.skip {
                    let count = next();
                    self.residual(plane, size, kind, at, count, coefficients);
                }
            }
        }
    }

    #[inline]
    fn residual(
        &mut self,
        plane: usize,
        size: usize,
        kind: usize,
        at: usize,
        count: usize,
        coefficients: &mut &[u32],
    ) {
        if count == 0 {
            return;
        }
        let shift = size + 2;
        // Bits of the rows and columns with coefficients.
        let mut places = 0;
        let (entries, rest) = coefficients.split_at(count.min(coefficients.len()));
        for &entry in entries {
            let position = entry as usize & ((1 << POSITION_BITS) - 1);
            places |= position >> shift | position & ((1 << shift) - 1);
            self.coefficients[position] = Coefficient::from_i32(entry as i32 >> POSITION_BITS);
        }
        *coefficients = rest;
        let extent = (places + 1).next_power_of_two();
        let block = &mut self.coefficients[..1 << (2 * shift)];
        let (dst, stride) = (&mut self.planes[plane][at..], self.strides[plane]);
        match self.frame.lossless {
            true => self.kernels.walsh(block, dst, stride),
            false => self.kernels.inverse(size, kind, block, extent, dst, stride),
        }
    }

    // `at` is the position in the slice and `place` that in the picture.
    // `has` tells about the samples above, to the left and above to the right.
    fn intra(
        &mut self,
        plane: usize,
        size: usize,
        mode: u8,
        at: usize,
        place: [usize; 2],
        has: [bool; 3],
    ) {
        const MODES: [Intra; 10] = [
            Intra::Dc,
            Intra::Vertical,
            Intra::Horizontal,
            Intra::D45,
            Intra::D135,
            Intra::D117,
            Intra::D153,
            Intra::D207,
            Intra::D63,
            Intra::TrueMotion,
        ];
        let kind = match (MODES[usize::from(mode)], has) {
            (Intra::Dc, [true, true, _]) => Intra::Dc,
            (Intra::Dc, [true, false, _]) => Intra::DcAbove,
            (Intra::Dc, [false, true, _]) => Intra::DcLeft,
            (Intra::Dc, [false, false, _]) => Intra::Gray,
            (kind, _) => kind,
        };
        let n = 4 << size;
        let stride = self.strides[plane];
        let samples = &mut self.planes[plane];
        // Samples before the edge of the picture. The others repeat them.
        let ends = self.frame.size.map(|v| (8 * v) >> usize::from(plane > 0));
        let gray = S::GRAY.to_i32();
        let (above_none, left_none) = (S::from_i32(gray - 1), S::from_i32(gray + 1));
        let mut left = [left_none; 32];
        if has[1] {
            let count = n.min(ends[1] - place[1]);
            for (y, v) in left[..count].iter_mut().enumerate() {
                *v = samples[at + y * stride - 1];
            }
            let last = left[count - 1];
            left[count..].fill(last);
        }
        let mut above = [above_none; 65];
        if has[0] {
            let [x, y] = place;
            let line = match y % (64 >> usize::from(plane > 0)) {
                0 => &self.above[plane][..],
                _ => &samples[at - stride - x..at - stride - x + ends[0]],
            };
            let wanted = if n == 4 && has[2] { 8 } else { n };
            let count = wanted.min(ends[0] - x);
            above[1..=count].copy_from_slice(&line[x..x + count]);
            let last = above[count];
            above[count + 1..=2 * n].fill(last);
            above[0] = if has[1] { line[x - 1] } else { left_none };
        }
        self.kernels
            .intra(size, kind, &mut samples[at..], stride, &above, &left);
    }

    fn inter(&mut self, block: &Block) {
        let [w, h] = SIZES[usize::from(block.size)].map(|n| 8 * usize::from(n));
        let count = 1 + usize::from(block.references[1] > 0);
        for i in 0..count {
            let reference = usize::from(block.references[i] - 1);
            for plane in 0..3 {
                let shift = usize::from(plane > 0);
                let size = [w >> shift, h >> shift];
                if block.size >= EIGHT {
                    self.predict(
                        block,
                        reference,
                        plane,
                        [0, 0],
                        size,
                        block.vectors[0][i],
                        i,
                    );
                } else if plane == 0 {
                    for (k, vectors) in block.vectors.iter().enumerate() {
                        let offset = [k % 2 * 4, k / 2 * 4];
                        self.predict(block, reference, plane, offset, [4, 4], vectors[i], i);
                    }
                } else {
                    // The average, rounded away from zero.
                    let average = |v: fn(&Vector) -> i16| {
                        let sum: i32 = block.vectors.iter().map(|p| i32::from(v(&p[i]))).sum();
                        ((sum + if sum < 0 { -2 } else { 2 }) / 4) as i16
                    };
                    let vector = Vector {
                        y: average(|v| v.y),
                        x: average(|v| v.x),
                    };
                    self.predict(block, reference, plane, [0, 0], size, vector, i);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn predict(
        &mut self,
        block: &Block,
        reference: usize,
        plane: usize,
        offset: [usize; 2],
        size: [usize; 2],
        vector: Vector,
        second: usize,
    ) {
        let shift = usize::from(plane > 0);
        let stride = self.strides[plane];
        let row = usize::from(block.row & 7);
        let place = [usize::from(block.column), row].map(|v| (8 * v) >> shift);
        let [x, y] = [place[0] + offset[0], place[1] + offset[1]];
        let dst = &mut self.planes[plane][self.start[plane] + y * stride + x..];
        // Rows below the picture are not needed.
        let below = (8 * (self.frame.size[1] - usize::from(block.row))) >> shift;
        let size = [size[0], size[1].min(below - offset[1])];
        let average = second > 0;
        let Some(source) = &self.sources[reference] else {
            for row in dst.chunks_mut(stride).take(size[1]) {
                row[..size[0]].fill(S::GRAY);
            }
            return;
        };
        let taps = &FILTERS[usize::from(block.filter & 3)];
        let kernels = self.kernels;
        let vector = [vector.x, vector.y].map(|v| i32::from(v) << (1 - shift));
        let block_place = [block.column, block.row].map(|v| (8 * i32::from(v)) >> shift);
        let from = &source.planes[plane];
        let Some(scale) = &source.scale else {
            let at = [0, 1]
                .map(|i| block_place[i] + offset[i] as i32 + (vector[i] >> 4) - BEFORE as i32);
            let phase = vector.map(|v| (v & 15) as u8);
            let around = size.map(|n| n + AROUND);
            from.window::<WINDOW, ROW, _>(at, around, |src, src_stride| {
                kernels.predict(dst, stride, src, src_stride, size, taps, phase, average);
            });
            return;
        };
        let whole = SIZES[usize::from(block.size)].map(|n| (8 * i32::from(n)) >> shift);
        let mut at = [0; 2];
        let mut phase = [0; 2];
        let mut around = [0; 2];
        for i in 0..2 {
            // Vectors end where only repeated samples are used.
            let before = block_place[i] * 16;
            let picture = ((8 * self.frame.size[i] as i32) >> shift) * 16;
            let after = picture - before - 16 * whole[i];
            let reach = 16 * (whole[i] + 4);
            let v = vector[i].clamp(-before - reach, after + reach - 16);
            // The fraction comes from the position of the block in luma.
            let luma = 8 * i32::from([block.column, block.row][i]) + offset[i] as i32;
            let v = scale.apply(i, v) + (scale.apply(i, luma * 16) & 15);
            at[i] = scale.apply(i, block_place[i] + offset[i] as i32) + (v >> 4) - BEFORE as i32;
            phase[i] = (v & 15) as u8;
            around[i] =
                ((size[i] as i32 - 1) * scale.steps[i] + (v & 15)) as usize / 16 + 1 + AROUND;
        }
        let step = scale.steps.map(|s| s as u8);
        from.window::<SCALED_WINDOW, SCALED_ROW, _>(at, around, |src, src_stride| {
            kernels.predict_scaled(
                dst, stride, src, src_stride, size, taps, phase, step, average,
            );
        });
    }
}

use super::{Block, luma_qpel};
use wmedia_core::Plane;

/// Read-only sample extent. Stride padding is never part of the picture.
/// Supply coded dimensions for a reconstructed reference and the visible
/// dimensions of the current macroblock for a search source.
#[derive(Clone, Copy)]
pub struct Plane8<'a> {
    pub(super) data: &'a [u8],
    pub(super) stride: usize,
    pub(super) width: usize,
    pub(super) height: usize,
}

impl<'a> Plane8<'a> {
    /// Validate even a short final row without requiring an external border.
    #[inline]
    pub fn new(plane: Plane<'a>, width: usize, height: usize) -> Option<Self> {
        let used = height
            .checked_sub(1)?
            .checked_mul(plane.stride)?
            .checked_add(width)?;
        if width == 0 || width > plane.stride || used > plane.data.len() {
            return None;
        }
        Some(Self {
            data: &plane.data[..used],
            stride: plane.stride,
            width,
            height,
        })
    }

    // The integer footprint must fit. Taps outside the extent replicate edges.
    #[inline]
    pub(super) fn window(
        self,
        [x, y]: [usize; 2],
        shift: usize,
        w: usize,
        h: usize,
    ) -> Option<Window<'a>> {
        let (col, row) = (x >> shift, y >> shift);
        if col > self.width.checked_sub(w)? || row > self.height.checked_sub(h)? {
            return None;
        }
        let mask = (1 << shift) - 1;
        Some(Window {
            plane: self,
            col,
            row,
            dx: (x & mask) as u8,
            dy: (y & mask) as u8,
        })
    }
}

/// Which luma samples contribute to a candidate's absolute difference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sampling {
    /// Every visible pixel.
    Full,
    /// Even rows, every other column, alternating the first column between rows.
    Staggered,
}

pub(super) type Pixels8 = [[u8; 8]; 8];
#[derive(Clone, Copy)]
pub(super) struct Window<'a> {
    pub(super) plane: Plane8<'a>,
    pub(super) col: usize,
    pub(super) row: usize,
    pub(super) dx: u8,
    pub(super) dy: u8,
}

impl Window<'_> {
    #[inline]
    pub(super) fn integer(&self) -> bool {
        self.dx | self.dy == 0
    }

    #[inline]
    pub(super) fn offset(&self, x: usize, y: usize) -> usize {
        (self.row + y) * self.plane.stride + self.col + x
    }

    #[inline]
    pub(super) fn integer_block(&self) -> Block {
        std::array::from_fn(|i| i32::from(self.plane.data[self.offset(i % 4, i / 4)]))
    }

    #[inline]
    pub(super) fn integer8(&self) -> Pixels8 {
        std::array::from_fn(|j| *self.plane.data[self.offset(0, j)..].first_chunk().unwrap())
    }

    #[inline]
    pub(super) fn tiled8(self, predict: fn(Window<'_>) -> Block) -> Pixels8 {
        let mut rows = [[0; 8]; 8];
        for i in 0..4 {
            let (x, y) = (i % 2 * 4, i / 2 * 4);
            let tile = Window {
                col: self.col + x,
                row: self.row + y,
                ..self
            };
            let block = predict(tile);
            for (j, row) in block.as_chunks::<4>().0.iter().enumerate() {
                rows[y + j][x..x + 4].copy_from_slice(&row.map(|v| v as u8));
            }
        }
        rows
    }

    // Select the edge path once for the entire candidate, never per tap.
    #[inline]
    pub(super) fn interior(&self, w: usize, h: usize) -> bool {
        self.col >= 2
            && self.row >= 2
            && self.plane.width - self.col >= w + 3
            && self.plane.height - self.row >= h + 3
    }

    #[inline]
    pub(super) fn luma<const EDGE: bool>(&self, x: usize, y: usize) -> i32 {
        let (col, row) = (self.col + x, self.row + y);
        let p = self.plane;
        luma_qpel(self.dx, self.dy, |i, j| {
            let (a, b) = if EDGE {
                (
                    col.saturating_add_signed(i as isize).min(p.width - 1),
                    row.saturating_add_signed(j as isize).min(p.height - 1),
                )
            } else {
                (
                    col.wrapping_add_signed(i as isize),
                    row.wrapping_add_signed(j as isize),
                )
            };
            p.data[b * p.stride + a]
        })
    }
}

/// One raster-order macroblock of 8-bit luma.
pub type Luma16 = [[u8; 16]; 16];

/// One 4:2:0 chroma macroblock in raster order.
pub type Chroma8 = [[u8; 8]; 8];

/// Quantizer for 4×4 coefficients. The three multipliers select even/even,
/// mixed parity and odd/odd frequencies. Rounding uses a one-third bias.
#[derive(Clone, Copy)]
pub struct Quant4 {
    pub(super) mul: [i16; 3],
    pub(super) shift: u32,
}

impl Quant4 {
    /// Accept nonnegative factors and the range of shifts for 8-bit QP 0..51.
    pub fn new(mul: [i16; 3], shift: u32) -> Option<Self> {
        (mul.iter().all(|&v| v >= 0) && (15..=23).contains(&shift)).then_some(Self { mul, shift })
    }
}

//! Which edges the loop filter works on.
use super::parse::{Block, Frame, SIZES};
use wmedia_dsp::vp9::{Edge, Limits, Sample, Vp9Fns};

/// Edges of one plane in a superblock. Each bit stands for eight samples of
/// an edge. The first index is the width of the filter.
#[derive(Clone, Copy, Default)]
struct Plane {
    /// Vertical edges by column, with a bit for each row.
    vertical: [[u8; 8]; 3],
    /// Horizontal edges by row, with a bit for each column.
    horizontal: [[u8; 8]; 3],
    /// Edges in the middle of eight samples, as above.
    vertical_inner: [u8; 8],
    horizontal_inner: [u8; 8],
    /// By row and column.
    levels: [[u8; 8]; 8],
}

/// Edges of a superblock.
#[derive(Clone, Copy, Default)]
pub(super) struct Masks {
    // Luma and chroma.
    planes: [Plane; 2],
}

/// Strengths of the filter for a picture.
pub(super) struct Strengths {
    // By segment, reference and whether there is motion.
    levels: [[[u8; 2]; 4]; 8],
    limits: [Limits; 64],
}

impl Strengths {
    pub fn new(frame: &Frame) -> Self {
        let filter = &frame.header.loop_filter;
        let segments = &frame.header.segmentation;
        let picture = i32::from(filter.level);
        let scale = 1 << (picture >> 5);
        let levels = std::array::from_fn(|segment| {
            let base = match segments.features[segment][1].filter(|_| segments.enabled) {
                Some(v) if segments.absolute => i32::from(v),
                Some(v) => picture + i32::from(v),
                None => picture,
            };
            let base = base.clamp(0, 63);
            std::array::from_fn(|reference| {
                [0, 1].map(|mode| {
                    if !filter.deltas {
                        return base as u8;
                    }
                    let mut level = base + i32::from(filter.references[reference]) * scale;
                    if reference > 0 {
                        level += i32::from(filter.modes[mode]) * scale;
                    }
                    level.clamp(0, 63) as u8
                })
            })
        });
        let limits = std::array::from_fn(|level| {
            let level = level as u8;
            let sharpness = filter.sharpness;
            let shift = u8::from(sharpness > 0) + u8::from(sharpness > 4);
            let mut interior = level >> shift;
            if sharpness > 0 {
                interior = interior.min(9 - sharpness);
            }
            let interior = interior.max(1);
            Limits {
                edge: 2 * (level + 2) + interior,
                interior,
                variance: level >> 4,
            }
        });
        Self { levels, limits }
    }
}

// Bits from the first one on.
fn bits(first: usize, count: usize) -> u8 {
    (((1u32 << count) - 1) << first) as u8
}

impl Masks {
    /// Add the edges of a block.
    pub fn add(&mut self, block: &Block, frame: &Frame, strengths: &Strengths) {
        let reference = usize::from(block.references[0]);
        let levels = &strengths.levels[usize::from(block.segment)][reference];
        let level = levels[usize::from(!block.is_zero)];
        if level == 0 {
            return;
        }
        let position = [block.column, block.row].map(usize::from);
        let size = SIZES[usize::from(block.size)].map(usize::from);
        let inside = !(block.skip && block.is_inter());
        // Chroma has the settings of the block at every other row and column.
        for (chroma, plane) in self.planes.iter_mut().enumerate() {
            let first = position.map(|p| (p & 7).div_ceil(1 << chroma));
            let end = [0, 1].map(|axis| {
                let end = (position[axis] + size[axis]).min(frame.size[axis]);
                (end - (position[axis] & !7)).div_ceil(1 << chroma)
            });
            if first[0] >= end[0] || first[1] >= end[1] {
                continue;
            }
            let columns = bits(first[0], end[0] - first[0]);
            let rows = bits(first[1], end[1] - first[1]);
            for row in &mut plane.levels[first[1]..end[1]] {
                row[first[0]..end[0]].fill(level);
            }
            let transform = usize::from(block.transforms[chroma]);
            let step = (1 << transform) / 2;
            for (axis, (edges, along)) in [
                (&mut plane.vertical, rows),
                (&mut plane.horizontal, columns),
            ]
            .into_iter()
            .enumerate()
            {
                for at in (first[axis]..end[axis]).step_by(step.max(1)) {
                    // There is no neighbor outside the picture.
                    let place = (position[axis] & !7) + (at << chroma);
                    if place == 0 || (at > first[axis] && !inside) {
                        continue;
                    }
                    let last = chroma == 1 && place + 1 == frame.size[axis];
                    let width = match transform {
                        0 if at % 4 > 0 => 0,
                        2 | 3 if !last => 2,
                        _ => 1,
                    };
                    edges[width][at] |= along;
                }
            }
            if transform == 0 && inside {
                // Chroma has none where the picture ends with four samples.
                let last = |axis: usize| {
                    let place = (position[axis] & !7) + ((end[axis] - 1) << chroma);
                    chroma == 1 && place + 1 == frame.size[axis]
                };
                let columns = match last(0) {
                    true => columns & !(1 << (end[0] - 1)),
                    false => columns,
                };
                let range = first[0]..end[0];
                for (at, inner) in range.clone().zip(&mut plane.vertical_inner[range]) {
                    if columns >> at & 1 != 0 {
                        *inner |= rows;
                    }
                }
                let range = first[1]..end[1] - usize::from(last(1));
                for inner in &mut plane.horizontal_inner[range] {
                    *inner |= columns;
                }
            }
        }
    }

    /// Filter a superblock. The slices begin eight rows before it, or with it
    /// in the first row.
    pub fn apply<S: Sample>(
        &self,
        kernels: &Vp9Fns<S>,
        strengths: &Strengths,
        planes: &mut [&mut [S]; 3],
        strides: [usize; 3],
        starts: [usize; 3],
    ) {
        for i in 0..3 {
            let plane = &self.planes[usize::from(i > 0)];
            let (s, stride, start) = (&mut *planes[i], strides[i], starts[i]);
            for at in 0..8 {
                for (width, edges) in [4, 8, 16].into_iter().zip(&plane.vertical) {
                    runs(edges[at], |first, count| {
                        let limits = limits(count, |k| plane.levels[first + k][at], strengths);
                        let place = start + 8 * (first * stride + at) - width.max(8) / 2;
                        let limits = &limits[..count];
                        kernels.filter(&mut s[place..], stride, Edge::Vertical, width, limits);
                    });
                }
                runs(plane.vertical_inner[at], |first, count| {
                    let limits = limits(count, |k| plane.levels[first + k][at], strengths);
                    let place = start + 8 * (first * stride + at);
                    let limits = &limits[..count];
                    kernels.filter(&mut s[place..], stride, Edge::Vertical, 4, limits);
                });
            }
            for at in 0..8 {
                for (width, edges) in [4, 8, 16].into_iter().zip(&plane.horizontal) {
                    runs(edges[at], |first, count| {
                        let limits = limits(count, |k| plane.levels[at][first + k], strengths);
                        let place = start + 8 * (at * stride + first) - width.max(8) / 2 * stride;
                        let limits = &limits[..count];
                        kernels.filter(&mut s[place..], stride, Edge::Horizontal, width, limits);
                    });
                }
                runs(plane.horizontal_inner[at], |first, count| {
                    let limits = limits(count, |k| plane.levels[at][first + k], strengths);
                    let place = start + 8 * (at * stride + first);
                    let limits = &limits[..count];
                    kernels.filter(&mut s[place..], stride, Edge::Horizontal, 4, limits);
                });
            }
        }
    }
}

// Call `f` with the first bit and the length of each run of ones.
#[inline(always)]
fn runs(mut bits: u8, mut f: impl FnMut(usize, usize)) {
    while bits != 0 {
        let first = bits.trailing_zeros();
        let count = (bits >> first).trailing_ones();
        f(first as usize, count as usize);
        bits &= !(((1u32 << count) - 1) << first) as u8;
    }
}

#[inline(always)]
fn limits(count: usize, level: impl Fn(usize) -> u8, strengths: &Strengths) -> [Limits; 8] {
    std::array::from_fn(|k| match k < count {
        true => strengths.limits[usize::from(level(k) & 63)],
        false => Limits::default(),
    })
}

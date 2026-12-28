//! Hierarchical motion hints. One quarter-resolution source serves both B
//! lists. A forward and reverse sweep share displacement over 32×32 regions,
//! then each 16×16 block can follow a different object. All final decisions
//! use the reconstructed reference at full resolution.

use super::{
    Picture, Plane,
    motion::{Mv, STRIP},
};

pub(super) const REACH: usize = 96;
const RANGE: u32 = REACH as u32 / 4;
const STILL: u32 = 12;

#[derive(Default)]
struct Level {
    data: Vec<u8>,
    width: usize,
    height: usize,
}

impl Level {
    fn reduce(&mut self, input: Plane<'_>, width: usize, height: usize) {
        self.width = width / 4;
        self.height = height / 4;
        self.data.resize(self.width * self.height, 0);
        // Only complete 4×4 cells are used. Move the last search patch
        // inward rather than reading through the end of a cropped row.
        for (i, row) in self.data.chunks_exact_mut(self.width).enumerate() {
            let line = |dy| {
                let start = (4 * i + dy) * input.stride;
                input.data[start..][..4 * self.width].as_chunks::<4>().0
            };
            let (a, b, c, d) = (line(0), line(1), line(2), line(3));
            let sum = |p: [u8; 4]| p.into_iter().map(u16::from).sum::<u16>();
            for (x, dst) in row.iter_mut().enumerate() {
                *dst = ((sum(a[x]) + sum(b[x]) + sum(c[x]) + sum(d[x]) + 8) >> 4) as u8;
            }
        }
    }

    fn patch<const N: usize>(&self, x: usize, y: usize) -> Patch<N> {
        let x = x.min(self.width - N);
        let y = y.min(self.height - N);
        let pixels =
            std::array::from_fn(|j| *self.data[(y + j) * self.width + x..].first_chunk().unwrap());
        Patch { x, y, pixels }
    }
}

struct Patch<const N: usize> {
    x: usize,
    y: usize,
    pixels: [[u8; N]; N],
}

impl<const N: usize> Patch<N> {
    #[inline]
    fn cost(&self, other: &Level, top: usize, mv: Mv) -> u32 {
        let x = self.x.wrapping_add_signed(mv.0 as isize);
        let y = (self.y + top).wrapping_add_signed(mv.1 as isize);
        if x > other.width - N || y > other.height - N {
            return u32::MAX / 2;
        }
        // Even the entire 8×8 difference fits in 16 bits.
        let mut lanes = [0u16; N];
        for (i, row) in self.pixels.iter().enumerate() {
            let a = other.data[(y + i) * other.width + x..]
                .first_chunk::<N>()
                .unwrap();
            for j in 0..N {
                lanes[j] += u16::from(row[j].abs_diff(a[j]));
            }
        }
        u32::from(lanes.into_iter().sum::<u16>())
    }
}

// Vectors within the search are measured in quarter-resolution pixels.
// Convert to H.264 quarter samples only when publishing a full field.
#[derive(Clone, Copy, Default)]
struct Match {
    mv: Mv,
    cost: u32,
}

impl Match {
    #[inline]
    fn probe(&mut self, mv: Mv, cost: &impl Fn(Mv) -> u32) {
        if mv != self.mv {
            let cost = cost(mv);
            if cost < self.cost {
                *self = Self { mv, cost };
            }
        }
    }

    #[inline]
    fn diamond(&mut self, step: i32, cost: &impl Fn(Mv) -> u32) {
        let Mv(x, y) = self.mv;
        for mv in [
            Mv(x - step, y),
            Mv(x + step, y),
            Mv(x, y - step),
            Mv(x, y + step),
        ] {
            self.probe(mv, cost);
        }
    }
}

#[derive(Default)]
pub(super) struct Pyramid {
    source: Level,
    reference: Level,
    regions: Vec<Match>,
}

impl Pyramid {
    pub(super) fn load(&mut self, input: Plane<'_>, current: &Picture) {
        if current.y.width >= 32 && current.y.height >= 32 {
            self.source.reduce(input, current.y.width, current.y.height);
        }
    }

    pub(super) fn estimate(
        &mut self,
        reference: &Picture,
        hints: &[Mv],
        dst: &mut Vec<Mv>,
        regions_only: bool,
    ) {
        dst.clear();
        let r = &reference.y;
        if r.width < 32 || r.height < 32 {
            return;
        }
        // Align the reference grid with the visible origin even when
        // the linked band above contributes a partial group of four rows.
        let skip = r.origin % 4;
        let top = r.origin / 4;
        self.reference.reduce(
            Plane {
                data: &r.pixels.data[skip * r.stride..],
                stride: r.stride,
            },
            r.stride,
            r.rows - skip,
        );
        let cols = r.stride / 16;
        let count = reference.motion.len();
        let stride = cols.div_ceil(2);
        let cells = stride * (count / cols).div_ceil(2);
        // Regional hints are only the start of a full resolution search.
        // Skip polishing sub-pixel luma differences on the coarse grid.
        let limit = if regions_only { STILL * 8 } else { STILL * 4 };
        self.regions.clear();
        self.regions.resize(cells, Match::default());
        let seed = |i: usize| {
            let Mv(x, y) =
                reference.motion[i].map_or_else(|| hints[i % cols * 16 / STRIP], |m| m[0]);
            Mv((x + 8) >> 4, (y + 8) >> 4)
        };
        for reverse in [false, true] {
            let delta = if reverse { 1isize } else { -1 };
            for k in 0..cells {
                let i = if reverse { cells - 1 - k } else { k };
                let (x, y) = (i % stride, i / stride);
                let patch = self.source.patch::<8>(x * 8, y * 8);
                let cost = |v: Mv| {
                    let (a, b) = (v.0.unsigned_abs(), v.1.unsigned_abs());
                    if a.max(b) > RANGE {
                        return u32::MAX;
                    }
                    let penalty = if a + b == 0 {
                        0
                    } else {
                        2 * (1 + (a + b).ilog2())
                    };
                    patch.cost(&self.reference, top, v) + penalty
                };
                let old = self.regions[i];
                let mut best = if reverse {
                    old
                } else {
                    Match {
                        mv: Mv::default(),
                        cost: cost(Mv::default()),
                    }
                };
                if best.cost > limit {
                    let previous = i.wrapping_add_signed(delta);
                    let above = i.wrapping_add_signed(delta * stride as isize);
                    let at = |j: usize| self.regions.get(j).map_or(Mv::default(), |m| m.mv);
                    // Carry the last raster prediction even across a row
                    // boundary. It can recover a pan at the leading edge.
                    // Each hint must still win at the current location.
                    let starts = [
                        at(previous),
                        at(above),
                        at(above.wrapping_add_signed(-delta)),
                        seed(y * 2 * cols + x * 2),
                    ];
                    for (k, &v) in starts.iter().enumerate() {
                        if v != Mv::default() && !starts[..k].contains(&v) {
                            best.probe(v, &cost);
                        }
                    }
                    if !reverse || best.mv != old.mv {
                        let steps = if reverse {
                            &[2, 1][..]
                        } else {
                            &[8, 4, 2, 1, 1][..]
                        };
                        for &step in steps {
                            if best.cost <= limit {
                                break;
                            }
                            best.diamond(step, &cost);
                        }
                    }
                }
                self.regions[i] = best;
            }
        }
        dst.reserve(count);
        for i in 0..count {
            let (x, y) = (i % cols, i / cols);
            let j = y / 2 * stride + x / 2;
            let region = self.regions[j];
            let mut mv = region.mv;
            if !regions_only && region.cost > limit {
                let patch = self.source.patch::<4>(x * 4, y * 4);
                let cost =
                    |v: Mv| patch.cost(&self.reference, top, v) + 4 * u32::from(v != region.mv);
                let mut best = Match { mv, cost: cost(mv) };
                if best.cost > STILL {
                    let at = |j: usize| self.regions.get(j).map_or(Mv::default(), |m| m.mv);
                    let side = if x % 2 == 0 { j.wrapping_sub(1) } else { j + 1 };
                    let vertical = if y % 2 == 0 {
                        j.wrapping_sub(stride)
                    } else {
                        j + stride
                    };
                    for v in [Mv::default(), at(side), at(vertical), seed(i)] {
                        best.probe(v, &cost);
                    }
                    if best.cost > STILL {
                        best.diamond(1, &cost);
                    }
                }
                mv = best.mv;
            }
            dst.push(Mv(mv.0 * 16, mv.1 * 16));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmedia_core::Video;
    use wmedia_dsp::h264::DspFns;

    #[test]
    fn opposing_translations_survive_cropping_and_recycled_grids() {
        let size = Video {
            width: 130.try_into().unwrap(),
            height: 66.try_into().unwrap(),
        };
        let mut picture = Picture::new(size, DspFns::portable());
        picture.y.set_margins([6, 10]);
        // Two objects pass each other. A strip-wide translation would put
        // the wrong vector on one side. Use a different input stride and
        // omit the trailing padding on the final row.
        let mut v = 45u32;
        for pixel in &mut picture.y.pixels.data {
            v = v.wrapping_mul(1664525).wrapping_add(1013904223);
            *pixel = (v >> 24) as u8;
        }
        let mut source = vec![0; 65 * 151 + 130];
        for y in 0..66 {
            for x in 0..130 {
                let rx = if x < 64 { x + 32 } else { x - 32 };
                source[y * 151 + x] = picture.y.pixels[y * picture.y.stride + rx];
            }
        }
        let plane = Plane {
            data: &source,
            stride: 151,
        };
        let mut work = Pyramid::default();
        let mut field = Vec::new();
        for _ in 0..2 {
            work.load(plane, &picture);
            work.estimate(&picture, &picture.hints, &mut field, false);
            assert_eq!(field.len(), 45);
            for row in field.as_chunks::<9>().0 {
                assert_eq!(row[..4], [Mv(128, 0); 4]);
                assert_eq!(row[4..8], [Mv(-128, 0); 4]);
            }
            let small = Picture::new(
                Video {
                    width: size.width,
                    height: 18.try_into().unwrap(),
                },
                DspFns::portable(),
            );
            work.load(plane, &small);
            work.estimate(&small, &small.hints, &mut field, true);
            assert!(field.is_empty());
        }
    }
}

//! Motion vector prediction and direct modes (clause 8.4.1) for frames.
use crate::{
    macroblock::{Edge, Near, Split, Vector, slot},
    picture::MotionRows,
    slice::{Distance, NO_SLOT, Slice},
};
use wmedia_h264::Error;

type Candidates = [(i8, Vector); 3];

/// One motion predictor per list for a whole macroblock. Only three of the
/// surrounding blocks participate, so no scratch field is needed.
#[derive(Clone, Copy)]
pub(crate) struct Position {
    pub at: usize,
    pub width: usize,
    pub beside: [bool; 4],
}

impl Position {
    #[inline]
    fn neighbours(self, motion: &MotionRows<'_>, list: usize) -> Candidates {
        let Self { at, width, beside } = self;
        let read = |mb: usize, block: usize, quarter: usize| {
            let i = mb - motion.first;
            let reference = motion.references[i][list][quarter];
            let vector = if reference >= 0 {
                motion.vectors[list][i][block]
            } else {
                [0; 2]
            };
            (reference, vector)
        };
        let missing = (UNAVAILABLE, [0; 2]);
        let a = if beside[0] {
            read(at - 1, 3, 1)
        } else {
            missing
        };
        let b = if beside[1] {
            read(at - width, 12, 2)
        } else {
            missing
        };
        let c = if beside[2] {
            read(at + 1 - width, 12, 2)
        } else if beside[3] {
            read(at - width - 1, 15, 3)
        } else {
            missing
        };
        [a, b, c]
    }

    #[inline]
    pub fn predict(self, motion: &MotionRows<'_>, list: usize, index: i8, skip: bool) -> Vector {
        let near = self.neighbours(motion, list);
        if skip
            && near[..2]
                .iter()
                .any(|&(r, v)| r == UNAVAILABLE || (r == 0 && v == [0; 2]))
        {
            [0; 2]
        } else {
            median(near, index)
        }
    }
}

/// Median prediction (clause 8.4.1.3).
#[inline]
fn median(near: Candidates, reference: i8) -> Vector {
    let [a, b, c] = near;
    // A single matching reference takes precedence over the median.
    let mask = u8::from(a.0 == reference)
        | (u8::from(b.0 == reference) << 1)
        | (u8::from(c.0 == reference) << 2);
    match mask {
        1 => return a.1,
        2 => return b.1,
        4 => return c.1,
        _ => {}
    }
    if b.0 == UNAVAILABLE && c.0 == UNAVAILABLE && a.0 != UNAVAILABLE {
        return a.1;
    }
    std::array::from_fn(|i| {
        let (a, b, c) = (a.1[i], b.1[i], c.1[i]);
        a.max(b).min(a.min(b).max(c))
    })
}

// One row above the macroblock and one column on either side. Rows have six
// entries, and the one at the top right is the only neighbour on that side.
const ROW: usize = 6;
const SIZE: usize = 5 * ROW;

// Not decoded yet, or outside the slice.
const UNAVAILABLE: i8 = -2;

#[inline(always)]
fn place(x: usize, y: usize) -> usize {
    (y + 1) * ROW + x + 1
}

#[derive(Clone, Copy, Default)]
struct List {
    // Zero for neighbours without a reference. Those of blocks that are not
    // decoded yet are old.
    vectors: [Vector; SIZE],
    references: [i8; SIZE],
    differences: [[u8; 2]; SIZE],
    // By quarter, with one row and column of neighbours.
    larger: [bool; 9],
}

#[derive(Default)]
pub(crate) struct Direct {
    vectors: [[Vector; 16]; 2],
    references: [[i8; 4]; 2],
}

/// Memory of [Field]. Keeping it saves clearing it for every macroblock.
#[derive(Default)]
pub(crate) struct Lists {
    lists: [List; 2],
    pub direct: Direct,
}

/// Motion of the current macroblock and of the blocks around it.
pub(crate) struct Field<'a> {
    slice: &'a Slice,
    lists: &'a mut [List; 2],
    direct: &'a mut Direct,
}

impl<'a> Field<'a> {
    /// `beside` tells whether the macroblocks to the left, above, above right
    /// and above left belong to the slice.
    pub fn new(
        slice: &'a Slice,
        memory: &'a mut Lists,
        motion: &MotionRows<'_>,
        near: &Near,
        position: Position,
    ) -> Self {
        let Position { at, width, beside } = position;
        let Lists { lists, direct } = memory;
        for list in lists.iter_mut().take(slice.active_lists) {
            list.references = [UNAVAILABLE; SIZE];
            list.vectors[..ROW].fill([0; 2]);
            for row in 1..5 {
                list.vectors[row * ROW] = [0; 2];
            }
            if slice.cabac {
                list.differences = [[0; 2]; SIZE];
                list.larger = [false; 9];
            }
        }
        let mut copy = |mb: usize, blocks: &[(usize, usize)]| {
            for (list, into) in lists.iter_mut().enumerate().take(slice.active_lists) {
                let mb = mb - motion.first;
                let references = &motion.references[mb][list];
                let vectors = &motion.vectors[list][mb];
                for &(from, to) in blocks {
                    let reference = references[from % 4 / 2 + from / 8 * 2];
                    into.references[to] = reference;
                    if reference >= 0 {
                        into.vectors[to] = vectors[from];
                    }
                }
            }
        };
        if beside[0] {
            copy(at - 1, &[(3, 6), (7, 12), (11, 18), (15, 24)]);
        }
        if beside[1] {
            copy(at - width, &[(12, 1), (13, 2), (14, 3), (15, 4)]);
        }
        if beside[2] {
            copy(at + 1 - width, &[(12, 5)]);
        }
        if beside[3] {
            copy(at - 1 - width, &[(15, 0)]);
        }
        if slice.cabac {
            for (list, into) in lists.iter_mut().enumerate().take(slice.active_lists) {
                if let Some(left) = near.left {
                    for y in 0..4 {
                        into.differences[place(0, y) - 1] = left.differences[list][y];
                    }
                    into.larger[3] = left.larger[list][0];
                    into.larger[6] = left.larger[list][1];
                }
                if let Some(top) = near.top {
                    into.differences[1..5].copy_from_slice(&top.differences[list]);
                    into.larger[1..3].copy_from_slice(&top.larger[list]);
                }
            }
        }
        Self {
            slice,
            lists,
            direct,
        }
    }

    /// Set the motion of a part, given in 4×4 blocks. A negative index means
    /// that the part does not use the list.
    #[inline]
    pub fn fill(&mut self, list: usize, part: [usize; 4], reference: i8, vector: Vector) {
        let [x, y, w, h] = part;
        let list = &mut self.lists[list];
        for y in y..y + h {
            let at = place(x, y);
            list.vectors[at..at + w].fill(vector);
            list.references[at..at + w].fill(reference);
        }
    }

    pub fn set_difference(&mut self, list: usize, [x, y, w, h]: [usize; 4], size: [u8; 2]) {
        for y in y..y + h {
            let at = place(x, y);
            self.lists[list].differences[at..at + w].fill(size);
        }
    }

    pub fn difference_sums(&self, list: usize, [x, y, ..]: [usize; 4]) -> [u8; 2] {
        let at = place(x, y);
        let differences = &self.lists[list].differences;
        let (left, top) = (differences[at - 1], differences[at - ROW]);
        [left[0] + top[0], left[1] + top[1]]
    }

    /// Position and size in quarters.
    pub fn set_larger(&mut self, list: usize, [x, y, w, h]: [usize; 4], larger: bool) {
        for y in y..y + h {
            let at = (y + 1) * 3 + x + 1;
            self.lists[list].larger[at..at + w].fill(larger);
        }
    }

    pub fn larger(&self, list: usize, [x, y]: [usize; 2]) -> [bool; 2] {
        let at = (y + 1) * 3 + x + 1;
        let larger = &self.lists[list].larger;
        [larger[at - 1], larger[at - 3]]
    }

    /// Median prediction (clause 8.4.1.3).
    pub fn predict(&self, list: usize, part: [usize; 4], reference: i8) -> Vector {
        median(neighbours(&self.lists[list], part), reference)
    }

    /// Prediction of the parts of a macroblock, which prefers one neighbour
    /// for halves.
    pub fn predict_part(
        &self,
        list: usize,
        part: [usize; 4],
        reference: i8,
        split: Split,
        index: usize,
    ) -> Vector {
        let preferred = match (split, index) {
            (Split::Rows, 0) => 1,
            (Split::Rows, _) | (Split::Columns, 0) => 0,
            (Split::Columns, _) => 2,
            _ => return self.predict(list, part, reference),
        };
        let near = neighbours(&self.lists[list], part)[preferred];
        if near.0 == reference {
            near.1
        } else {
            self.predict(list, part, reference)
        }
    }

    /// Prepare the direct quarters before decoding any other partitions.
    pub fn direct(&mut self, at: usize, quarters: [bool; 4]) -> Result<(), Error> {
        let lists = &self.lists;
        self.direct
            .derive(self.slice, at, Some(quarters), |list| {
                neighbours(&lists[list], [0, 0, 4, 4])
            })
            .map(|_| ())
    }

    /// Copy one quarter of the derived direct motion.
    pub fn use_direct(&mut self, list: usize, quarter: usize) {
        let into = &mut self.lists[list];
        let reference = self.direct.references[list][quarter];
        let (x, y) = (quarter % 2 * 2, quarter / 2 * 2);
        for y in y..y + 2 {
            let at = place(x, y);
            into.references[at..at + 2].fill(reference);
            into.vectors[at..at + 2].copy_from_slice(&self.direct.vectors[list][4 * y + x..][..2]);
        }
    }

    /// What the next macroblocks need for the contexts of CABAC.
    pub fn edges(&self, list: usize, right: &mut Edge, bottom: &mut Edge) {
        if !self.slice.cabac || list >= self.slice.active_lists {
            return;
        }
        let from = &self.lists[list];
        right.differences[list] = std::array::from_fn(|y| from.differences[place(3, y)]);
        bottom.differences[list] = std::array::from_fn(|x| from.differences[place(x, 3)]);
        right.larger[list] = [from.larger[5], from.larger[8]];
        bottom.larger[list] = [from.larger[7], from.larger[8]];
    }

    /// Write the result to the picture.
    pub fn store(&self, motion: &mut MotionRows<'_>, at: usize) {
        let at = at - motion.first;
        let (active, unused) = self.lists.split_at(self.slice.active_lists);
        for list in active.len()..active.len() + unused.len() {
            motion.references[at][list] = [-1; 4];
            motion.slots[at][list] = [NO_SLOT; 4];
        }
        for (list, from) in active.iter().enumerate() {
            let references = [place(0, 0), place(2, 0), place(0, 2), place(2, 2)];
            let references = references.map(|i| from.references[i]);
            motion.references[at][list] = references;
            motion.slots[at][list] = references.map(|r| slot(self.slice, list, r));
            if references != [-1; 4] {
                let vectors = &mut motion.vectors[list][at];
                for (row, y) in vectors.as_chunks_mut::<4>().0.iter_mut().zip(0..) {
                    row.copy_from_slice(&from.vectors[place(0, y)..][..4]);
                }
            }
        }
    }
}

// References and vectors of the neighbours A, B and C of a partition.
#[inline]
fn neighbours(list: &List, [x, y, w, _]: [usize; 4]) -> Candidates {
    let at = place(x, y);
    let get = |i: usize| (list.references[i], list.vectors[i]);
    let mut c = get(at - ROW + w);
    if c.0 == UNAVAILABLE {
        c = get(at - ROW - 1);
    }
    [get(at - 1), get(at - ROW), c]
}

// With direct_8x8_inference_flag one colocated corner supplies all
// four 4×4 blocks of a quarter. Scale or test its vector only once.
#[inline(always)]
fn direct_blocks(infer: bool, mut visit: impl FnMut(usize, usize, &[usize])) {
    if infer {
        for (quarter, source) in [0, 3, 12, 15].into_iter().enumerate() {
            let i = quarter % 2 * 2 + quarter / 2 * 8;
            visit(quarter, source, &[i, i + 1, i + 4, i + 5]);
        }
    } else {
        for block in 0..16 {
            visit(block % 4 / 2 + block / 8 * 2, block, &[block]);
        }
    }
}

// Spatial direct predicts one vector per list. Only blocks forced to
// zero by colocated motion can differ. Interpolate equal 8x8 neighbours
// as one rectangle, preserving all vectors for prediction and filtering.
fn spatial_split(still: u16, infer: bool) -> Split {
    match still {
        0 | 0xffff => Split::Whole,
        0x00ff | 0xff00 if infer => Split::Rows,
        0x3333 | 0xcccc if infer => Split::Columns,
        _ => Split::Quarters,
    }
}

impl Direct {
    /// Direct macroblocks have no coded differences or reference indices
    /// for the entropy contexts. Publish the derived motion directly.
    pub fn whole(
        &mut self,
        slice: &Slice,
        pos: Position,
        motion: &mut MotionRows<'_>,
    ) -> Result<Split, Error> {
        let split = self.derive(slice, pos.at, None, |l| pos.neighbours(motion, l))?;
        let at = pos.at - motion.first;
        for list in 0..2 {
            let references = self.references[list];
            motion.vectors[list][at] = self.vectors[list];
            motion.references[at][list] = references;
            motion.slots[at][list] = if slice.spatial_direct {
                [slot(slice, list, references[0]); 4]
            } else {
                references.map(|r| slot(slice, list, r))
            };
        }
        Ok(split)
    }

    fn derive(
        &mut self,
        slice: &Slice,
        at: usize,
        quarters: Option<[bool; 4]>,
        neighbours: impl Fn(usize) -> Candidates,
    ) -> Result<Split, Error> {
        let future = slice.lists[1].first().ok_or(Error::Range)?;
        let motion = future.picture.motion();
        let colocated = motion.references.done().get(at).ok_or(Error::Range)?;
        let vectors = [0, 1].map(|list: usize| motion.vectors[list].done().get(at));
        let [Some(first), Some(second)] = vectors else {
            return Err(Error::Range);
        };
        let future_vectors = [first, second];
        // List and index of the colocated reference.
        let origin = |quarter: usize| {
            let [first, second] = [colocated[0][quarter], colocated[1][quarter]];
            if first >= 0 { (0, first) } else { (1, second) }
        };
        if slice.spatial_direct {
            let mut references = [-1i8; 2];
            let mut vectors = [[0i16; 2]; 2];
            for list in 0..2 {
                let near = neighbours(list);
                let least = near.map(|n| n.0 as u8).into_iter().min().unwrap_or(255);
                if least < 128 {
                    references[list] = least as i8;
                    vectors[list] = median(near, least as i8);
                }
            }
            if references == [-1; 2] {
                references = [0; 2];
            }
            let moving = [0, 1].map(|l| references[l] == 0 && vectors[l] != [0; 2]);
            self.references = references.map(|r| [r; 4]);
            self.vectors = vectors.map(|v| [v; 16]);
            // Blocks that stand still in the next picture do so here.
            let mut still = 0u16;
            if moving != [false; 2] && !future.long_term {
                direct_blocks(slice.direct_8x8_inference, |quarter, source, blocks| {
                    let (list, reference) = origin(quarter);
                    let vector = future_vectors[list][source];
                    if reference == 0 && vector.iter().all(|v| (-1..=1).contains(v)) {
                        for &block in blocks {
                            still |= 1 << block;
                        }
                        for (vectors, moving) in self.vectors.iter_mut().zip(moving) {
                            if moving {
                                for &block in blocks {
                                    vectors[block] = [0; 2];
                                }
                            }
                        }
                    }
                });
            }
            Ok(spatial_split(still, slice.direct_8x8_inference))
        } else {
            let slots = motion.slots.done().get(at).ok_or(Error::Range)?;
            let mut distances = [Distance::Whole; 4];
            for (i, distance) in distances.iter_mut().enumerate() {
                // The others may refer to pictures that this slice lacks.
                if quarters.is_some_and(|q| !q[i]) {
                    continue;
                }
                let (list, reference) = origin(i);
                let mut index = 0;
                if reference >= 0 {
                    let id = future.picture.numbers.get(usize::from(slots[list][i]));
                    let same = |r: &wmedia_h264::Reference<_>| Some(&r.id) == id;
                    index = slice.lists[0].iter().position(same).ok_or(Error::Range)?;
                }
                *distance = *slice.distances.get(index).ok_or(Error::Range)?;
                self.references[0][i] = index as i8;
                self.references[1][i] = 0;
            }
            direct_blocks(slice.direct_8x8_inference, |quarter, source, blocks| {
                let (list, reference) = origin(quarter);
                let vector = if reference >= 0 {
                    future_vectors[list][source]
                } else {
                    [0; 2]
                };
                let past = match distances[quarter] {
                    Distance::Whole => vector,
                    Distance::Scaled(factor) => {
                        vector.map(|v| ((factor * i32::from(v) + 128) >> 8) as i16)
                    }
                };
                let next = match distances[quarter] {
                    Distance::Whole => [0; 2],
                    Distance::Scaled(_) => std::array::from_fn(|i| past[i].wrapping_sub(vector[i])),
                };
                for &block in blocks {
                    self.vectors[0][block] = past;
                    self.vectors[1][block] = next;
                }
            });
            let uniform = (0..2).all(|l| {
                self.vectors[l] == [self.vectors[l][0]; 16]
                    && self.references[l] == [self.references[l][0]; 4]
            });
            Ok(if uniform {
                Split::Whole
            } else {
                Split::Quarters
            })
        }
    }
}

#[test]
fn whole_block_uses_the_touching_partitions_and_falls_back_to_above_left() {
    // The first row has already been published. Decode the centre block of
    // the next two rows, with different references within its neighbours.
    let mut a = [[[0; 2]; 16]; 5];
    let mut b = a;
    let mut references = [[[-1; 4]; 2]; 5];
    let mut slots = [[[NO_SLOT; 4]; 2]; 5];
    for (mb, block, quarter, index, vector) in [
        (3, 3, 1, 0, [4, -6]),
        (1, 12, 2, 0, [8, -2]),
        (2, 12, 2, 1, [17, 2]),
        (0, 15, 3, 1, [1, -9]),
    ] {
        references[mb][0][quarter] = index;
        a[mb][block] = vector;
    }
    let motion = MotionRows {
        first: 3,
        vectors: [&mut a, &mut b],
        references: &mut references,
        slots: &mut slots,
    };
    let mut pos = Position {
        at: 7,
        width: 3,
        beside: [true; 4],
    };
    assert_eq!(pos.predict(&motion, 0, 0, true), [8, -2]);
    assert_eq!(pos.predict(&motion, 0, 1, false), [17, 2]);
    pos.beside[2] = false;
    assert_eq!(pos.predict(&motion, 0, 1, false), [1, -9]);
    pos.beside[0] = false;
    assert_eq!(pos.predict(&motion, 0, 0, true), [0, 0]);
    assert_eq!(pos.predict(&motion, 0, 0, false), [8, -2]);
}

#[test]
fn only_one_matching_reference_overrides_the_median() {
    let vectors = [[3, -1], [9, -4], [-2, 8]];
    for mask in 0u8..8 {
        let near = std::array::from_fn(|i| (((mask >> i) & 1) as i8, vectors[i]));
        let predicted = if mask.count_ones() == 1 {
            vectors[mask.trailing_zeros() as usize]
        } else {
            [3, -1]
        };
        assert_eq!(median(near, 1), predicted);
    }
    let absent = (UNAVAILABLE, [0, 0]);
    assert_eq!(median([(0, vectors[1]), absent, absent], 1), vectors[1]);
}

#[test]
fn spatial_direct_only_combines_identical_neighbours() {
    for pattern in 0..16 {
        let mut mask = 0;
        direct_blocks(true, |quarter, _, blocks| {
            if pattern & (1 << quarter) != 0 {
                for &block in blocks {
                    mask |= 1 << block;
                }
            }
        });
        let expected = match pattern {
            0 | 15 => Split::Whole,
            3 | 12 => Split::Rows,
            5 | 10 => Split::Columns,
            _ => Split::Quarters,
        };
        assert_eq!(spatial_split(mask, true), expected);
    }
    for mask in 1..u16::MAX {
        assert_eq!(spatial_split(mask, false), Split::Quarters);
    }
}

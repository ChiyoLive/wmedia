//! Motion vector prediction and direct modes (clause 8.4.1) for frames.
use crate::{
    macroblock::{Edge, Near, Split, Vector, slot},
    picture::MotionRows,
    slice::{Distance, NO_SLOT, Slice},
};
use wmedia_h264::Error;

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
struct Direct {
    vectors: [[Vector; 16]; 2],
    references: [[i8; 4]; 2],
}

/// Memory of [Field]. Keeping it saves clearing it for every macroblock.
#[derive(Default)]
pub(crate) struct Lists {
    lists: [List; 2],
    direct: Direct,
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
        at: usize,
        width: usize,
        beside: [bool; 4],
    ) -> Self {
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
                if let Some(left) = &near.left {
                    for y in 0..4 {
                        into.differences[place(0, y) - 1] = left.differences[list][y];
                    }
                    into.larger[3] = left.larger[list][0];
                    into.larger[6] = left.larger[list][1];
                }
                if let Some(top) = &near.top {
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

    // References and vectors of the neighbours A, B and C.
    #[inline]
    fn neighbours(&self, list: usize, [x, y, w, _]: [usize; 4]) -> [(i8, Vector); 3] {
        let list = &self.lists[list];
        let at = place(x, y);
        let get = |i: usize| (list.references[i], list.vectors[i]);
        let mut c = get(at - ROW + w);
        if c.0 == UNAVAILABLE {
            c = get(at - ROW - 1);
        }
        [get(at - 1), get(at - ROW), c]
    }

    /// Median prediction (clause 8.4.1.3).
    pub fn predict(&self, list: usize, part: [usize; 4], reference: i8) -> Vector {
        let near = self.neighbours(list, part);
        let [a, b, c] = near;
        let mut equal = near.iter().filter(|n| n.0 == reference);
        if let (Some(only), None) = (equal.next(), equal.next()) {
            return only.1;
        }
        if b.0 == UNAVAILABLE && c.0 == UNAVAILABLE && a.0 != UNAVAILABLE {
            return a.1;
        }
        std::array::from_fn(|i| {
            let (a, b, c) = (a.1[i], b.1[i], c.1[i]);
            a.max(b).min(a.min(b).max(c))
        })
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
        let near = self.neighbours(list, part)[preferred];
        if near.0 == reference {
            near.1
        } else {
            self.predict(list, part, reference)
        }
    }

    /// Motion of P_Skip.
    pub fn skip(&mut self) {
        const WHOLE: [usize; 4] = [0, 0, 4, 4];
        let list = &self.lists[0];
        let still = [place(0, 0) - 1, place(0, 0) - ROW].iter().any(|&i| {
            list.references[i] == UNAVAILABLE
                || (list.references[i] == 0 && list.vectors[i] == [0; 2])
        });
        let vector = if still {
            [0; 2]
        } else {
            self.predict(0, WHOLE, 0)
        };
        self.fill(0, WHOLE, 0, vector);
    }

    /// Derive direct motion. Without `quarters` it applies to the whole
    /// macroblock, and the result is the coarsest possible split. Otherwise
    /// [use_direct](Self::use_direct) selects quarters later.
    pub fn direct(&mut self, at: usize, quarters: Option<[bool; 4]>) -> Result<Split, Error> {
        let slice = self.slice;
        let future = slice.lists[1].first().ok_or(Error::Range)?;
        let motion = future.picture.motion();
        let colocated = motion.references.done().get(at).ok_or(Error::Range)?;
        let vectors = [0, 1].map(|list: usize| motion.vectors[list].done().get(at));
        let [Some(first), Some(second)] = vectors else {
            return Err(Error::Range);
        };
        let future_vectors = [first, second];
        // Block of the colocated picture for each block here.
        let source = |block: usize| {
            if slice.direct_8x8_inference {
                block % 4 / 2 * 3 + block / 8 * 12
            } else {
                block
            }
        };
        let quarter = |block: usize| block % 4 / 2 + block / 8 * 2;
        // List and index of the colocated reference.
        let origin = |quarter: usize| {
            let [first, second] = [colocated[0][quarter], colocated[1][quarter]];
            if first >= 0 { (0, first) } else { (1, second) }
        };
        if slice.spatial_direct {
            let mut references = [-1i8; 2];
            let mut vectors = [[0i16; 2]; 2];
            for list in 0..2 {
                let near = self.neighbours(list, [0, 0, 4, 4]);
                let least = near.map(|n| n.0 as u8).into_iter().min().unwrap_or(255);
                if least < 128 {
                    references[list] = least as i8;
                    vectors[list] = self.predict(list, [0, 0, 4, 4], least as i8);
                }
            }
            if references == [-1; 2] {
                references = [0; 2];
            }
            let moving = [0, 1].map(|l| references[l] == 0 && vectors[l] != [0; 2]);
            self.direct.references = references.map(|r| [r; 4]);
            self.direct.vectors = vectors.map(|v| [v; 16]);
            // Blocks that stand still in the next picture do so here.
            if moving != [false; 2] && !future.long_term {
                for block in 0..16 {
                    let (list, reference) = origin(quarter(block));
                    let vector = future_vectors[list][source(block)];
                    if reference == 0 && vector.iter().all(|v| (-1..=1).contains(v)) {
                        for (vectors, moving) in self.direct.vectors.iter_mut().zip(moving) {
                            if moving {
                                vectors[block] = [0; 2];
                            }
                        }
                    }
                }
            }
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
                self.direct.references[0][i] = index as i8;
                self.direct.references[1][i] = 0;
            }
            for block in 0..16 {
                let (list, reference) = origin(quarter(block));
                let vector = if reference >= 0 {
                    future_vectors[list][source(block)]
                } else {
                    [0; 2]
                };
                let past = match distances[quarter(block)] {
                    Distance::Whole => vector,
                    Distance::Scaled(factor) => {
                        vector.map(|v| ((factor * i32::from(v) + 128) >> 8) as i16)
                    }
                };
                let next = match distances[quarter(block)] {
                    Distance::Whole => [0; 2],
                    Distance::Scaled(_) => std::array::from_fn(|i| past[i].wrapping_sub(vector[i])),
                };
                self.direct.vectors[0][block] = past;
                self.direct.vectors[1][block] = next;
            }
        }
        if quarters.is_some() {
            return Ok(Split::Quarters);
        }
        for list in 0..2 {
            for quarter in 0..4 {
                self.use_direct(list, quarter);
            }
        }
        let Direct {
            vectors,
            references,
        } = &*self.direct;
        let same = (0..2)
            .all(|l| vectors[l] == [vectors[l][0]; 16] && references[l] == [references[l][0]; 4]);
        Ok(if same { Split::Whole } else { Split::Quarters })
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

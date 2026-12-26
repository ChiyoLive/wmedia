//! Macroblock layer: turns the elements of a slice into motion, prediction
//! modes and scaled coefficients. Nothing here touches samples.
use crate::{
    motion::{Field, Lists, Position},
    picture::MotionRows,
    slice::{Entropy, NO_SLOT, Slice, ZIGZAG_4X4, ZIGZAG_8X8, chroma_qp},
};
use wmedia_dsp::h264::hadamard;
use wmedia_h264::{Error, SliceKind};

pub(crate) type Vector = [i16; 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MbType {
    IntraNxN,
    Intra16 {
        mode: u8,
        pattern: u8,
    },
    Pcm,
    /// Number of the type within P or B macroblocks.
    Inter(u8),
}

/// Blocks with 4×4 coefficients. The order is that of ctxBlockCat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockKind {
    Dc16,
    Ac16,
    Luma,
    ChromaDc,
    ChromaAc,
}

/// Division of a macroblock or of one of its quarters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Split {
    #[default]
    Whole,
    Rows,
    Columns,
    Quarters,
}

/// sub_mb_type.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SubType {
    direct: bool,
    split: Split,
    lists: [bool; 2],
}

const LISTS: [[bool; 2]; 3] = [[true, false], [false, true], [true, true]];

impl SubType {
    pub fn p(code: u8) -> Result<Self, Error> {
        const SPLITS: [Split; 4] = [Split::Whole, Split::Rows, Split::Columns, Split::Quarters];
        let split = *SPLITS.get(usize::from(code)).ok_or(Error::Range)?;
        Ok(Self {
            direct: false,
            split,
            lists: LISTS[0],
        })
    }

    pub fn b(code: u8) -> Result<Self, Error> {
        let (split, lists) = match code {
            0 => {
                return Ok(Self {
                    direct: true,
                    ..Self::default()
                });
            }
            1..=3 => (Split::Whole, code - 1),
            4 | 6 | 8 => (Split::Rows, code / 2 - 2),
            5 | 7 | 9 => (Split::Columns, code / 2 - 2),
            10..=12 => (Split::Quarters, code - 10),
            _ => return Err(Error::Range),
        };
        Ok(Self {
            direct: false,
            split,
            lists: LISTS[usize::from(lists)],
        })
    }
}

/// Lists of both parts by B macroblock type from 4 to 21 without the lowest
/// bit, which selects rows or columns.
const B_PARTS: [[usize; 2]; 9] = [
    [0, 0],
    [1, 1],
    [0, 1],
    [1, 0],
    [0, 2],
    [1, 2],
    [2, 0],
    [2, 1],
    [2, 2],
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Not decoded.
    #[default]
    Lost,
    Pcm,
    Intra4,
    Intra8,
    Intra16,
    Inter,
}

impl Kind {
    pub fn intra(self) -> bool {
        !matches!(self, Self::Inter | Self::Lost)
    }
}

/// Neighbouring samples that intra prediction can use.
pub(crate) const LEFT: u8 = 1;
pub(crate) const TOP: u8 = 2;
pub(crate) const TOP_RIGHT: u8 = 4;
pub(crate) const TOP_LEFT: u8 = 8;

/// Everything that reconstruction and deblocking need besides the motion.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Mb {
    pub kind: Kind,
    /// Number of the slice in this picture, starting with 1.
    pub slice: u16,
    /// Y, Cb and Cr.
    pub qp: [u8; 3],
    pub transform_8x8: bool,
    /// One rounded residual for a whole intra plane, folded into its predictor.
    pub flat: [i16; 3],
    /// The first coefficient array holds all sixteen rounded luma DC
    /// residuals in raster order, with no other luma blocks following.
    pub dc_grid: bool,
    /// Blocks stored with coefficients: 16 luma blocks in raster order, then 4 Cb
    /// and 4 Cr. An 8×8 block sets all four bits.
    pub coded: u32,
    /// Those of them with more than the first coefficient.
    pub ac: u32,
    /// First of the coefficient blocks. They follow in coding order.
    pub blocks: u32,
    pub luma_mode: u8,
    pub chroma_mode: u8,
    /// Intra4x4 and Intra8x8 modes in raster order.
    pub modes: [u8; 16],
    pub available: u8,
    pub split: Split,
    pub quarters: [Split; 4],
}

/// Coefficients of a 4×4 block in raster order, or a quarter of those of an
/// 8×8 block.
pub(crate) type Coefficients = [i16; 16];

/// What the syntax of the macroblocks to the right and below depends on.
/// Arrays hold the four blocks at the common edge.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Edge {
    pub skip: bool,
    pub direct: bool,
    pub intra_nxn: bool,
    pub transform_8x8: bool,
    pub chroma_mode: bool,
    /// Coded block pattern.
    pub pattern: u8,
    // Coded DC blocks: Intra16x16 luma, Cb and Cr.
    dc: [u8; 3],
    luma: [u8; 4],
    chroma: [[u8; 2]; 2],
    // Below zero where only DC prediction is possible.
    modes: [i8; 4],
    pub(crate) differences: [[[u8; 2]; 4]; 2],
    pub(crate) larger: [[bool; 2]; 2],
}

/// The left and upper macroblock, if they belong to the slice.
#[derive(Default)]
pub(crate) struct Near<'a> {
    pub left: Option<&'a Edge>,
    pub top: Option<&'a Edge>,
}

impl Near<'_> {
    #[inline]
    pub fn edges(&self) -> [Option<&Edge>; 2] {
        [self.left, self.top]
    }

    #[inline]
    pub fn count(&self, test: impl Fn(&Edge) -> bool) -> usize {
        self.edges()
            .map(|e| usize::from(e.is_some_and(&test)))
            .iter()
            .sum()
    }

    #[inline]
    pub fn weighted(&self, test: impl Fn(&Edge) -> bool) -> usize {
        let [left, top] = self.edges().map(|e| usize::from(e.is_some_and(&test)));
        left + 2 * top
    }
}

/// Raster position of each 4×4 block in coding order.
pub(crate) const RASTER: [u8; 16] = [0, 1, 4, 5, 2, 3, 6, 7, 8, 9, 12, 13, 10, 11, 14, 15];

/// Syntax results of the current picture.
#[derive(Default)]
pub(crate) struct Syntax {
    pub width: usize,
    pub height: usize,
    /// Only two rows of syntax survive through the filter. References
    /// to older rows use the motion and the pixels stored in the picture.
    pub mbs: Vec<Mb>,
    pub lost: bool,
    pub previous: Vec<Mb>,
    pub blocks: Vec<Coefficients>,
    pub last_line: [Vec<u8>; 3],
    above: Vec<Edge>,
    left: Edge,
    field: Lists,
}

impl Syntax {
    pub fn reset(&mut self, width: usize, height: usize) {
        (self.width, self.height) = (width, height);
        for row in [&mut self.mbs, &mut self.previous] {
            row.clear();
            row.reserve(width);
        }
        self.above.resize(width, Edge::default());
        self.blocks.clear();
        self.lost = false;
    }

    pub fn next_row(&mut self) {
        std::mem::swap(&mut self.previous, &mut self.mbs);
        self.mbs.clear();
        self.blocks.clear();
        self.lost = false;
    }

    // Slices and macroblocks arrive in raster order. Only holes between
    // them need initialising with the lost marker.
    pub fn lost_until(&mut self, next: usize) {
        debug_assert!(self.mbs.len() <= next);
        if self.mbs.len() < next {
            self.lost = true;
            self.mbs.resize(next, Mb::default());
        }
    }
}

/// Position within a slice.
pub(crate) struct Cursor {
    pub mb: usize,
    qp: u8,
    // The last macroblock changed the QP.
    changed: bool,
    number: u16,
}

impl Cursor {
    pub fn new(slice: &Slice, number: u16) -> Self {
        Self {
            mb: slice.first_mb,
            qp: slice.qp,
            changed: false,
            number,
        }
    }
}

struct Current<'a, E> {
    slice: &'a Slice,
    entropy: &'a mut E,
    near: Near<'a>,
    mb: Mb,
    // Number of coefficients by block: luma in raster order, then Cb, Cr.
    counts: [u8; 24],
    dc: [u8; 3],
    pattern: u8,
}

/// Decode macroblocks up to the end of a row or of the slice. Returns whether
/// the slice has ended.
pub(crate) fn decode_row<E: Entropy>(
    slice: &Slice,
    entropy: &mut E,
    cursor: &mut Cursor,
    syntax: &mut Syntax,
    motion: &mut MotionRows<'_>,
) -> Result<bool, Error> {
    if cursor.mb >= syntax.width * syntax.height {
        return Err(Error::Range);
    }
    for x in cursor.mb % syntax.width..syntax.width {
        decode(slice, entropy, cursor, syntax, motion, x)?;
        cursor.mb += 1;
        if entropy.end()? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn decode<E: Entropy>(
    slice: &Slice,
    entropy: &mut E,
    cursor: &mut Cursor,
    syntax: &mut Syntax,
    motion: &mut MotionRows<'_>,
    x: usize,
) -> Result<(), Error> {
    let (at, width) = (cursor.mb, syntax.width);
    let mbs = &syntax.mbs;
    // A slice is contiguous. Its start decides whether a neighbour
    // is available, in the order left, top, top right, top left.
    let before = at - slice.first_mb;
    let beside = [
        x > 0 && before > 0,
        before >= width,
        x + 1 < width && before >= width - 1,
        x > 0 && before > width,
    ];
    let near = Near {
        left: beside[0].then_some(&syntax.left),
        top: beside[1].then_some(&syntax.above[x]),
    };
    let position = Position { at, width, beside };
    if slice.kind != SliceKind::I && entropy.skip(&near, slice.kind)? {
        // P_Skip has a single reference. B_Skip derives its motion like
        // B_Direct_16x16. Neither has a residual or coded differences.
        let direct = slice.kind == SliceKind::B;
        let qp = cursor.qp;
        let [cb, cr] = slice.chroma_offsets.map(|o| chroma_qp(qp, o));
        let mut mb = Mb {
            kind: Kind::Inter,
            slice: cursor.number,
            qp: [qp, cb, cr],
            ..Mb::default()
        };
        if direct {
            mb.direct(slice, position, motion, &mut syntax.field)?;
        } else {
            let index = at - motion.first;
            let v = position.predict(motion, 0, 0, true);
            motion.references[index] = [[0; 4], [-1; 4]];
            motion.slots[index] = [[slot(slice, 0, 0); 4], [NO_SLOT; 4]];
            motion.vectors[0][index] = [v; 16];
        }
        let edge = Edge {
            skip: true,
            direct,
            modes: [if slice.constrained_intra { -1 } else { 2 }; 4],
            ..Edge::default()
        };
        syntax.above[x] = edge;
        syntax.left = edge;
        syntax.mbs.push(mb);
        cursor.changed = false;
        return Ok(());
    }
    let kind = entropy.mb_type(&near, slice.kind)?;
    let mut current = Current {
        slice,
        entropy,
        near,
        mb: Mb {
            slice: cursor.number,
            blocks: syntax.blocks.len() as u32,
            ..Mb::default()
        },
        counts: [0; 24],
        dc: [0; 3],
        pattern: 0,
    };
    let mut right = Edge::default();
    let mut bottom = Edge::default();
    let mut changed = false;
    if let MbType::Inter(code) = kind {
        current.mb.kind = Kind::Inter;
        let b = slice.kind == SliceKind::B;
        let direct = b && code == 0;
        // Whether all partitions allow an 8×8 transform.
        let large = if direct {
            current
                .mb
                .direct(slice, position, motion, &mut syntax.field)?;
            slice.direct_8x8_inference
        } else if code == 0 || (b && code <= 3) {
            let used = LISTS[usize::from(code.saturating_sub(1))];
            current.whole(position, motion, used, &mut right, &mut bottom)?;
            true
        } else {
            let mut field = Field::new(slice, &mut syntax.field, motion, &current.near, position);
            let large = current.partitions(&mut field, code, at)?;
            for list in 0..2 {
                field.edges(list, &mut right, &mut bottom);
            }
            field.store(motion, at);
            large
        };
        for edge in [&mut right, &mut bottom] {
            edge.direct = direct;
            edge.modes = [if slice.constrained_intra { -1 } else { 2 }; 4];
        }
        current.pattern = current.entropy.pattern(&current.near, false)?;
        if current.pattern & 15 != 0 && slice.transform_8x8 && large {
            current.mb.transform_8x8 = current.entropy.transform_8x8(&current.near)?;
        }
        if current.pattern != 0 {
            changed = current.quantizer(cursor)?;
        }
        current.scale_qp(cursor.qp);
        if current.pattern != 0 {
            current.residual(&mut syntax.blocks)?;
        }
    } else {
        // Prediction from inter blocks can be forbidden to stop errors.
        let intra = |i| match i {
            0 => mbs[x - 1].kind.intra(),
            1 => syntax.previous[x].kind.intra(),
            2 => syntax.previous[x + 1].kind.intra(),
            _ => syntax.previous[x - 1].kind.intra(),
        };
        current.mb.available = (0..4).fold(0, |bits, i| {
            let usable = beside[i] && (!slice.constrained_intra || intra(i));
            bits | u8::from(usable) << i
        });
        motion.clear(at);
        changed = current.intra(kind, cursor, &mut syntax.blocks)?;
        for (edge, blocks) in [
            (&mut right, [3, 7, 11, 15]),
            (&mut bottom, [12, 13, 14, 15]),
        ] {
            edge.intra_nxn = kind == MbType::IntraNxN;
            edge.chroma_mode = current.mb.chroma_mode != 0;
            edge.modes = if edge.intra_nxn {
                blocks.map(|i| current.mb.modes[i] as i8)
            } else {
                [2; 4]
            };
        }
    }
    let c = &current;
    // Inter blocks without coefficients already have complete edges.
    if c.mb.kind != Kind::Inter || c.pattern != 0 {
        for (edge, luma, chroma) in [
            (&mut right, [3, 7, 11, 15], [1, 3]),
            (&mut bottom, [12, 13, 14, 15], [2, 3]),
        ] {
            edge.transform_8x8 = c.mb.transform_8x8;
            edge.pattern = c.pattern;
            edge.dc = c.dc;
            edge.luma = luma.map(|i| c.counts[i]);
            edge.chroma = [16, 20].map(|first| chroma.map(|i| c.counts[first + i]));
        }
    }
    cursor.changed = changed;
    debug_assert_eq!(x, syntax.mbs.len());
    syntax.mbs.push(current.mb);
    syntax.left = right;
    syntax.above[x] = bottom;
    Ok(())
}

impl Mb {
    fn direct(
        &mut self,
        slice: &Slice,
        position: Position,
        motion: &mut MotionRows<'_>,
        field: &mut Lists,
    ) -> Result<(), Error> {
        self.split = field.direct.whole(slice, position, motion)?;
        if self.split == Split::Quarters && !slice.direct_8x8_inference {
            self.quarters = [Split::Quarters; 4];
        }
        Ok(())
    }
}

impl<E: Entropy> Current<'_, E> {
    fn scale_qp(&mut self, qp: u8) {
        let [cb, cr] = self.slice.chroma_offsets.map(|o| chroma_qp(qp, o));
        self.mb.qp = [qp, cb, cr];
    }

    // Read mb_qp_delta. Returns whether it is not zero.
    fn quantizer(&mut self, cursor: &mut Cursor) -> Result<bool, Error> {
        let delta = self.entropy.qp_delta(cursor.changed)?;
        if !(-26..=25).contains(&delta) {
            return Err(Error::Range);
        }
        cursor.qp = (i32::from(cursor.qp) + delta).rem_euclid(52) as u8;
        Ok(delta != 0)
    }

    fn intra(
        &mut self,
        kind: MbType,
        cursor: &mut Cursor,
        blocks: &mut Vec<Coefficients>,
    ) -> Result<bool, Error> {
        match kind {
            MbType::Pcm => {
                let samples = self.entropy.pcm()?;
                blocks.extend(samples.as_chunks::<16>().0.iter().map(|b| b.map(i16::from)));
                self.mb.kind = Kind::Pcm;
                self.counts = [16; 24];
                self.dc = [1; 3];
                self.pattern = 47;
                self.scale_qp(0);
                return Ok(false);
            }
            MbType::Intra16 { mode, pattern } => {
                self.mb.kind = Kind::Intra16;
                self.mb.luma_mode = mode;
                self.pattern = pattern;
            }
            _ => {
                self.mb.kind = Kind::Intra4;
                if self.slice.transform_8x8 && self.entropy.transform_8x8(&self.near)? {
                    self.mb.kind = Kind::Intra8;
                    self.mb.transform_8x8 = true;
                }
                self.modes()?;
            }
        }
        self.mb.chroma_mode = self.entropy.chroma_mode(&self.near)?;
        let sixteen = self.mb.kind == Kind::Intra16;
        if !sixteen {
            self.pattern = self.entropy.pattern(&self.near, true)?;
        }
        let mut changed = false;
        if sixteen || self.pattern != 0 {
            changed = self.quantizer(cursor)?;
            self.scale_qp(cursor.qp);
            self.residual(blocks)?;
        }
        self.scale_qp(cursor.qp);
        Ok(changed)
    }

    // Clauses 8.3.1.1 and 8.3.2.1.
    fn modes(&mut self) -> Result<(), Error> {
        let [left, top] = self.near.edges().map(|e| e.map_or([-1; 4], |e| e.modes));
        let step = if self.mb.kind == Kind::Intra8 { 2 } else { 1 };
        for &at in RASTER.iter().step_by(step * step) {
            let at = usize::from(at);
            let (x, y) = (at % 4, at / 4);
            let modes = &self.mb.modes;
            let a = if x > 0 { modes[at - 1] as i8 } else { left[y] };
            let b = if y > 0 { modes[at - 4] as i8 } else { top[x] };
            let expected = if a.min(b) < 0 { 2 } else { a.min(b) as u8 };
            let mode = match self.entropy.intra_mode()? {
                None => expected,
                Some(mode) => mode + u8::from(mode >= expected),
            };
            for i in 0..step * step {
                self.mb.modes[at + i % step + 4 * (i / step)] = mode;
            }
        }
        Ok(())
    }

    // The reference indices of both lists precede either motion difference.
    // Use the edges directly instead of expanding them to a field of blocks.
    fn whole(
        &mut self,
        position: Position,
        motion: &mut MotionRows<'_>,
        used: [bool; 2],
        right: &mut Edge,
        bottom: &mut Edge,
    ) -> Result<(), Error> {
        let at = position.at - motion.first;
        let mut references = [-1; 2];
        for list in 0..2 {
            if used[list] {
                let active = self.slice.active[list];
                let index = if active > 1 {
                    let larger = self
                        .near
                        .edges()
                        .map(|edge| edge.is_some_and(|e| e.larger[list][0]));
                    self.read_reference(active, larger)?
                } else {
                    0
                };
                references[list] = index as i8;
            }
        }
        for (list, index) in references.into_iter().enumerate() {
            motion.references[at][list] = [index; 4];
            motion.slots[at][list] = [slot(self.slice, list, index); 4];
            if index < 0 {
                continue;
            }
            let vector = position.predict(motion, list, index, false);
            let [a, b] = self
                .near
                .edges()
                .map(|e| e.map_or([0; 2], |e| e.differences[list][0]));
            let delta = self.entropy.vector([a[0] + b[0], a[1] + b[1]])?;
            let vector = [
                vector[0].wrapping_add(delta[0]),
                vector[1].wrapping_add(delta[1]),
            ];
            if E::CABAC {
                let size = delta.map(|v| v.unsigned_abs().min(64) as u8);
                for edge in [&mut *right, &mut *bottom] {
                    edge.differences[list] = [size; 4];
                    edge.larger[list] = [index > 0; 2];
                }
            }
            motion.vectors[list][at] = [vector; 16];
        }
        Ok(())
    }

    // Returns whether the 8×8 transform is possible.
    fn partitions(&mut self, field: &mut Field<'_>, code: u8, at: usize) -> Result<bool, Error> {
        let b = self.slice.kind == SliceKind::B;
        let (split, lists) = match (b, code) {
            (false, 1) => (Split::Rows, [0; 2]),
            (false, 2) => (Split::Columns, [0; 2]),
            (false, 3) | (true, 22) => return self.quarters(field, at, true),
            (false, 4) => return self.quarters(field, at, false),
            (true, 4..=21) => {
                let split = if code.is_multiple_of(2) {
                    Split::Rows
                } else {
                    Split::Columns
                };
                (split, B_PARTS[usize::from(code / 2 - 2)])
            }
            _ => return Err(Error::Range),
        };
        self.mb.split = split;
        // Position and size in 4×4 blocks.
        let parts: &[[usize; 4]] = match split {
            Split::Rows => &[[0, 0, 4, 2], [0, 2, 4, 2]],
            _ => &[[0, 0, 2, 4], [2, 0, 2, 4]],
        };
        let used = lists.map(|i| LISTS[i]);
        let mut references = [[-1i8; 2]; 2];
        for list in 0..if b { 2 } else { 1 } {
            for (i, &part) in parts.iter().enumerate() {
                if used[i][list] {
                    let index = self.reference(field, list, [part[0] / 2, part[1] / 2])?;
                    references[list][i] = index as i8;
                    field.set_larger(list, part.map(|v| v / 2), index > 0);
                }
            }
        }
        for (list, references) in references.iter().enumerate().take(if b { 2 } else { 1 }) {
            for (i, &part) in parts.iter().enumerate() {
                let index = references[i];
                if index < 0 {
                    field.fill(list, part, -1, [0; 2]);
                    continue;
                }
                let expected = field.predict_part(list, part, index, split, i);
                self.vector(field, list, part, index, expected)?;
            }
        }
        Ok(true)
    }

    fn reference(&mut self, field: &Field<'_>, list: usize, at: [usize; 2]) -> Result<u8, Error> {
        let active = self.slice.active[list];
        if active <= 1 {
            return Ok(0);
        }
        self.read_reference(active, field.larger(list, at))
    }

    fn read_reference(&mut self, active: u8, larger: [bool; 2]) -> Result<u8, Error> {
        let index = self.entropy.reference(active, larger)?;
        if index >= active {
            return Err(Error::Range);
        }
        Ok(index)
    }

    fn vector(
        &mut self,
        field: &mut Field<'_>,
        list: usize,
        part: [usize; 4],
        index: i8,
        expected: Vector,
    ) -> Result<(), Error> {
        let sums = field.difference_sums(list, part);
        let [x, y] = self.entropy.vector(sums)?;
        let vector = [expected[0].wrapping_add(x), expected[1].wrapping_add(y)];
        field.fill(list, part, index, vector);
        field.set_difference(list, part, [x, y].map(|v| v.unsigned_abs().min(64) as u8));
        Ok(())
    }

    fn quarters(
        &mut self,
        field: &mut Field<'_>,
        at: usize,
        references: bool,
    ) -> Result<bool, Error> {
        let kind = self.slice.kind;
        let lists = if kind == SliceKind::B { 2 } else { 1 };
        let mut types = [SubType::default(); 4];
        for sub in &mut types {
            *sub = self.entropy.sub_type(kind)?;
        }
        self.mb.split = Split::Quarters;
        let inference = self.slice.direct_8x8_inference;
        self.mb.quarters = types.map(|t| match t.direct {
            true if !inference => Split::Quarters,
            _ => t.split,
        });
        let direct = types.map(|t| t.direct);
        if direct != [false; 4] {
            field.direct(at, direct)?;
        }
        let origin = |i: usize| [i % 2, i / 2];
        let mut indices = [[-1i8; 4]; 2];
        for (list, indices) in indices.iter_mut().enumerate().take(lists) {
            for (i, sub) in types.iter().enumerate() {
                if !sub.direct && sub.lists[list] {
                    let [x, y] = origin(i);
                    let index = if references {
                        self.reference(field, list, [x, y])?
                    } else {
                        0
                    };
                    indices[i] = index as i8;
                    field.set_larger(list, [x, y, 1, 1], index > 0);
                }
            }
        }
        for (list, indices) in indices.iter().enumerate().take(lists) {
            for (i, sub) in types.iter().enumerate() {
                let [x, y] = origin(i).map(|v| 2 * v);
                if sub.direct {
                    field.use_direct(list, i);
                    continue;
                }
                let index = indices[i];
                if index < 0 {
                    field.fill(list, [x, y, 2, 2], -1, [0; 2]);
                    continue;
                }
                let parts: &[[usize; 4]] = match sub.split {
                    Split::Whole => &[[0, 0, 2, 2]],
                    Split::Rows => &[[0, 0, 2, 1], [0, 1, 2, 1]],
                    Split::Columns => &[[0, 0, 1, 2], [1, 0, 1, 2]],
                    Split::Quarters => &[[0, 0, 1, 1], [1, 0, 1, 1], [0, 1, 1, 1], [1, 1, 1, 1]],
                };
                for &[dx, dy, w, h] in parts {
                    let part = [x + dx, y + dy, w, h];
                    let expected = field.predict(list, part, index);
                    self.vector(field, list, part, index, expected)?;
                }
            }
        }
        Ok(types.iter().all(|t| match t.direct {
            true => inference,
            false => t.split == Split::Whole,
        }))
    }

    // Counts of the blocks to the left and above of a luma block.
    #[inline]
    fn luma_near(&self, at: usize) -> [Option<u8>; 2] {
        let (x, y) = (at % 4, at / 4);
        let [left, top] = self.near.edges();
        [
            if x > 0 {
                Some(self.counts[at - 1])
            } else {
                left.map(|e| e.luma[y])
            },
            if y > 0 {
                Some(self.counts[at - 4])
            } else {
                top.map(|e| e.luma[x])
            },
        ]
    }

    fn dc_near(&self, component: usize) -> [Option<u8>; 2] {
        self.near.edges().map(|e| e.map(|e| e.dc[component]))
    }

    fn residual(&mut self, blocks: &mut Vec<Coefficients>) -> Result<(), Error> {
        // Enough for the whole macroblock, so that no block has to grow it.
        blocks.reserve(24);
        let intra = self.mb.kind.intra();
        let slice = self.slice;
        let scales = &*slice.scales;
        let list = if intra { 0 } else { 3 };
        let qp = usize::from(self.mb.qp[0]);
        if self.mb.transform_8x8 {
            let scale = &scales.eight[usize::from(!intra)][qp % 6];
            let pattern = self.pattern;
            for quarter in (0..4).filter(|i| pattern >> i & 1 != 0) {
                self.block_8x8(blocks, quarter, scale, qp / 6)?;
            }
        } else if self.mb.kind == Kind::Intra16 {
            self.sixteen(blocks, &scales.four[0][qp % 6], qp / 6)?;
        } else {
            let scale = &scales.four[list][qp % 6];
            for (i, &at) in RASTER.iter().enumerate() {
                if self.pattern >> (i / 4) & 1 == 0 {
                    continue;
                }
                let at = usize::from(at);
                let near = self.luma_near(at);
                let block = blocks.push_mut([0; 16]);
                let mut last = 0;
                let count =
                    self.entropy
                        .block(BlockKind::Luma, near, intra, |position, level| {
                            last |= position;
                            block[usize::from(ZIGZAG_4X4[position & 15])] =
                                four(level, scale[position & 15], qp / 6);
                        })?;
                if count > 0 {
                    self.counts[at] = count;
                    self.coded(at, last > 0);
                } else {
                    blocks.pop();
                }
            }
        }
        if self.pattern & 48 != 0 {
            self.chroma(blocks, [&scales.four[list + 1], &scales.four[list + 2]])?;
        }
        Ok(())
    }

    #[inline]
    fn coded(&mut self, at: usize, ac: bool) {
        self.mb.coded |= 1 << at;
        self.mb.ac |= u32::from(ac) << at;
    }

    fn block_8x8(
        &mut self,
        blocks: &mut Vec<Coefficients>,
        quarter: usize,
        scale: &[u16; 64],
        shift: usize,
    ) -> Result<(), Error> {
        let at = quarter % 2 * 2 + quarter / 2 * 8;
        let outer = [
            self.luma_near(at),
            self.luma_near(at + 1),
            self.luma_near(at + 4),
        ];
        let near = |i: usize, counts: [u8; 4]| match i {
            0 => outer[0],
            1 => [Some(counts[0]), outer[1][1]],
            2 => [outer[2][0], Some(counts[0])],
            _ => [Some(counts[2]), Some(counts[1])],
        };
        let first = blocks.len();
        blocks.resize(first + 4, [0; 16]);
        let block: &mut [i16; 64] = blocks[first..]
            .as_flattened_mut()
            .try_into()
            .map_err(|_| Error::Range)?;
        let mut last = 0;
        let counts = self.entropy.block_8x8(near, |position, level| {
            let position = position & 63;
            last |= position;
            let value = level
                .wrapping_mul(scale[position].into())
                .wrapping_shl(shift as u32);
            block[usize::from(ZIGZAG_8X8[position])] = (value.wrapping_add(32) >> 6) as i16;
        })?;
        if counts == [0; 4] {
            blocks.truncate(first);
            return Ok(());
        }
        for (i, count) in counts.into_iter().enumerate() {
            self.counts[at + i % 2 + i / 2 * 4] = count;
        }
        self.mb.coded |= 0x33 << at;
        if last > 0 {
            self.mb.ac |= 0x33 << at;
        }
        Ok(())
    }

    fn sixteen(
        &mut self,
        blocks: &mut Vec<Coefficients>,
        scale: &[u16; 16],
        shift: usize,
    ) -> Result<(), Error> {
        let near = if E::CABAC {
            self.dc_near(0)
        } else {
            self.luma_near(0)
        };
        let mut dc = [0i32; 16];
        let count = self
            .entropy
            .block(BlockKind::Dc16, near, true, |position, level| {
                dc[usize::from(ZIGZAG_4X4[position & 15])] = level;
            })?;
        self.dc[0] = u8::from(count > 0);
        if self.pattern & 15 == 0 && self.mb.luma_mode != 3 && count == u8::from(dc[0] != 0) {
            // With only the first DC coefficient the Hadamard transform
            // produces the same value in all sixteen 4×4 blocks.
            let v = dc[0]
                .wrapping_mul(scale[0].into())
                .wrapping_shl(shift as u32);
            self.mb.flat[0] = flat(v.wrapping_add(32) >> 6);
            return Ok(());
        }
        if count > 0 {
            dc = square_hadamard(dc).map(|v| {
                let v = v.wrapping_mul(scale[0].into()).wrapping_shl(shift as u32);
                v.wrapping_add(32) >> 6
            });
        }
        if self.pattern & 15 == 0 {
            // An Intra16x16 block without AC needs just one slot instead
            // of one nearly empty array for each nonzero 4×4 block.
            if count != 0 {
                blocks.push(dc.map(flat));
                self.mb.dc_grid = true;
            }
            return Ok(());
        }
        for &at in &RASTER {
            let at = usize::from(at);
            let block = blocks.push_mut([0; 16]);
            let near = self.luma_near(at);
            let count = self
                .entropy
                .block(BlockKind::Ac16, near, true, |position, level| {
                    let position = (position + 1) & 15;
                    block[usize::from(ZIGZAG_4X4[position])] = four(level, scale[position], shift);
                })?;
            self.counts[at] = count;
            let ac = count > 0;
            if ac || dc[at] != 0 {
                block[0] = dc[at] as i16;
                self.coded(at, ac);
            } else {
                blocks.pop();
            }
        }
        Ok(())
    }

    fn chroma(
        &mut self,
        blocks: &mut Vec<Coefficients>,
        scales: [&[[u16; 16]; 6]; 2],
    ) -> Result<(), Error> {
        let intra = self.mb.kind.intra();
        let mut dc = [[0i32; 4]; 2];
        for (c, dc) in dc.iter_mut().enumerate() {
            let near = self.dc_near(c + 1);
            let count =
                self.entropy
                    .block(BlockKind::ChromaDc, near, intra, |position, level| {
                        dc[position & 3] = level;
                    })?;
            self.dc[c + 1] = u8::from(count > 0);
            if count > 0 {
                let qp = usize::from(self.mb.qp[c + 1]);
                let scale = i32::from(scales[c][qp % 6][0]);
                *dc = hadamard(*dc).map(|v| v.wrapping_mul(scale).wrapping_shl(qp as u32 / 6) >> 5);
            }
        }
        for (c, dc) in dc.into_iter().enumerate() {
            if intra && self.pattern & 32 == 0 && self.mb.chroma_mode != 3 && dc == [dc[0]; 4] {
                self.mb.flat[c + 1] = flat(dc[0]);
                continue;
            }
            let qp = usize::from(self.mb.qp[c + 1]);
            let scale = &scales[c][qp % 6];
            let first = 16 + 4 * c;
            for (i, dc) in dc.into_iter().enumerate() {
                let block = blocks.push_mut([0; 16]);
                let mut ac = false;
                if self.pattern & 32 != 0 {
                    let [left, top] = self.near.edges();
                    let near = [
                        if i % 2 > 0 {
                            Some(self.counts[first + i - 1])
                        } else {
                            left.map(|e| e.chroma[c][i / 2])
                        },
                        if i / 2 > 0 {
                            Some(self.counts[first + i - 2])
                        } else {
                            top.map(|e| e.chroma[c][i % 2])
                        },
                    ];
                    let count = self.entropy.block(
                        BlockKind::ChromaAc,
                        near,
                        intra,
                        |position, level| {
                            let position = (position + 1) & 15;
                            block[usize::from(ZIGZAG_4X4[position])] =
                                four(level, scale[position], qp / 6);
                        },
                    )?;
                    self.counts[first + i] = count;
                    ac = count > 0;
                }
                if ac || dc != 0 {
                    block[0] = dc as i16;
                    self.coded(first + i, ac);
                } else {
                    blocks.pop();
                }
            }
        }
        Ok(())
    }
}

// As in BlockFns::add_flat, including wraparound for damaged input.
fn flat(dc: i32) -> i16 {
    (dc as i16).wrapping_add(32) >> 6
}

// Scaled coefficient of a 4×4 block.
#[inline(always)]
fn four(level: i32, scale: u16, shift: usize) -> i16 {
    let value = level.wrapping_mul(scale.into()).wrapping_shl(shift as u32);
    (value.wrapping_add(8) >> 4) as i16
}

// Clause 8.5.10.
fn square_hadamard(mut b: [i32; 16]) -> [i32; 16] {
    let pass = |[a, b, c, d]: [i32; 4]| {
        let (s, t, u, v) = (a + b, a - b, c + d, c - d);
        [s + u, s - u, t - v, t + v]
    };
    for row in b.as_chunks_mut::<4>().0 {
        *row = pass(*row);
    }
    for x in 0..4 {
        let column = pass([b[x], b[x + 4], b[x + 8], b[x + 12]]);
        for (y, v) in column.into_iter().enumerate() {
            b[x + 4 * y] = v;
        }
    }
    b
}

/// Compact number of the picture behind a reference index.
pub(crate) fn slot(slice: &Slice, list: usize, index: i8) -> u8 {
    usize::try_from(index).map_or(NO_SLOT, |i| slice.slots[list][i & 31])
}

#[test]
fn dc_transform_has_the_rows_of_the_standard() {
    let rows = [[1, 1, 1, 1], [1, 1, -1, -1], [1, -1, -1, 1], [1, -1, 1, -1]];
    for (i, row) in rows.iter().enumerate() {
        for (j, column) in rows.iter().enumerate() {
            let mut b = [0; 16];
            b[4 * i + j] = 3;
            let out = square_hadamard(b);
            for (at, v) in out.into_iter().enumerate() {
                assert_eq!(v, 3 * row[at / 4] * column[at % 4]);
            }
        }
    }
}

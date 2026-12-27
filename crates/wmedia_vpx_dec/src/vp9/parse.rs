//! Syntax of the blocks in one column of tiles.
use super::{
    context::{self, Edge, GOLDEN, LAST, Pairs},
    probability::*,
    scan::{Step, scan},
    tables::*,
};
use crate::{
    bits::{Bits, State},
    growing::{Growing, Writer},
    job::{Blocked, Progress},
};
use std::{ops::Range, sync::Arc};
use wmedia_vp9::{Filter, Header};

/// A motion vector in eighths of a sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Vector {
    pub y: i16,
    pub x: i16,
}

impl Vector {
    fn negated(self) -> Self {
        Self {
            y: self.y.wrapping_neg(),
            x: self.x.wrapping_neg(),
        }
    }

    fn is_small(self) -> bool {
        self.y.unsigned_abs() < 64 && self.x.unsigned_abs() < 64
    }

    /// Make the last bit zero unless the vector may use it.
    fn rounded(self, precise: bool) -> Self {
        if precise && self.is_small() {
            return self;
        }
        let round = |v: i16| v - (v & 1) * v.signum();
        Self {
            y: round(self.y),
            x: round(self.x),
        }
    }
}

/// Motion of eight by eight samples.
#[derive(Clone, Copy, Default)]
pub(super) struct Motion {
    pub vectors: [Vector; 2],
    pub references: [u8; 2],
}

/// Width and height of the block sizes in units of eight samples.
pub(super) const SIZES: [[u8; 2]; 13] = [
    [1, 1],
    [1, 1],
    [1, 1],
    [1, 1],
    [1, 2],
    [2, 1],
    [2, 2],
    [2, 4],
    [4, 2],
    [4, 4],
    [4, 8],
    [8, 4],
    [8, 8],
];
/// Size of a block of 8×8 samples. The smaller ones share one of them.
pub(super) const EIGHT: u8 = 3;
// Largest transform of luma and of chroma.
const MOST_LUMA: [u8; 13] = [0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3, 3];
const MOST_CHROMA: [u8; 13] = [0, 0, 0, 0, 0, 0, 1, 1, 1, 2, 2, 2, 3];
// What a block leaves above and to the left of the next ones, one bit for each
// larger size.
const PARTITION_EDGES: [[u8; 2]; 13] = [
    [15, 15],
    [15, 14],
    [14, 15],
    [14, 14],
    [14, 12],
    [12, 14],
    [12, 12],
    [12, 8],
    [8, 12],
    [8, 8],
    [8, 0],
    [0, 8],
    [0, 0],
];
// Rows and columns of the blocks whose motion is considered.
const NEIGHBORS: [[[i8; 2]; 8]; 13] = {
    const SMALL: [[i8; 2]; 8] = [
        [-1, 0],
        [0, -1],
        [-1, -1],
        [-2, 0],
        [0, -2],
        [-2, -1],
        [-1, -2],
        [-2, -2],
    ];
    [
        SMALL,
        SMALL,
        SMALL,
        SMALL,
        [
            [0, -1],
            [-1, 0],
            [1, -1],
            [-1, -1],
            [0, -2],
            [-2, 0],
            [-2, -1],
            [-1, -2],
        ],
        [
            [-1, 0],
            [0, -1],
            [-1, 1],
            [-1, -1],
            [-2, 0],
            [0, -2],
            [-1, -2],
            [-2, -1],
        ],
        [
            [-1, 0],
            [0, -1],
            [-1, 1],
            [1, -1],
            [-1, -1],
            [-3, 0],
            [0, -3],
            [-3, -3],
        ],
        [
            [0, -1],
            [-1, 0],
            [2, -1],
            [-1, -1],
            [-1, 1],
            [0, -3],
            [-3, 0],
            [-3, -3],
        ],
        [
            [-1, 0],
            [0, -1],
            [-1, 2],
            [-1, -1],
            [1, -1],
            [-3, 0],
            [0, -3],
            [-3, -3],
        ],
        [
            [-1, 1],
            [1, -1],
            [-1, 2],
            [2, -1],
            [-1, -1],
            [-3, 0],
            [0, -3],
            [-3, -3],
        ],
        [
            [0, -1],
            [-1, 0],
            [4, -1],
            [-1, 2],
            [-1, -1],
            [0, -3],
            [-3, 0],
            [2, -1],
        ],
        [
            [-1, 0],
            [0, -1],
            [-1, 4],
            [2, -1],
            [-1, -1],
            [-3, 0],
            [0, -3],
            [-1, 2],
        ],
        [
            [-1, 3],
            [3, -1],
            [-1, 4],
            [4, -1],
            [-1, -1],
            [-1, 0],
            [0, -1],
            [-1, 6],
        ],
    ]
};
// By the counts of the first two neighbors, 9 for intra prediction, 3 for no
// motion and 1 for a new vector.
const MODE_CONTEXTS: [u8; 19] = [2, 3, 4, 1, 3, 0, 0, 0, 0, 5, 5, 0, 5, 0, 0, 0, 0, 0, 6];
const INTRA_KIND: u8 = 9;

const NEAREST: usize = 0;
const NEAR: usize = 1;
const ZERO: usize = 2;
const NEW: usize = 3;

/// Kinds of transforms by the luma mode, 1 with sines in the columns, 2 with
/// sines in the rows and 3 with both.
pub(super) const KINDS: [u8; 10] = [0, 1, 2, 0, 3, 1, 2, 2, 1, 3];

/// Everything that is known about a block besides its coefficients.
#[derive(Clone, Copy, Default)]
pub(super) struct Block {
    /// Position in units of eight samples.
    pub row: u16,
    pub column: u16,
    pub size: u8,
    /// There are no coefficients.
    pub skip: bool,
    /// Transforms of luma and chroma.
    pub transforms: [u8; 2],
    pub segment: u8,
    pub filter: u8,
    pub references: [u8; 2],
    /// The vector is zero because of the mode.
    pub is_zero: bool,
    pub chroma_mode: u8,
    /// For each quarter.
    pub modes: [u8; 4],
    pub vectors: [[Vector; 2]; 4],
}

impl Block {
    pub fn is_inter(&self) -> bool {
        self.references[0] > 0
    }
}

/// The blocks of one row of superblocks in one column of tiles.
#[derive(Default)]
pub(super) struct Symbols {
    /// First column of the tiles.
    pub start: usize,
    pub blocks: Vec<Block>,
    /// Number of entries in `coefficients` for each transform.
    pub counts: Vec<u16>,
    /// Positions in the lower ten bits and values above.
    pub coefficients: Vec<u32>,
    /// The last lines that are needed from each reference of the same size,
    /// and whether there is one.
    pub lowest: [i32; 3],
    pub used: [bool; 3],
    pub lost: bool,
}

pub(super) const POSITION_BITS: u32 = 10;

/// Values for each eight by eight samples, stored in columns of superblocks.
pub(super) struct Grid<T> {
    pub columns: Vec<Arc<Growing<T>>>,
    /// Rows of superblocks.
    pub rows: Arc<Progress>,
}

/// What all tiles of a picture share.
pub(super) struct Frame {
    pub header: Header,
    /// Columns and rows of eight samples.
    pub size: [usize; 2],
    pub lossless: bool,
    /// By segment, luma or chroma, for DC and AC.
    pub steps: [[[i32; 2]; 2]; 8],
    pub pairs: Pairs,
    pub old_motion: Option<Arc<Grid<Motion>>>,
    pub old_segments: Option<Arc<Grid<u8>>>,
}

impl Frame {
    pub fn new(
        header: &Header,
        old_motion: Option<Arc<Grid<Motion>>>,
        old_segments: Option<Arc<Grid<u8>>>,
    ) -> Self {
        let q = &header.quantizer;
        let segments = &header.segmentation;
        let table = usize::from(header.shape.bit_depth > 8);
        let steps = std::array::from_fn(|segment| {
            let base = i16::from(q.base);
            let index = match segments.features[segment][0].filter(|_| segments.enabled) {
                Some(v) if segments.absolute => v,
                Some(v) => base + v,
                None => base,
            };
            let step = |table: &[i16; 256], delta: i8| {
                let index = index.clamp(0, 255) + i16::from(delta);
                i32::from(table[index.clamp(0, 255) as usize])
            };
            [
                [step(&DC_STEPS[table], q.luma_dc), step(&AC_STEPS[table], 0)],
                [
                    step(&DC_STEPS[table], q.chroma_dc),
                    step(&AC_STEPS[table], q.chroma_ac),
                ],
            ]
        });
        Self {
            header: header.clone(),
            size: header.shape.size.map(|v| (v as usize).div_ceil(8)),
            lossless: (q.base, q.luma_dc, q.chroma_dc, q.chroma_ac) == (0, 0, 0, 0),
            steps,
            pairs: Pairs::new(header.sign_bias),
            old_motion,
            old_segments,
        }
    }

    /// Rows or columns of superblocks where a tile begins.
    pub fn tile_start(&self, axis: usize, index: usize) -> usize {
        let blocks = self.size[axis].div_ceil(8);
        (index * blocks) >> self.header.tiles[axis]
    }

    fn feature(&self, segment: u8, index: usize) -> Option<i16> {
        let segments = &self.header.segmentation;
        segments.features[usize::from(segment)][index].filter(|_| segments.enabled)
    }
}

/// The probabilities of a picture and what else its compressed header has.
pub(super) struct Entropy {
    pub probabilities: Probabilities,
    pub modes: Modes,
}

/// Reads one column of tiles.
pub(super) struct Parser {
    frame: Arc<Frame>,
    // The data of each tile, from the first row to the last.
    tiles: Vec<Range<usize>>,
    tile: usize,
    bits: State,
    row: usize,
    // Columns of eight samples.
    start: usize,
    end: usize,
    above: Vec<Edge>,
    left: [Edge; 8],
    // Which transforms have coefficients, for each four samples.
    above_filled: [Vec<u8>; 3],
    left_filled: [[u8; 16]; 3],
    above_partitions: Vec<u8>,
    left_partitions: [u8; 8],
    // Motion of the last and of the current row of superblocks.
    motion: Vec<Motion>,
    segments: Vec<u8>,
    new_motion: Vec<Writer<Motion>>,
    new_segments: Vec<Writer<u8>>,
    pub counts: Box<Counts>,
    // How large the coefficients of the current transform are, in classes.
    classes: Box<[u8; 1024]>,
    symbols: Symbols,
}

impl Parser {
    /// The writers are for the columns of superblocks in the tile. There are
    /// none if nothing has to be kept.
    pub fn new(
        frame: Arc<Frame>,
        column: usize,
        tiles: Vec<Range<usize>>,
        new_motion: Vec<Writer<Motion>>,
        new_segments: Vec<Writer<u8>>,
    ) -> Self {
        let start = 8 * frame.tile_start(0, column);
        let end = (8 * frame.tile_start(0, column + 1)).min(frame.size[0]);
        let width = end.saturating_sub(start).next_multiple_of(8);
        Self {
            frame,
            tiles,
            tile: 0,
            bits: State::default(),
            row: 0,
            start,
            end,
            above: vec![Edge::default(); width],
            left: [Edge::default(); 8],
            above_filled: [2 * width, width, width].map(|n| vec![0; n]),
            left_filled: [[0; 16]; 3],
            above_partitions: vec![0; width],
            left_partitions: [0; 8],
            motion: vec![Motion::default(); 16 * width],
            segments: vec![0; 8 * width],
            new_motion,
            new_segments,
            counts: Box::default(),
            classes: Box::new([0; 1024]),
            symbols: Symbols::default(),
        }
    }

    /// Whether everything is there that the next row depends on.
    pub fn check(&self) -> Result<(), Blocked> {
        let row = self.row + 1;
        if let Some(old) = &self.frame.old_motion {
            old.rows.need(row)?;
        }
        if let Some(old) = &self.frame.old_segments {
            old.rows.need(row)?;
        }
        Ok(())
    }

    /// Read the next row of superblocks.
    pub fn read_row(&mut self, data: &[u8], entropy: &Entropy, symbols: Symbols) -> Symbols {
        self.symbols = symbols;
        let symbols = &mut self.symbols;
        symbols.start = self.start;
        symbols.blocks.clear();
        symbols.counts.clear();
        symbols.coefficients.clear();
        (symbols.lowest, symbols.used, symbols.lost) = ([0; 3], [false; 3], false);
        let row = self.row;
        while self.tile < self.tiles.len() && self.frame.tile_start(1, self.tile + 1) <= row {
            self.tile += 1;
        }
        let range = self.tiles.get(self.tile).cloned().unwrap_or(0..0);
        let data = &data[range];
        let mut bits = if self.frame.tile_start(1, self.tile) == row {
            let mut bits = Bits::new(data);
            // The first bit has no meaning, but has to be zero.
            self.symbols.lost |= bits.bit();
            bits
        } else {
            self.bits.resume(data)
        };
        self.segments.fill(0);
        self.left = [Edge::default(); 8];
        self.left_filled = [[0; 16]; 3];
        self.left_partitions = [0; 8];
        let mut reader = Reader {
            entropy,
            frame: &self.frame.clone(),
            bits: &mut bits,
        };
        let counts = !self.frame.header.error_resilient && !self.frame.header.parallel;
        for column in (self.start..self.end).step_by(8) {
            if reader.bits.is_exhausted() {
                self.symbols.lost = true;
                self.conceal(8 * row, column);
            } else if counts {
                self.partition::<true>(&mut reader, 8 * row, column, 3);
            } else {
                self.partition::<false>(&mut reader, 8 * row, column, 3);
            }
        }
        self.symbols.lost |= bits.is_exhausted();
        self.bits = bits.suspend();
        self.keep_row();
        self.row += 1;
        std::mem::take(&mut self.symbols)
    }

    /// Make everything available that later pictures use, after an error, too.
    pub fn publish_all(&mut self) {
        self.new_motion.iter_mut().for_each(Writer::publish_all);
        self.new_segments.iter_mut().for_each(Writer::publish_all);
    }

    fn width(&self) -> usize {
        self.above.len()
    }

    fn keep_row(&mut self) {
        fn copy<T: Copy>(writers: &mut [Writer<T>], from: &[T], width: usize) {
            for (column, writer) in writers.iter_mut().enumerate() {
                let (done, to) = writer.rest();
                for (to, from) in to.as_chunks_mut::<8>().0.iter_mut().zip(from.chunks(width)) {
                    to.copy_from_slice(&from[8 * column..][..8]);
                }
                writer.publish(done + 64);
            }
        }
        let width = self.width();
        if width == 0 {
            return;
        }
        let current = 8 * width;
        copy(&mut self.new_motion, &self.motion[current..], width);
        copy(&mut self.new_segments, &self.segments, width);
        self.motion.copy_within(current.., 0);
    }

    // Replace a superblock whose data is lost.
    fn conceal(&mut self, row: usize, column: usize) {
        let inter = !self.frame.header.is_intra();
        let block = Block {
            row: row as u16,
            column: column as u16,
            size: 12,
            skip: true,
            transforms: [3; 2],
            references: [u8::from(inter), 0],
            is_zero: true,
            ..Block::default()
        };
        self.finish(&block, false, 3);
    }

    fn partition<const COUNT: bool>(
        &mut self,
        reader: &mut Reader<'_, '_>,
        row: usize,
        column: usize,
        level: usize,
    ) {
        let [columns, rows] = self.frame.size;
        if row >= rows || column >= columns {
            return;
        }
        let half = (1 << level) >> 1;
        let at = column - self.start;
        let above = self.above_partitions[at] >> level & 1;
        let left = self.left_partitions[row & 7] >> level & 1;
        let context = 4 * level + usize::from(2 * left + above);
        let p = match self.frame.header.is_intra() {
            true => &KEY_PARTITIONS[context],
            false => &reader.entropy.probabilities.partitions[context],
        };
        let kind = match [row + half < rows, column + half < columns] {
            [true, true] => read_tree(reader.bits, FOUR, p),
            [false, true] => 1 + 2 * usize::from(reader.bits.read(p[1])),
            [true, false] => 2 + usize::from(reader.bits.read(p[2])),
            [false, false] => 3,
        };
        if COUNT {
            self.counts.partitions[context][kind] += 1;
        }
        if kind == 3 && level > 0 {
            for [y, x] in [[0, 0], [0, half], [half, 0], [half, half]] {
                self.partition::<COUNT>(reader, row + y, column + x, level - 1);
            }
            return;
        }
        let size = 3 * level + 3 - kind;
        self.block::<COUNT>(reader, row, column, size);
        if level > 0 {
            if kind == 1 && row + half < rows {
                self.block::<COUNT>(reader, row + half, column, size);
            }
            if kind == 2 && column + half < columns {
                self.block::<COUNT>(reader, row, column + half, size);
            }
        }
        let [above, left] = PARTITION_EDGES[size];
        let count = 1 << level;
        self.above_partitions[at..at + count].fill(above);
        self.left_partitions[row & 7..][..count].fill(left);
    }

    fn block<const COUNT: bool>(
        &mut self,
        reader: &mut Reader<'_, '_>,
        row: usize,
        column: usize,
        size: usize,
    ) {
        let at = column - self.start;
        let near = [self.above[at], self.left[row & 7]];
        let mut block = Block {
            row: row as u16,
            column: column as u16,
            size: size as u8,
            ..Block::default()
        };
        let frame = reader.frame;
        let is_intra = frame.header.is_intra();
        let mut predicted = false;
        if frame.header.segmentation.enabled {
            (block.segment, predicted) = self.segment(reader, &block, &near);
        }
        let probabilities = &reader.entropy.probabilities;
        block.skip = frame.feature(block.segment, 3).is_some() || {
            let context = usize::from(near[0].skip) + usize::from(near[1].skip);
            let skip = reader.bits.read(probabilities.skip[context]);
            if COUNT {
                self.counts.skip[context][usize::from(skip)] += 1;
            }
            skip
        };
        let is_inter = !is_intra
            && match frame.feature(block.segment, 2) {
                Some(reference) => reference != 0,
                None => {
                    let context = context::inter(&near);
                    let inter = reader.bits.read(probabilities.inter[context]);
                    if COUNT {
                        self.counts.inter[context][usize::from(inter)] += 1;
                    }
                    inter
                }
            };
        let modes = &reader.entropy.modes;
        let most = MOST_LUMA[size];
        let transform = if modes.choice && most > 0 && (!block.skip || !is_inter) {
            let context = context::transform(&near, most);
            let p = &probabilities.transforms[usize::from(most) - 1][context];
            let mut transform = 0;
            while transform < most && reader.bits.read(p[usize::from(transform)]) {
                transform += 1;
            }
            if COUNT {
                self.counts.transforms[usize::from(most) - 1][context][usize::from(transform)] += 1;
            }
            transform
        } else {
            most.min(modes.transform)
        };
        block.transforms = [transform, transform.min(MOST_CHROMA[size])];
        block.filter = 3;
        let mut kind = INTRA_KIND;
        if is_inter {
            kind = self.inter::<COUNT>(reader, &mut block, &near);
        } else if is_intra {
            Self::key_modes(reader.bits, &mut block, &near);
        } else {
            self.intra_modes::<COUNT>(reader, &mut block);
        }
        if block.skip {
            self.clear_filled(&block);
        } else {
            let counts = self.symbols.counts.len();
            let any = match (COUNT, frame.header.shape.bit_depth > 8) {
                (true, false) => self.coefficients::<true, 14>(reader, &block),
                (true, true) => self.coefficients::<true, 16>(reader, &block),
                (false, false) => self.coefficients::<false, 14>(reader, &block),
                (false, true) => self.coefficients::<false, 16>(reader, &block),
            };
            if is_inter && block.size >= EIGHT && !any {
                self.symbols.counts.truncate(counts);
                block.skip = true;
            }
        }
        block.is_zero = kind == 3;
        self.finish(&block, predicted, kind);
    }

    // Remember a block for those after it and for the reconstruction.
    fn finish(&mut self, block: &Block, predicted: bool, kind: u8) {
        let frame = &self.frame;
        let [w, h] = SIZES[usize::from(block.size)].map(usize::from);
        let (row, at) = (
            usize::from(block.row),
            usize::from(block.column) - self.start,
        );
        let [q1, q2, q3] = [1, 2, 3].map(|i| (block.modes[i], block.vectors[i]));
        let edge = Edge {
            known: true,
            skip: block.skip,
            transform: block.transforms[0],
            references: block.references,
            filter: block.filter,
            predicted,
            kind,
            modes: [q2.0, q3.0],
            vectors: [q2.1, q3.1],
        };
        self.above[at..at + w].fill(edge);
        self.left[row & 7..][..h].fill(Edge {
            modes: [q1.0, q3.0],
            vectors: [q1.1, q3.1],
            ..edge
        });
        if !frame.header.is_intra() {
            let motion = Motion {
                vectors: block.vectors[3],
                references: block.references,
            };
            let width = self.width();
            for y in 8 + (row & 7)..8 + (row & 7) + h {
                self.motion[y * width + at..][..w].fill(motion);
            }
        }
        for i in 0..2 {
            if block.references[i] == 0 {
                continue;
            }
            let reference = usize::from(block.references[i] - 1);
            let lowest = block.vectors.iter().map(|v| v[i].y).max().unwrap_or(0);
            let end = 8 * (row + h) as i32 + (i32::from(lowest) >> 3);
            let symbols = &mut self.symbols;
            let old = &mut symbols.lowest[reference];
            *old = if symbols.used[reference] {
                end.max(*old)
            } else {
                end
            };
            symbols.used[reference] = true;
        }
        self.symbols.blocks.push(*block);
    }

    fn segment(
        &mut self,
        reader: &mut Reader<'_, '_>,
        block: &Block,
        near: &[Edge; 2],
    ) -> (u8, bool) {
        let frame = reader.frame;
        let segments = &frame.header.segmentation;
        let [w, h] = SIZES[usize::from(block.size)].map(usize::from);
        let (row, column) = (usize::from(block.row), usize::from(block.column));
        let w = w.min(frame.size[0] - column);
        let h = h.min(frame.size[1] - row);
        let width = self.width();
        let at = |y: usize, x: usize| ((row & 7) + y) * width + column - self.start + x;
        let old = |y: usize, x: usize| {
            let Some(old) = &frame.old_segments else {
                return 0;
            };
            let column = old.columns[(column + x) >> 3].done();
            column[8 * (row + y) + ((x + usize::from(block.column)) & 7)]
        };
        let mut lowest = 7;
        for y in 0..h {
            for x in 0..w {
                let segment = old(y, x);
                lowest = segment.min(lowest);
                self.segments[at(y, x)] = segment;
            }
        }
        if !segments.update_map {
            // Pictures without inter prediction keep the map without using it.
            return (if frame.header.is_intra() { 0 } else { lowest }, false);
        }
        let mut predicted = false;
        if segments.temporal && !frame.header.is_intra() {
            let context = usize::from(near[0].predicted) + usize::from(near[1].predicted);
            predicted = reader.bits.read(segments.prediction[context]);
        }
        let segment = match predicted {
            true => lowest,
            false => read_tree(reader.bits, SEGMENTS, &segments.tree) as u8,
        };
        for y in 0..h {
            self.segments[at(y, 0)..][..w].fill(segment);
        }
        (segment, predicted)
    }

    fn key_modes(bits: &mut Bits<'_>, block: &mut Block, near: &[Edge; 2]) {
        each_part(block.size, |i, copies| {
            let above = match i < 2 {
                true => near[0].modes[i],
                false => block.modes[i - 2],
            };
            let left = match i & 1 {
                0 => near[1].modes[i / 2],
                _ => block.modes[i - 1],
            };
            let p = &KEY_LUMA_MODES[usize::from(above)][usize::from(left)];
            let mode = read_tree(bits, INTRA_MODES, p) as u8;
            copies.iter().for_each(|&i| block.modes[i] = mode);
        });
        let p = &KEY_CHROMA_MODES[usize::from(block.modes[3])];
        block.chroma_mode = read_tree(bits, INTRA_MODES, p) as u8;
    }

    fn intra_modes<const COUNT: bool>(&mut self, reader: &mut Reader<'_, '_>, block: &mut Block) {
        let probabilities = &reader.entropy.probabilities;
        let group = usize::from(MOST_LUMA[usize::from(block.size)]);
        each_part(block.size, |_, copies| {
            let mode = read_tree(reader.bits, INTRA_MODES, &probabilities.luma_modes[group]);
            if COUNT {
                self.counts.luma_modes[group][mode] += 1;
            }
            copies.iter().for_each(|&i| block.modes[i] = mode as u8);
        });
        let luma = usize::from(block.modes[3]);
        let mode = read_tree(reader.bits, INTRA_MODES, &probabilities.chroma_modes[luma]);
        if COUNT {
            self.counts.chroma_modes[luma][mode] += 1;
        }
        block.chroma_mode = mode as u8;
    }

    fn references<const COUNT: bool>(
        &mut self,
        reader: &mut Reader<'_, '_>,
        segment: u8,
        near: &[Edge; 2],
    ) -> [u8; 2] {
        let frame = reader.frame;
        if let Some(reference) = frame.feature(segment, 2) {
            return [reference.clamp(1, 3) as u8, 0];
        }
        let probabilities = &reader.entropy.probabilities;
        let counts = &mut self.counts;
        let bits = &mut *reader.bits;
        let pair = match reader.entropy.modes.prediction {
            Prediction::Single => false,
            Prediction::Pair => true,
            Prediction::Choice => {
                let context = context::compound(near, &frame.pairs);
                let pair = bits.read(probabilities.compound[context]);
                if COUNT {
                    counts.compound[context][usize::from(pair)] += 1;
                }
                pair
            }
        };
        if pair {
            let pairs = &frame.pairs;
            let context = context::pair(near, pairs);
            let bit = usize::from(bits.read(probabilities.pair[context]));
            if COUNT {
                counts.pair[context][bit] += 1;
            }
            let mut references = [pairs.variable[bit]; 2];
            references[pairs.at] = pairs.fixed;
            return references;
        }
        let context = context::single_first(near);
        let bit = bits.read(probabilities.single[context][0]);
        if COUNT {
            counts.single[context][0][usize::from(bit)] += 1;
        }
        if !bit {
            return [LAST, 0];
        }
        let context = context::single_second(near);
        let bit = bits.read(probabilities.single[context][1]);
        if COUNT {
            counts.single[context][1][usize::from(bit)] += 1;
        }
        [GOLDEN + u8::from(bit), 0]
    }

    // Returns what the mode counts for in the next contexts.
    fn inter<const COUNT: bool>(
        &mut self,
        reader: &mut Reader<'_, '_>,
        block: &mut Block,
        near: &[Edge; 2],
    ) -> u8 {
        let frame = reader.frame;
        let probabilities = &reader.entropy.probabilities;
        block.references = self.references::<COUNT>(reader, block.segment, near);
        let search = Search::new(self, frame, block, near);
        let context = usize::from(MODE_CONTEXTS[usize::from(search.kinds(self))]);
        let mode = |bits: &mut Bits<'_>, counts: &mut Counts| {
            let mode = read_tree(bits, INTER_MODES_TREE, &probabilities.inter_modes[context]);
            if COUNT {
                counts.inter_modes[context][mode] += 1;
            }
            mode
        };
        let small = block.size < EIGHT;
        let mut last = ZERO;
        let skips = frame.feature(block.segment, 3).is_some();
        if skips {
            // Small blocks are not allowed then.
            self.symbols.lost |= small;
        } else if !small {
            last = mode(reader.bits, &mut self.counts);
        }
        block.filter = match frame.header.filter {
            Filter::Switchable => {
                let context = context::filter(near);
                let filter = read_tree(reader.bits, THREE, &probabilities.filters[context]);
                if COUNT {
                    self.counts.filters[context][filter] += 1;
                }
                filter as u8
            }
            filter => filter as u8,
        };
        let precise = frame.header.high_precision;
        let count = 1 + usize::from(block.references[1] > 0);
        let mut lost = false;
        if !small {
            let mut vectors = [Vector::default(); 2];
            if last != ZERO {
                for i in 0..count {
                    let found = search.find(self, block.references[i], None, last == NEAR);
                    vectors[i] = found[usize::from(last == NEAR)].rounded(precise);
                }
            }
            if last == NEW {
                for v in &mut vectors[..count] {
                    lost |= self.vector::<COUNT>(reader, v);
                }
            }
            block.vectors = [vectors; 4];
        } else if !skips {
            let mut base = None;
            each_part(block.size, |part, copies| {
                last = mode(reader.bits, &mut self.counts);
                let mut vectors = [Vector::default(); 2];
                match last {
                    NEW => {
                        vectors = *base.get_or_insert_with(|| {
                            let mut base = [Vector::default(); 2];
                            for i in 0..count {
                                let found = search.find(self, block.references[i], None, false);
                                base[i] = found[0].rounded(precise);
                            }
                            base
                        });
                        for v in &mut vectors[..count] {
                            lost |= self.vector::<COUNT>(reader, v);
                        }
                    }
                    NEAREST | NEAR => {
                        for (i, vector) in vectors[..count].iter_mut().enumerate() {
                            *vector = search.part(self, block, i, part, last == NEAR);
                        }
                    }
                    _ => {}
                }
                copies.iter().for_each(|&i| block.vectors[i] = vectors);
            });
        }
        self.symbols.lost |= lost;
        match last {
            ZERO => 3,
            NEW => 1,
            _ => 0,
        }
    }

    // Add a difference to a vector. Returns whether the result is invalid.
    fn vector<const COUNT: bool>(&mut self, reader: &mut Reader<'_, '_>, v: &mut Vector) -> bool {
        let precise = reader.frame.header.high_precision && v.is_small();
        let p = &reader.entropy.probabilities;
        let counts = &mut self.counts;
        let joint = read_tree(reader.bits, FOUR, &p.joints);
        if COUNT {
            counts.joints[joint] += 1;
        }
        let mut read = |i: usize| {
            component::<COUNT>(reader.bits, &p.vectors[i], &mut counts.vectors[i], precise)
        };
        let y = if joint >= 2 { read(0) } else { 0 };
        let x = if joint & 1 == 1 { read(1) } else { 0 };
        let [y, x] = [i32::from(v.y) + y, i32::from(v.x) + x];
        *v = Vector {
            y: y as i16,
            x: x as i16,
        };
        y.abs().max(x.abs()) >= 1 << 14
    }

    fn clear_filled(&mut self, block: &Block) {
        let [w, h] = SIZES[usize::from(block.size)].map(usize::from);
        let at = usize::from(block.column) - self.start;
        let row = usize::from(block.row & 7);
        for plane in 0..3 {
            let scale = if plane == 0 { 2 } else { 1 };
            self.above_filled[plane][scale * at..][..scale * w].fill(0);
            self.left_filled[plane][scale * row..][..scale * h].fill(0);
        }
    }

    // Returns whether there are any.
    fn coefficients<const COUNT: bool, const BITS: usize>(
        &mut self,
        reader: &mut Reader<'_, '_>,
        block: &Block,
    ) -> bool {
        let mut has_some = false;
        let frame = reader.frame;
        let mut bits = reader.bits.local();
        let [w, h] = SIZES[usize::from(block.size)].map(usize::from);
        let at = usize::from(block.column) - self.start;
        let row = usize::from(block.row & 7);
        let visible = [
            w.min(frame.size[0] - usize::from(block.column)),
            h.min(frame.size[1] - usize::from(block.row)),
        ];
        let inter = usize::from(block.is_inter());
        for plane in 0..3 {
            let chroma = usize::from(plane > 0);
            let scale = 2 - chroma;
            let size = usize::from(block.transforms[chroma]);
            let step = 1 << size;
            let [columns, rows] = visible.map(|n| n * scale);
            let above = &mut self.above_filled[plane][scale * at..][..scale * w];
            let left = &mut self.left_filled[plane][scale * row..][..scale * h];
            let probabilities = &reader.entropy.probabilities.coefficients[size][chroma][inter];
            let counts = &mut self.counts.coefficients[size][chroma][inter];
            let steps = frame.steps[usize::from(block.segment)][chroma];
            let mut order = scan(size, 0);
            let by_mode = chroma == 0 && inter == 0 && !frame.lossless;
            for y in (0..rows).step_by(step) {
                for x in (0..columns).step_by(step) {
                    if by_mode {
                        let mode = block.modes[(y & 1) * 2 + (x & 1)];
                        order = scan(size, KINDS[usize::from(mode)].into());
                    }
                    let (above, left) = (&mut above[x..x + step], &mut left[y..y + step]);
                    let any = |v: &[u8]| usize::from(v.iter().fold(0, |a, b| a | b) != 0);
                    let context = any(above) + any(left);
                    let before = self.symbols.coefficients.len();
                    let count = tokens::<COUNT, BITS>(
                        &mut bits,
                        probabilities,
                        counts,
                        order,
                        size,
                        context,
                        steps,
                        &mut self.classes,
                        &mut self.symbols.coefficients,
                    );
                    let entries = self.symbols.coefficients.len() - before;
                    self.symbols.counts.push(entries as u16);
                    has_some |= count > 0;
                    let filled = u8::from(count > 0);
                    // Nothing is outside the picture.
                    for (i, v) in above.iter_mut().enumerate() {
                        *v = if x + i < columns { filled } else { 0 };
                    }
                    for (i, v) in left.iter_mut().enumerate() {
                        *v = if y + i < rows { filled } else { 0 };
                    }
                }
            }
        }
        *reader.bits = bits;
        has_some
    }
}

struct Reader<'a, 'b> {
    entropy: &'a Entropy,
    frame: &'a Frame,
    bits: &'a mut Bits<'b>,
}

// Call `f` for each part of a small block that has its own mode, with all
// quarters that the part covers. A larger block has one part.
fn each_part(size: u8, mut f: impl FnMut(usize, &[usize])) {
    match size {
        0 => (0..4).for_each(|i| f(i, &[i])),
        1 => (0..2).for_each(|i| f(i, &[i, i + 2])),
        2 => (0..2).for_each(|i| f(2 * i, &[2 * i, 2 * i + 1])),
        _ => f(0, &[0, 1, 2, 3]),
    }
}

fn component<const COUNT: bool>(
    bits: &mut Bits<'_>,
    p: &Component,
    counts: &mut ComponentCounts,
    precise: bool,
) -> i32 {
    let negative = bits.read(p.sign);
    let class = read_tree(bits, CLASSES, &p.classes);
    let (mut whole, base) = match class {
        0 => (usize::from(bits.read(p.first)), 0),
        _ => (0, 2 << (class + 2)),
    };
    for i in 0..class {
        let bit = usize::from(bits.read(p.bits[i]));
        whole |= bit << i;
        if COUNT {
            counts.bits[i][bit] += 1;
        }
    }
    let first = class == 0;
    let fraction = match first {
        true => read_tree(bits, FOUR, &p.first_fraction[whole]),
        false => read_tree(bits, FOUR, &p.fraction),
    };
    let last = !precise || bits.read(if first { p.first_precise } else { p.precise });
    let last = usize::from(last);
    if COUNT {
        counts.sign[usize::from(negative)] += 1;
        counts.classes[class] += 1;
        if first {
            counts.first[whole] += 1;
            counts.first_fraction[whole][fraction] += 1;
            counts.first_precise[last] += 1;
        } else {
            counts.fraction[fraction] += 1;
            counts.precise[last] += 1;
        }
    }
    let v = (base + (whole << 3 | fraction << 1 | last) + 1) as i32;
    if negative { -v } else { v }
}

const BANDS: [[u8; 22]; 2] = [
    [
        0, 1, 1, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 5, 5, 5, 5, 5, 5, 5, 5, 5,
    ],
    [
        0, 1, 1, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 5,
    ],
];

// Read the coefficients of one transform. Returns how many there are up to the
// last one that is not zero.
#[allow(clippy::too_many_arguments)]
#[inline]
fn tokens<const COUNT: bool, const BITS: usize>(
    bits: &mut Bits<'_>,
    probabilities: &[[[u8; 3]; 6]; 6],
    counts: &mut [[[u32; 5]; 6]; 6],
    order: &[Step],
    size: usize,
    mut context: usize,
    steps: [i32; 2],
    // Only what this call has written is read.
    sizes: &mut [u8; 1024],
    out: &mut Vec<u32>,
) -> usize {
    const HIGH: [u8; 16] = [
        255, 255, 254, 254, 254, 252, 249, 243, 230, 196, 177, 153, 140, 133, 130, 129,
    ];
    fn value(bits: &mut Bits<'_>, p: &[u8]) -> i32 {
        p.iter().fold(0, |v, &p| v << 1 | i32::from(bits.read(p)))
    }
    let bands = &BANDS[usize::from(size > 0)];
    let shift = u32::from(size == 3);
    let next = |sizes: &[u8; 1024], i: usize| match order.get(i) {
        Some(step) => {
            let [a, b] = step.near.map(|at| sizes[usize::from(at) & 1023]);
            usize::from((1 + a + b) >> 1)
        }
        None => 0,
    };
    let mut step = steps[0];
    let mut i = 0;
    while i < order.len() {
        let mut band = usize::from(bands[i.min(21)]);
        let mut p = &probabilities[band][context];
        if COUNT {
            counts[band][context][4] += 1;
        }
        if !bits.read(p[0]) {
            if COUNT {
                counts[band][context][3] += 1;
            }
            break;
        }
        while !bits.read(p[1]) {
            if COUNT {
                counts[band][context][0] += 1;
            }
            step = steps[1];
            sizes[usize::from(order[i].at) & 1023] = 0;
            i += 1;
            if i >= order.len() {
                return i;
            }
            context = next(sizes, i);
            band = usize::from(bands[i.min(21)]);
            p = &probabilities[band][context];
        }
        let large = bits.read(p[2]);
        if COUNT {
            counts[band][context][1 + usize::from(large)] += 1;
        }
        let (v, measure) = if !large {
            (1, 1)
        } else {
            let p = &PARETO[usize::from(p[2].max(1)) - 1];
            if !bits.read(p[0]) {
                match bits.read(p[1]) {
                    false => (2, 2),
                    true => (3 + i32::from(bits.read(p[2])), 3),
                }
            } else if !bits.read(p[3]) {
                match bits.read(p[4]) {
                    false => (5 + value(bits, &[159]), 4),
                    true => (7 + value(bits, &[165, 145]), 4),
                }
            } else if !bits.read(p[5]) {
                match bits.read(p[6]) {
                    false => (11 + value(bits, &[173, 148, 140]), 5),
                    true => (19 + value(bits, &[176, 155, 140, 135]), 5),
                }
            } else if !bits.read(p[7]) {
                (35 + value(bits, &[180, 157, 141, 134, 130]), 5)
            } else {
                (67 + value(bits, &HIGH[16 - BITS..]), 5)
            }
        };
        let at = order[i].at;
        sizes[usize::from(at) & 1023] = measure;
        let v = v.wrapping_mul(step) >> shift;
        let v = if bits.bit() { -v } else { v };
        out.push((v << POSITION_BITS) as u32 | u32::from(at));
        step = steps[1];
        i += 1;
        context = next(sizes, i);
    }
    i
}

/// Search for vectors in the neighborhood of a block.
struct Search {
    // Neighbors inside the tile, relative to the block.
    near: [Option<[i8; 2]>; 8],
    // Position in the motion of the tile.
    at: usize,
    old: Option<Motion>,
    sign_bias: [bool; 4],
    // Edges of the first two neighbors, if they are known.
    edges: [Option<Edge>; 2],
    // Limits of the vectors, vertical and horizontal.
    least: [i32; 2],
    most: [i32; 2],
}

impl Search {
    fn new(parser: &Parser, frame: &Frame, block: &Block, near: &[Edge; 2]) -> Self {
        let (row, column) = (i32::from(block.row), i32::from(block.column));
        let [columns, rows] = frame.size.map(|n| n as i32);
        let [w, h] = SIZES[usize::from(block.size)].map(i32::from);
        let places = NEIGHBORS[usize::from(block.size)].map(|[y, x]| {
            let (y_at, x_at) = (row + i32::from(y), column + i32::from(x));
            let inside =
                y_at >= 0 && y_at < rows && x_at >= parser.start as i32 && x_at < parser.end as i32;
            inside.then_some([y, x])
        });
        let old = frame.old_motion.as_ref().map(|old| {
            let column = old.columns[usize::from(block.column >> 3)].done();
            column[8 * usize::from(block.row) + usize::from(block.column & 7)]
        });
        let [last, golden, alternate] = frame.header.sign_bias;
        let edges = [0, 1].map(|i| {
            let place = places[i]?;
            Some(near[usize::from(place[1] < 0)])
        });
        let border = 128;
        Self {
            near: places,
            at: (8 + usize::from(block.row & 7)) * parser.width() + usize::from(block.column)
                - parser.start,
            old,
            sign_bias: [false, last, golden, alternate],
            edges,
            least: [-64 * row - border, -64 * column - border],
            most: [
                64 * (rows - h - row) + border,
                64 * (columns - w - column) + border,
            ],
        }
    }

    // What the modes of the first two neighbors count for.
    fn kinds(&self, parser: &Parser) -> u8 {
        let kind = |place: &Option<[i8; 2]>| match *place {
            Some([y, x]) if x < 0 => {
                let row = (self.at / parser.width()) as i32 + i32::from(y);
                parser.left[row as usize & 7].kind
            }
            Some([_, x]) => {
                let at = (self.at % parser.width()) as i32 + i32::from(x);
                parser.above[at as usize].kind
            }
            None => 0,
        };
        self.near[..2].iter().map(kind).sum()
    }

    /// The nearest vector, and with `both` another one. With a part, small
    /// neighbors are considered in more detail.
    fn find(&self, parser: &Parser, reference: u8, part: Option<usize>, both: bool) -> [Vector; 2] {
        let mut found = [Vector::default(); 2];
        self.collect(parser, reference, part, both, &mut found);
        found.map(|v| Vector {
            y: i32::from(v.y).clamp(self.least[0], self.most[0]) as i16,
            x: i32::from(v.x).clamp(self.least[1], self.most[1]) as i16,
        })
    }

    fn collect(
        &self,
        parser: &Parser,
        reference: u8,
        part: Option<usize>,
        both: bool,
        found: &mut [Vector; 2],
    ) {
        let mut any = false;
        // Returns whether the search is over.
        let mut add = |v: Vector| {
            if !any {
                any = true;
                found[0] = v;
                return !both;
            }
            if v != found[0] {
                found[1] = v;
                return true;
            }
            false
        };
        let width = parser.width() as isize;
        let motion = |[y, x]: [i8; 2]| {
            let at = self.at as isize + isize::from(y) * width + isize::from(x);
            &parser.motion[at as usize]
        };
        let same = |references: [u8; 2]| references.iter().position(|&r| r == reference);
        let mut first = 0;
        if let Some(part) = part {
            first = 2;
            for (edge, place) in self.edges.iter().zip(&self.near) {
                let (Some(edge), Some(place)) = (edge, place) else {
                    continue;
                };
                // The half next to the part.
                let half = if place[1] < 0 { part / 2 } else { part & 1 };
                if let Some(i) = same(edge.references)
                    && add(edge.vectors[half][i])
                {
                    return;
                }
            }
        }
        for place in self.near[first..].iter().flatten() {
            let motion = motion(*place);
            if let Some(i) = same(motion.references)
                && add(motion.vectors[i])
            {
                return;
            }
        }
        if let Some(old) = &self.old
            && let Some(i) = same(old.references)
            && add(old.vectors[i])
        {
            return;
        }
        // Vectors to other pictures, turned around if those are on the other
        // side in time.
        let others = self.near.iter().flatten().map(|place| motion(*place));
        for motion in others.chain(&self.old) {
            let [a, b] = motion.references;
            let turned = |i: usize| {
                let bias = |r: u8| self.sign_bias[usize::from(r & 3)];
                match bias(motion.references[i]) == bias(reference) {
                    true => motion.vectors[i],
                    false => motion.vectors[i].negated(),
                }
            };
            if a > 0 && a != reference && add(turned(0)) {
                return;
            }
            if b > 0 && b != reference && motion.vectors[0] != motion.vectors[1] && add(turned(1)) {
                return;
            }
        }
    }

    // The vector for a part of a small block. The parts before it count, too.
    fn part(&self, parser: &Parser, block: &Block, i: usize, part: usize, other: bool) -> Vector {
        let reference = block.references[i];
        let known = |part: usize| block.vectors[part][i];
        if part == 0 {
            return self.find(parser, reference, Some(0), other)[usize::from(other)];
        }
        let nearest = known(if part == 3 { 2 } else { 0 });
        if !other {
            return nearest;
        }
        let before = (part == 3).then(|| [known(1), known(0)]);
        before
            .into_iter()
            .flatten()
            .chain(self.find(parser, reference, Some(part), true))
            .find(|&v| v != nearest)
            .unwrap_or_default()
    }
}

//! The jobs for one picture.
//!
//! With several threads, each column of tiles is read by a job of its own, and
//! another one reconstructs the picture row by row. Otherwise one job does
//! both for each row of superblocks.
use super::{
    Sample,
    filter::{Masks, Strengths},
    parse::{Entropy, Frame, Grid, Motion, Parser, Symbols},
    probability::{Counts, Probabilities},
    reconstruct::{Scale, Source, Target},
};
use crate::{
    bits::Bits,
    growing::Writer,
    job::{Blocked, Completion, Job, Progress, Runner, lock},
    picture::{Planes, Reference},
};
use std::{
    ops::Range,
    sync::{Arc, Mutex, OnceLock},
};
use wmedia_core::{Bytes, decode::Outcome};

/// A value that others wait for.
pub(super) struct Promise<T> {
    ready: Arc<Progress>,
    value: OnceLock<T>,
}

impl<T> Default for Promise<T> {
    fn default() -> Self {
        Self {
            ready: Arc::default(),
            value: OnceLock::new(),
        }
    }
}

impl<T> Promise<T> {
    pub fn kept(value: T) -> Self {
        let promise = Self::default();
        promise.set(value, &Runner::default());
        promise
    }

    /// Only the first value counts.
    fn set(&self, value: T, runner: &Runner) {
        let _ = self.value.set(value);
        self.ready.reach(1, runner);
    }

    fn need(&self) -> Result<Option<&T>, Blocked> {
        self.ready.need(1)?;
        Ok(self.value.get())
    }
}

/// The samples of a picture.
pub(super) enum Samples {
    Eight(Arc<Planes<u8>>),
    Ten(Arc<Planes<u16>>),
}

/// Access to the samples of one depth.
pub(super) trait Depth: Sample {
    fn planes(samples: &Samples) -> Option<&Planes<Self>>;
}

impl Depth for u8 {
    fn planes(samples: &Samples) -> Option<&Planes<u8>> {
        match samples {
            Samples::Eight(planes) => Some(planes),
            Samples::Ten(_) => None,
        }
    }
}

impl Depth for u16 {
    fn planes(samples: &Samples) -> Option<&Planes<u16>> {
        match samples {
            Samples::Ten(planes) => Some(planes),
            Samples::Eight(_) => None,
        }
    }
}

pub(crate) struct Picture {
    pub(super) samples: Samples,
    /// Visible size.
    pub(super) size: [u32; 2],
    /// Lines of luma that are done, and half as many of chroma.
    pub(super) lines: Arc<Progress>,
    pub(super) completion: Completion,
}

/// What the jobs of a picture share.
pub(super) struct Work {
    pub frame: Arc<Frame>,
    /// The picture from its uncompressed header on.
    pub data: Bytes,
    pub context: Arc<Promise<Probabilities>>,
    /// Where the probabilities go if the picture keeps them.
    pub new_context: Option<Arc<Promise<Probabilities>>>,
    /// The picture before this one is a keyframe.
    pub after_key: bool,
    pub runner: Runner,
    /// Rows of superblocks that are read in each column of tiles.
    pub columns: Vec<Arc<Progress>>,
    /// Progress of what later pictures use of all columns together.
    pub grids: Vec<Arc<Progress>>,
    pub recycled: Arc<Mutex<Vec<Symbols>>>,
    pub shared: Mutex<Shared>,
    pub entropy: Promise<Option<Entropy>>,
}

/// Results of the columns of tiles.
#[derive(Default)]
pub(super) struct Shared {
    /// Waiting for the reconstruction, by row and column.
    pub rows: Vec<Option<Symbols>>,
    /// Rows that each column has read.
    pub read: Vec<usize>,
    /// Columns that are not complete.
    pub open: usize,
    pub counts: Box<Counts>,
    pub lost: bool,
}

// More rows are not kept for later pictures.
const MOST_RECYCLED: usize = 512;

impl Work {
    fn rows(&self) -> usize {
        self.frame.size[1].div_ceil(8)
    }

    // Read the compressed header.
    fn read_header(&self) -> Result<(), Blocked> {
        if self.entropy.value.get().is_some() {
            return Ok(());
        }
        let Some(context) = self.context.need()? else {
            return Ok(());
        };
        let header = &self.frame.header;
        let start = usize::from(header.bytes);
        let end = start + usize::from(header.compressed_bytes);
        let data = self.data.get(start..end).unwrap_or_default();
        let mut bits = Bits::new(data);
        let marker = bits.bit();
        let mut probabilities = context.clone();
        let modes = probabilities.read(&mut bits, header, self.frame.lossless);
        if marker || bits.is_exhausted() {
            lock(&self.shared).lost = true;
        }
        if (header.parallel || header.error_resilient)
            && let Some(new) = &self.new_context
        {
            new.set(probabilities.clone(), &self.runner);
        }
        let entropy = Entropy {
            probabilities,
            modes,
        };
        self.entropy.set(Some(entropy), &self.runner);
        Ok(())
    }

    // Keep the promises, whatever happened.
    fn finish_header(&self) {
        self.entropy.set(None, &self.runner);
    }

    fn entropy(&self) -> Option<&Entropy> {
        self.entropy.value.get()?.as_ref()
    }

    // Read the next row of a column.
    fn read_row(&self, parser: &mut Parser, column: usize, row: usize) -> Result<(), Blocked> {
        parser.check()?;
        let Some(entropy) = self.entropy() else {
            return Ok(());
        };
        let old = lock(&self.recycled).pop().unwrap_or_default();
        let symbols = parser.read_row(&self.data, entropy, old);
        lock(&self.shared).rows[row * self.columns.len() + column] = Some(symbols);
        self.reach(column, row + 1);
        Ok(())
    }

    fn reach(&self, column: usize, rows: usize) {
        let least = {
            let read = &mut lock(&self.shared).read;
            read[column] = rows;
            read.iter().copied().min().unwrap_or(rows)
        };
        for grid in &self.grids {
            grid.reach(least, &self.runner);
        }
        self.columns[column].reach(rows, &self.runner);
    }

    fn finish_column(&self, parser: &mut Parser, column: usize) {
        parser.publish_all();
        let all = {
            let mut shared = lock(&self.shared);
            shared.counts.add(&parser.counts);
            shared.open -= 1;
            shared.open == 0
        };
        // First the probabilities, because more depends on them.
        if all && let Some(new) = &self.new_context {
            let header = &self.frame.header;
            let old = self.context.value.get();
            let probabilities = match (self.entropy(), old) {
                (Some(entropy), Some(old)) => {
                    let mut probabilities = entropy.probabilities.clone();
                    if !header.parallel && !header.error_resilient {
                        let counts = &lock(&self.shared).counts;
                        let choice = entropy.modes.choice;
                        probabilities.adapt(old, counts, header, choice, self.after_key);
                    }
                    probabilities
                }
                (_, Some(old)) => old.clone(),
                _ => Probabilities::default(),
            };
            new.set(probabilities, &self.runner);
        }
        self.reach(column, usize::MAX);
    }
}

/// Reads the compressed header and starts the jobs for the tiles.
pub(super) struct ReadHeader {
    pub work: Arc<Work>,
    pub parsers: Vec<Parser>,
}

impl Job for ReadHeader {
    fn advance(&mut self) -> Result<(), Blocked> {
        self.work.read_header()
    }

    fn finish(self: Box<Self>, _: bool) {
        self.work.finish_header();
        for (column, parser) in self.parsers.into_iter().enumerate() {
            self.work.runner.run(Box::new(ReadTiles {
                work: self.work.clone(),
                parser,
                column,
                row: 0,
            }));
        }
    }
}

/// Reads a column of tiles.
struct ReadTiles {
    work: Arc<Work>,
    parser: Parser,
    column: usize,
    row: usize,
}

impl Job for ReadTiles {
    fn advance(&mut self) -> Result<(), Blocked> {
        while self.row < self.work.rows() {
            self.work
                .read_row(&mut self.parser, self.column, self.row)?;
            self.row += 1;
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>, _: bool) {
        self.work.finish_column(&mut self.parser, self.column);
    }
}

/// Reconstruction of a picture. The writers go first, so that the memory is
/// free with the picture.
pub(super) struct Reconstruction<S: Depth> {
    pub planes: [Writer<S>; 3],
    pub picture: Arc<Picture>,
    pub references: [Option<Arc<Picture>>; 3],
    pub work: Arc<Work>,
    /// Columns of tiles that no other job reads.
    pub parsers: Vec<Parser>,
    strides: [usize; 3],
    strengths: Strengths,
    above: [Vec<S>; 3],
    masks: Vec<Masks>,
    coefficients: Box<[S::Coefficient; 1024]>,
    row: usize,
    // Columns that are read in this row.
    read: usize,
    symbols: Vec<Symbols>,
    lost: bool,
    missing: bool,
    used: [bool; 3],
}

impl<S: Depth> Reconstruction<S> {
    pub fn new(
        planes: [Writer<S>; 3],
        strides: [usize; 3],
        picture: Arc<Picture>,
        references: [Option<Arc<Picture>>; 3],
        work: Arc<Work>,
        parsers: Vec<Parser>,
    ) -> Self {
        Self {
            planes,
            picture,
            references,
            parsers,
            strides,
            strengths: Strengths::new(&work.frame),
            above: strides.map(|stride| vec![S::GRAY; stride]),
            masks: vec![Masks::default(); work.frame.size[0].div_ceil(8)],
            coefficients: Box::new([S::Coefficient::default(); 1024]),
            row: 0,
            read: 0,
            symbols: Vec::new(),
            lost: false,
            missing: false,
            used: [false; 3],
            work,
        }
    }

    // Get the symbols of the row.
    fn read(&mut self) -> Result<(), Blocked> {
        let columns = self.work.columns.len();
        if !self.parsers.is_empty() {
            self.work.read_header()?;
        }
        while self.read < columns {
            match self.parsers.get_mut(self.read) {
                Some(parser) => self.work.read_row(parser, self.read, self.row)?,
                None => self.work.columns[self.read].need(self.row + 1)?,
            }
            self.read += 1;
        }
        if self.symbols.is_empty() {
            let mut shared = lock(&self.work.shared);
            for symbols in &mut shared.rows[self.row * columns..][..columns] {
                match symbols.take() {
                    Some(symbols) => self.symbols.push(symbols),
                    None => self.lost = true,
                }
            }
        }
        Ok(())
    }

    // Whether everything is done that the row is predicted from.
    fn check_references(&self) -> Result<(), Blocked> {
        for (i, picture) in self.references.iter().enumerate() {
            let Some(picture) = picture else {
                continue;
            };
            let height = picture.size[1] as i32;
            if picture.lines.has(height as usize) {
                continue;
            }
            let lowest = self
                .symbols
                .iter()
                .filter(|s| s.used[i])
                .map(|s| s.lowest[i])
                .max();
            if let Some(lowest) = lowest {
                let lines = match picture.size == self.work.frame.header.shape.size {
                    // The chroma filter reads four samples more, and vectors
                    // have fractions.
                    true => (lowest + 10).clamp(1, height),
                    false => height,
                };
                picture.lines.need(lines as usize)?;
            }
        }
        Ok(())
    }

    fn finish_row(&mut self) {
        let frame = &*self.work.frame;
        let (row, strides) = (self.row, self.strides);
        let [y, cb, cr] = &mut self.planes;
        let [(a, y), (b, cb), (c, cr)] = [y.rest(), cb.rest(), cr.rest()];
        let lines = [64, 32, 32];
        let done = [a, b, c];
        let start = [0, 1, 2].map(|i| lines[i] * row * strides[i] - done[i]);
        let sources = self.references.each_ref().map(|reference| {
            let picture = reference.as_ref()?;
            let planes = S::planes(&picture.samples)?;
            let size = frame.header.shape.size;
            if !wmedia_vp9::valid_reference(size, picture.size) {
                return None;
            }
            Some(Source {
                planes: [0, 1, 2].map(|i| Reference {
                    data: planes.plane(i),
                    stride: planes.layout().stride(i),
                    size: picture
                        .size
                        .map(|v| (v as usize).div_ceil(if i > 0 { 2 } else { 1 })),
                }),
                scale: Scale::new(size, picture.size),
            })
        });
        for symbols in &self.symbols {
            self.lost |= symbols.lost;
            for i in 0..3 {
                self.used[i] |= symbols.used[i];
                self.missing |= symbols.used[i] && sources[i].is_none();
            }
        }
        let filters = frame.header.loop_filter.level > 0;
        let mut target = Target {
            planes: [y, cb, cr],
            start,
            strides,
            kernels: S::kernels(),
            frame,
            above: &self.above,
            sources,
            coefficients: &mut self.coefficients,
        };
        if filters {
            self.masks.fill(Masks::default());
        }
        for symbols in &self.symbols {
            target.blocks(symbols);
            if filters {
                for block in &symbols.blocks {
                    let masks = &mut self.masks[usize::from(block.column / 8)];
                    masks.add(block, frame, &self.strengths);
                }
            }
        }
        let mut planes = target.planes;
        let last = row + 1 == self.work.rows();
        if !last {
            for (i, above) in self.above.iter_mut().enumerate() {
                let line = start[i] + (lines[i] - 1) * strides[i];
                above.copy_from_slice(&planes[i][line..][..strides[i]]);
            }
        }
        if filters {
            for (column, masks) in self.masks.iter().enumerate() {
                let start = [0, 1, 2].map(|i| start[i] + column * lines[i]);
                masks.apply(S::kernels(), &self.strengths, &mut planes, strides, start);
            }
        }
        let mut recycled = lock(&self.work.recycled);
        if recycled.len() < MOST_RECYCLED {
            recycled.append(&mut self.symbols);
        }
        drop(recycled);
        self.symbols.clear();
        if last {
            return;
        }
        // The next filter still changes up to eight lines of each plane.
        let margin = if filters { 8 } else { 0 };
        for (i, plane) in self.planes.iter_mut().enumerate() {
            plane.publish(((row + 1) * lines[i] - margin) * strides[i]);
        }
        let ready = 64 * (row + 1) - 2 * margin;
        self.picture.lines.reach(ready, &self.work.runner);
    }
}

impl<S: Depth> Job for Reconstruction<S> {
    fn advance(&mut self) -> Result<(), Blocked> {
        while self.row < self.work.rows() {
            self.read()?;
            self.check_references()?;
            self.finish_row();
            self.row += 1;
            self.read = 0;
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>, failed: bool) {
        if !self.parsers.is_empty() {
            self.work.finish_header();
        }
        for (column, parser) in self.parsers.iter_mut().enumerate() {
            self.work.finish_column(parser, column);
        }
        self.planes.iter_mut().for_each(Writer::publish_all);
        let references = self.work.frame.header.references;
        let mut used: Vec<u32> = (0..3)
            .filter(|&i| self.used[i])
            .map(|i| references[i].into())
            .collect();
        used.dedup();
        let lost = self.lost || failed || lock(&self.work.shared).lost;
        let outcome = Outcome {
            lost,
            missing: self.missing,
            used,
            ..Outcome::default()
        };
        let Self { picture, work, .. } = *self;
        picture.completion.set(outcome, &work.runner);
        picture.lines.reach(usize::MAX, &work.runner);
    }
}

/// The data of all tiles, first by column, then by row, and whether some of
/// it is gone.
pub(super) fn tiles(frame: &Frame, data: &[u8]) -> (Vec<Vec<Range<usize>>>, bool) {
    let header = &frame.header;
    let [columns, rows] = header.tiles.map(|n| 1usize << n);
    let mut tiles = vec![Vec::with_capacity(rows); columns];
    let mut at = usize::from(header.bytes) + usize::from(header.compressed_bytes);
    let mut lost = false;
    for row in 0..rows {
        for (column, tiles) in tiles.iter_mut().enumerate() {
            let rest = data.get(at..).unwrap_or_default();
            // All tiles but the last one begin with their size.
            let size = if (row, column) == (rows - 1, columns - 1) {
                rest.len()
            } else {
                at += 4;
                match rest.split_first_chunk() {
                    Some((size, rest)) => {
                        let size = u32::from_be_bytes(*size) as usize;
                        lost |= size > rest.len();
                        size.min(rest.len())
                    }
                    None => 0,
                }
            };
            lost |= size == 0;
            let start = at.min(data.len());
            tiles.push(start..start + size);
            at = start + size;
        }
    }
    (tiles, lost)
}

/// Memory for values that later pictures use, and its writers.
pub(super) fn grid<T: Copy + Default>(size: [usize; 2]) -> (Grid<T>, Vec<Writer<T>>) {
    let [columns, rows] = size.map(|n| n.div_ceil(8));
    let start = |_| crate::growing::Growing::start(None, 64 * rows, T::default());
    let writers: Vec<Writer<T>> = (0..columns).map(start).collect();
    let grid = Grid {
        columns: writers.iter().map(|w| w.buffer().clone()).collect(),
        rows: Arc::default(),
    };
    (grid, writers)
}

pub(super) type MotionGrid = Option<Arc<Grid<Motion>>>;

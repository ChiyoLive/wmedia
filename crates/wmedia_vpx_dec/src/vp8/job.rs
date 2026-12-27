//! Decoding of one picture, row by row.
use super::{
    header::Header,
    modes::{self, Around, Mb},
    reconstruct::{Above, Target},
    tokens::{self, Coefficients, Context},
};
use crate::{
    bits::State,
    growing::{Growing, Writer},
    job::{Blocked, Completion, Job, Progress, Runner},
    picture::{Bytewise, Layout, Planes},
};
use std::sync::Arc;
use wmedia_core::{Bytes, decode::Outcome};
use wmedia_dsp::vp8::{Limits, Vp8Fns};

pub(crate) struct Picture {
    pub planes: Planes<u8>,
    /// Lines of luma that are done, and half as many of chroma.
    pub lines: Arc<Progress>,
    pub completion: Completion,
}

impl Bytewise for Picture {
    fn planes(&self) -> &Planes<u8> {
        &self.planes
    }
}

/// Segments of the macroblocks. They last until a later picture has new ones.
pub(crate) struct Map {
    pub segments: Arc<Growing<u8>>,
    pub rows: Arc<Progress>,
}

/// What the loop filter does with a macroblock.
#[derive(Clone, Copy, Default)]
struct Filtered {
    limits: Option<[Limits; 2]>,
    inner: bool,
}

/// Decoding of a picture. The writers go first, so that the memory is free
/// with the picture.
pub(crate) struct Decoding {
    planes: [Writer<u8>; 3],
    new_map: Option<(Writer<u8>, Arc<Progress>)>,
    picture: Arc<Picture>,
    old_map: Option<Arc<Map>>,
    references: Option<[Arc<Picture>; 3]>,
    header: Header,
    data: Bytes,
    kernels: &'static Vp8Fns,
    runner: Runner,
    layout: Layout,

    modes: State,
    tokens: Vec<State>,
    // The last and the current row, each with one macroblock outside.
    rows: [Vec<Mb>; 2],
    contexts: Vec<Context>,
    above: Above,
    filtered: Vec<Filtered>,
    coefficients: Box<Coefficients>,
    row: usize,
    // The modes of the row are known.
    parsed: bool,
    lost: bool,
    used: [bool; 3],
}

/// What a picture is decoded from.
pub(crate) struct Input {
    pub header: Header,
    pub data: Bytes,
    pub old_map: Option<Arc<Map>>,
    pub references: Option<[Arc<Picture>; 3]>,
}

impl Decoding {
    pub fn new(
        input: Input,
        picture: Arc<Picture>,
        planes: [Writer<u8>; 3],
        new_map: Option<(Writer<u8>, Arc<Progress>)>,
        kernels: &'static Vp8Fns,
        runner: Runner,
    ) -> Self {
        let Input {
            header,
            data,
            old_map,
            references,
        } = input;
        let layout = picture.planes.layout();
        let width = layout.width / 16;
        let partitions = header.partitions[1..].iter();
        Self {
            planes,
            new_map,
            picture,
            old_map,
            references,
            modes: header.modes,
            tokens: partitions.map(|p| State::new(&data[p.clone()])).collect(),
            header,
            data,
            kernels,
            runner,
            layout,
            rows: [(); 2].map(|_| vec![Mb::default(); width + 1]),
            contexts: vec![Context::default(); width],
            above: Above::new(layout),
            filtered: vec![Filtered::default(); width],
            coefficients: Box::new(Coefficients {
                blocks: [[0; 16]; 25],
                rich: 0,
            }),
            row: 0,
            parsed: false,
            lost: false,
            used: [false; 3],
        }
    }

    fn read_modes(&mut self) {
        let (header, row) = (&self.header, self.row);
        let width = self.layout.width / 16;
        let height = self.layout.height / 16;
        let data = &self.data[header.partitions[0].clone()];
        let bits = &mut self.modes.resume(data);
        let old = self.old_map.as_ref().map(|m| m.segments.done());
        let mut new = self.new_map.as_mut().map(|(map, _)| map.rest().1);
        let [above, current] = &mut self.rows;
        std::mem::swap(above, current);
        // Vectors may point outside by a macroblock.
        let limit = |at: usize| -128 * (at as i32 + 1);
        for x in 0..width {
            let (left, rest) = current.split_at_mut(x + 1);
            let mb = &mut rest[0];
            let around = Around {
                left: &left[x],
                above: &above[x + 1],
                above_left: &above[x],
                least: [limit(x), limit(row)],
                most: [-limit(width - 1 - x), -limit(height - 1 - row)],
            };
            let segment = old.map_or(0, |old| old[row * width + x]);
            modes::read(header, bits, around, segment, mb);
            if bits.is_exhausted() {
                self.lost = true;
                if !header.key {
                    mb.conceal();
                }
            }
            if let Some(new) = &mut new {
                new[x] = mb.segment;
            }
            if mb.reference > 0 {
                self.used[usize::from(mb.reference - 1)] = true;
            }
        }
        self.modes = bits.suspend();
        if let Some((map, rows)) = &mut self.new_map {
            map.publish((row + 1) * width);
            rows.reach(row + 1, &self.runner);
        }
    }

    // Whether everything is done that the row is predicted from.
    fn check_references(&self) -> Result<(), Blocked> {
        let Some(references) = &self.references else {
            return Ok(());
        };
        let height = self.layout.height;
        if references.iter().all(|r| r.lines.has(height)) {
            return Ok(());
        }
        let mut lowest = [i32::MIN; 3];
        for mb in &self.rows[1][1..] {
            if mb.reference == 0 {
                continue;
            }
            let lowest = &mut lowest[usize::from(mb.reference - 1)];
            *lowest = mb.lowest().max(*lowest);
        }
        // The chroma filter reads three samples more, which are six lines.
        let end = 16 * (self.row as i32 + 1) + 8;
        for (picture, lowest) in references.iter().zip(lowest) {
            if lowest > i32::MIN {
                let lines = (end + (lowest >> 3)).clamp(2, height as i32);
                picture.lines.need(lines as usize)?;
            }
        }
        Ok(())
    }

    fn finish_row(&mut self) {
        let (row, layout, header) = (self.row, self.layout, &self.header);
        let [y, cb, cr] = &mut self.planes;
        let [(a, y), (b, cb), (c, cr)] = [y.rest(), cb.rest(), cr.rest()];
        let start = [
            16 * row * layout.stride(0) - a,
            8 * row * layout.stride(1) - b,
            8 * row * layout.stride(2) - c,
        ];
        let references = match &self.references {
            Some(r) => r.each_ref().map(|p| [0, 1, 2].map(|i| p.planes.plane(i))),
            None => [[&[] as &[u8]; 3]; 3],
        };
        let mut target = Target {
            planes: [y, cb, cr],
            start,
            layout,
            kernels: self.kernels,
            header,
            row,
            references,
        };
        let partition = row % self.tokens.len();
        let bits = &mut self.tokens[partition]
            .resume(&self.data[header.partitions[partition + 1].clone()]);
        let mut left = Context::default();
        let mbs = &mut self.rows[1][1..];
        for (x, above) in self.contexts.iter_mut().enumerate() {
            let mb = &mut mbs[x];
            let has_blocks = mb.has_blocks();
            if mb.skip || bits.is_exhausted() {
                self.lost |= !mb.skip;
                mb.skip = true;
                above.clear(has_blocks);
                left.clear(has_blocks);
            } else {
                mb.skip = !tokens::read(
                    bits,
                    &header.probabilities.coefficients,
                    has_blocks,
                    [above, &mut left],
                    &header.steps[usize::from(mb.segment & 3)],
                    &mut self.coefficients,
                );
            }
            target.macroblock(mb, x, &self.above, &mut self.coefficients);
            if !mb.skip {
                self.coefficients.blocks = [[0; 16]; 25];
            }
            self.filtered[x] = Filtered {
                limits: header.limits(mb.segment, mb.reference, mb.kind()),
                inner: has_blocks || !mb.skip,
            };
        }
        let state = bits.suspend();
        self.lost |= bits.is_exhausted();
        self.tokens[partition] = state;
        target.save(&mut self.above);
        if header.filter {
            for (x, mb) in self.filtered.iter().enumerate() {
                if let Some(limits) = mb.limits {
                    target.filter(x, limits, mb.inner);
                }
            }
        }
        // The next filter still reads four lines of each plane.
        let ready = row + 1;
        let margin = if header.filter { 4 } else { 0 };
        if 16 * ready < layout.height {
            for (i, plane) in self.planes.iter_mut().enumerate() {
                let lines = if i == 0 { 16 } else { 8 };
                plane.publish((ready * lines - margin) * layout.stride(i));
            }
            let lines = 16 * ready - 2 * margin;
            self.picture.lines.reach(lines, &self.runner);
        }
    }
}

impl Job for Decoding {
    fn advance(&mut self) -> Result<(), Blocked> {
        while self.row < self.layout.height / 16 {
            if !self.parsed {
                if let Some(map) = &self.old_map {
                    map.rows.need(self.row + 1)?;
                }
                self.read_modes();
                self.parsed = true;
            }
            self.check_references()?;
            self.finish_row();
            self.row += 1;
            self.parsed = false;
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>, failed: bool) {
        self.planes.iter_mut().for_each(Writer::publish_all);
        if let Some((map, rows)) = &mut self.new_map {
            map.publish_all();
            rows.reach(usize::MAX, &self.runner);
        }
        let used = (0..3).filter(|&i| self.used[i]).map(|i| i as u32).collect();
        let outcome = Outcome {
            lost: self.lost || failed,
            used,
            ..Outcome::default()
        };
        let Self {
            picture, runner, ..
        } = *self;
        picture.completion.set(outcome, &runner);
        picture.lines.reach(usize::MAX, &runner);
    }
}

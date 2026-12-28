//! VP9.
//!
//! Ported in part from libvpx 1.17.0: the files in `vp9/common` and
//! `vp9/decoder`. See `LICENSE-libvpx`.
mod context;
mod decoder;
mod filter;
mod job;
mod parse;
mod probability;
mod reconstruct;
mod scan;
#[rustfmt::skip]
mod tables;

use crate::{
    Error,
    growing::Writer,
    job::{Completion, Progress, Runner},
    picture::{Layout, Planes, Pool, share},
};
use job::{
    Depth, MotionGrid, Promise, ReadHeader, Reconstruction, Samples, Shared, Work, grid, tiles,
};
use parse::{Frame, Grid, Parser, Symbols};
use probability::Probabilities;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use wmedia_core::{
    AnyFrame, Bytes, PixelFormat, SharedPlane,
    decode::{Backend, Decoded, Outcome},
};
use wmedia_vp9::{Header, decode::Start};

pub use decoder::{Vp9Decoder, Vp9DecoderConfig};
pub(crate) use job::Picture;

pub(crate) type Pipeline = wmedia_vp9::decode::Pipeline<Software>;

/// Samples with kernels for the processor.
pub(crate) trait Sample: crate::picture::Sample + wmedia_dsp::vp9::Sample {}
impl<S: crate::picture::Sample + wmedia_dsp::vp9::Sample> Sample for S {}

type Context = Arc<Promise<Probabilities>>;

struct Input {
    header: Header,
    data: Bytes,
    references: [Option<Arc<Picture>>; 3],
}

pub(crate) struct Software {
    runner: Runner,
    pools: (Arc<Pool<u8>>, Arc<Pool<u16>>),
    contexts: [Context; 4],
    segments: Option<Arc<Grid<u8>>>,
    motion: MotionGrid,
    // The last picture is a keyframe.
    after_key: bool,
    recycled: Arc<Mutex<Vec<Symbols>>>,
    next: Option<Input>,
}

fn default_contexts() -> [Context; 4] {
    let context = Arc::new(Promise::kept(Probabilities::default()));
    std::array::from_fn(|_| context.clone())
}

impl Software {
    pub fn new(runner: Runner) -> Self {
        Self {
            runner,
            pools: Default::default(),
            contexts: default_contexts(),
            segments: None,
            motion: None,
            after_key: false,
            recycled: Arc::default(),
            next: None,
        }
    }

    pub fn runner(&self) -> &Runner {
        &self.runner
    }

    fn decode<S: Depth>(
        &mut self,
        input: Input,
        planes: [Writer<S>; 3],
        samples: Samples,
        strides: [usize; 3],
    ) -> Arc<Picture> {
        let Input {
            header,
            data,
            references,
        } = input;
        if header.is_independent() {
            // What the last pictures left does not count any more.
            (self.segments, self.motion) = (None, None);
            if header.resets_state() {
                self.contexts = default_contexts();
            } else if header.reset_context == 2 {
                self.contexts[usize::from(header.context & 3)] =
                    Arc::new(Promise::kept(Probabilities::default()));
            }
        }
        let index = match header.is_independent() {
            true => 0,
            false => usize::from(header.context & 3),
        };
        let context = self.contexts[index].clone();
        let new_context = header.refresh_context.then(Arc::<Promise<_>>::default);
        if let Some(new) = &new_context {
            self.contexts[index] = new.clone();
        }
        let old_motion = self.motion.take().filter(|_| header.previous_motion);
        let old_segments = self.segments.clone();
        let frame = Arc::new(Frame::new(&header, old_motion, old_segments));

        let mut grids = Vec::new();
        let mut motion = Vec::new();
        if !header.is_intra() {
            let (grid, writers) = grid(frame.size);
            grids.push(grid.rows.clone());
            (self.motion, motion) = (Some(Arc::new(grid)), writers);
        }
        let mut segments = Vec::new();
        if header.segmentation.enabled {
            let (grid, writers) = grid(frame.size);
            grids.push(grid.rows.clone());
            (self.segments, segments) = (Some(Arc::new(grid)), writers);
        }

        let (tiles, lost) = tiles(&frame, &data);
        let columns = tiles.len();
        let (mut motion, mut segments) = (motion.into_iter(), segments.into_iter());
        let parsers: Vec<Parser> = (0..)
            .zip(tiles)
            .map(|(column, tiles)| {
                let count = frame.tile_start(0, column + 1) - frame.tile_start(0, column);
                Parser::new(
                    frame.clone(),
                    column,
                    tiles,
                    motion.by_ref().take(count).collect(),
                    segments.by_ref().take(count).collect(),
                )
            })
            .collect();
        let rows = frame.size[1].div_ceil(8);
        let work = Arc::new(Work {
            data,
            context,
            new_context,
            after_key: std::mem::replace(&mut self.after_key, header.key),
            runner: self.runner.clone(),
            columns: (0..columns).map(|_| Arc::<Progress>::default()).collect(),
            grids,
            recycled: self.recycled.clone(),
            shared: Mutex::new(Shared {
                rows: (0..rows * columns).map(|_| None).collect(),
                read: vec![0; columns],
                open: columns,
                lost,
                ..Shared::default()
            }),
            entropy: Promise::default(),
            frame,
        });
        let picture = Arc::new(Picture {
            samples,
            size: header.shape.size,
            lines: Arc::default(),
            completion: Completion::default(),
        });
        let (to_read, to_do) = match self.runner.is_parallel() {
            true => (parsers, Vec::new()),
            false => (Vec::new(), parsers),
        };
        if !to_read.is_empty() {
            self.runner.run(Box::new(ReadHeader {
                work: work.clone(),
                parsers: to_read,
            }));
        }
        let reconstruction =
            Reconstruction::new(planes, strides, picture.clone(), references, work, to_do);
        self.runner.run(Box::new(reconstruction));
        picture
    }
}

// Memory for a picture. The pool begins anew with each size.
fn take<S: Depth>(
    pool: &mut Arc<Pool<S>>,
    layout: Layout,
) -> ([Writer<S>; 3], Arc<Planes<S>>, [usize; 3]) {
    if pool.layout() != layout {
        *pool = Pool::new(layout);
    }
    let (writers, planes) = pool.take();
    (
        writers,
        Arc::new(planes),
        [0, 1, 2].map(|i| layout.stride(i)),
    )
}

impl Backend for Software {
    type Picture = Arc<Picture>;
    type Error = Error;

    fn submit(&mut self) -> Result<Arc<Picture>, Error> {
        let input = self.next.take().ok_or(Error::InvalidData)?;
        let shape = &input.header.shape;
        let [width, height] = shape.size.map(|v| (v as usize).next_multiple_of(64));
        let layout = Layout { width, height };
        Ok(if shape.bit_depth > 8 {
            let (writers, planes, strides) = take(&mut self.pools.1, layout);
            self.decode(input, writers, Samples::Ten(planes), strides)
        } else {
            let (writers, planes, strides) = take(&mut self.pools.0, layout);
            self.decode(input, writers, Samples::Eight(planes), strides)
        })
    }

    fn reset(&mut self) {
        self.contexts = default_contexts();
        (self.segments, self.motion) = (None, None);
        self.after_key = false;
        self.next = None;
    }

    fn is_complete(&self, picture: &Arc<Picture>) -> bool {
        picture.completion.is_complete()
    }

    fn wait(&self, picture: &Arc<Picture>, limit: Duration) -> bool {
        self.runner.wait(&picture.completion, limit)
    }

    fn outcome(&self, picture: &Arc<Picture>) -> Outcome {
        picture.completion.outcome().unwrap_or_default()
    }
}

impl wmedia_vp9::decode::Backend for Software {
    fn start(&mut self, start: Start<'_, Arc<Picture>>) -> Result<(), Error> {
        let Start {
            header,
            data,
            slots,
            ..
        } = start;
        self.next = Some(Input {
            header: header.clone(),
            data: Bytes::copy_from_slice(data),
            references: match header.is_intra() {
                true => [None, None, None],
                false => header
                    .references
                    .map(|slot| slots[usize::from(slot & 7)].clone()),
            },
        });
        Ok(())
    }
}

/// 8 bits without a copy, 10 bits as P010.
pub(crate) fn frame(decoded: Decoded<Arc<Picture>>) -> Option<AnyFrame> {
    let info = decoded.info;
    let mut frame = match &decoded.picture.samples {
        Samples::Eight(planes) => {
            AnyFrame::from_planes(PixelFormat::Yuv420p, info.size, &share(planes))
        }
        Samples::Ten(planes) => {
            let [width, height] = decoded.picture.size.map(|v| v as usize);
            AnyFrame::from_planes(PixelFormat::P010, info.size, &p010(planes, width, height))
        }
    }?;
    frame.pts = info.pts;
    frame.color = info.color;
    frame.damaged = decoded.damaged;
    Some(frame)
}

// The samples are in the upper bits there, with both chroma planes in one.
fn p010(planes: &Planes<u16>, width: usize, height: usize) -> [SharedPlane; 2] {
    let layout = planes.layout();
    let (columns, rows) = (width.div_ceil(2), height.div_ceil(2));
    let row = |plane: usize, y: usize, count: usize| {
        &planes.plane(plane)[y * layout.stride(plane)..][..count]
    };
    let mut luma = Vec::with_capacity(2 * width * height);
    for y in 0..height {
        luma.extend(row(0, y, width).iter().flat_map(|v| (v << 6).to_le_bytes()));
    }
    let mut chroma = Vec::with_capacity(4 * columns * rows);
    for y in 0..rows {
        let pairs = row(1, y, columns).iter().zip(row(2, y, columns));
        chroma.extend(pairs.flat_map(|(a, b)| {
            let ([a, c], [b, d]) = ((a << 6).to_le_bytes(), (b << 6).to_le_bytes());
            [a, c, b, d]
        }));
    }
    [(luma, 2 * width), (chroma, 4 * columns)].map(|(data, stride)| SharedPlane {
        data: Bytes::from(data),
        stride,
    })
}

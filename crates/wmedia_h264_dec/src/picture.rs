//! Storage of decoded pictures.
use crate::{
    growing::{Growing, Writer},
    job::Job,
    macroblock::{Syntax, Vector},
    slice::NO_SLOT,
};
use std::{
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use wmedia_core::{
    AnyFrame, Bytes, ColorTags, Frame, PixelFormat, SharedPlane, Timestamp, Video, Yuv420p,
};
use wmedia_h264::Sps;

/// Size of a picture in macroblocks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Layout {
    pub width: usize,
    pub height: usize,
}

impl Layout {
    pub fn stride(self, plane: usize) -> usize {
        // Whole cache lines keep rows aligned with each other.
        (self.width * 16).next_multiple_of(128) >> usize::from(plane > 0)
    }

    pub fn len(self) -> usize {
        self.width * self.height
    }
}

type Vectors = [Vector; 16];

/// Motion of a picture by macroblock, for later pictures and for deblocking.
pub(crate) struct Motion {
    /// Vectors of the 4×4 blocks for each list. Those of blocks without a
    /// reference are not initialized.
    pub vectors: [Arc<Growing<Vectors>>; 2],
    /// Reference index of each quarter by list, below zero without one.
    pub references: Arc<Growing<[[i8; 4]; 2]>>,
    /// Pictures behind the indices, as positions in [Picture::numbers].
    pub slots: Arc<Growing<[[u8; 4]; 2]>>,
}

/// The same for the picture that is being decoded.
pub(crate) struct MotionWriter {
    vectors: [Writer<Vectors>; 2],
    references: Writer<[[i8; 4]; 2]>,
    slots: Writer<[[u8; 4]; 2]>,
}

/// Macroblocks from `first` on, which still change.
pub(crate) struct MotionRows<'a> {
    pub first: usize,
    pub vectors: [&'a mut [Vectors]; 2],
    pub references: &'a mut [[[i8; 4]; 2]],
    pub slots: &'a mut [[[u8; 4]; 2]],
}

impl MotionWriter {
    pub fn rest(&mut self) -> MotionRows<'_> {
        let [a, b] = &mut self.vectors;
        MotionRows {
            first: self.references.buffer().done().len(),
            vectors: [a.rest().1, b.rest().1],
            references: self.references.rest().1,
            slots: self.slots.rest().1,
        }
    }

    pub fn publish(&mut self, macroblocks: usize) {
        self.vectors.iter_mut().for_each(|v| v.publish(macroblocks));
        self.slots.publish(macroblocks);
        self.references.publish(macroblocks);
    }
}

impl MotionRows<'_> {
    /// Mark a macroblock as intra.
    pub fn clear(&mut self, at: usize) {
        self.references[at - self.first] = [[-1; 4]; 2];
        self.slots[at - self.first] = [[NO_SLOT; 4]; 2];
    }
}

struct Buffers {
    planes: [Arc<Growing<u8>>; 3],
    motion: Motion,
}

/// Memory of pictures that nothing uses any more.
#[derive(Default)]
pub(crate) struct Pool {
    layout: Layout,
    free: Mutex<Vec<Buffers>>,
    syntax: Mutex<Vec<Syntax>>,
}

// More are only left after the application held many frames at once.
const MOST_FREE: usize = 24;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Pool {
    pub fn new(layout: Layout) -> Arc<Self> {
        Arc::new(Self {
            layout,
            free: Mutex::default(),
            syntax: Mutex::default(),
        })
    }

    pub fn layout(&self) -> Layout {
        self.layout
    }

    pub fn syntax(&self) -> Syntax {
        let mut syntax = lock(&self.syntax).pop().unwrap_or_default();
        syntax.reset(self.layout.width, self.layout.height);
        syntax
    }

    pub fn keep_syntax(&self, syntax: Syntax) {
        // There are never more than pictures in work.
        lock(&self.syntax).push(syntax);
    }

    /// Memory for one more picture.
    pub fn take(&self) -> ([Writer<u8>; 3], MotionWriter) {
        let layout = self.layout;
        let count = layout.len();
        let (mut planes, mut motion) = match lock(&self.free).pop() {
            Some(old) => (old.planes.map(Some), Some(old.motion)),
            None => ([None, None, None], None),
        };
        let writers = [0, 1, 2].map(|i| {
            let rows = layout.height * if i == 0 { 16 } else { 8 };
            Growing::start(planes[i].take(), layout.stride(i) * rows, 128)
        });
        let (vectors, references, slots) = match motion.take() {
            Some(m) => (m.vectors.map(Some), Some(m.references), Some(m.slots)),
            None => ([None, None], None, None),
        };
        let motion = MotionWriter {
            vectors: vectors.map(|v| Growing::start(v, count, [[0; 2]; 16])),
            references: Growing::start(references, count, [[-1; 4]; 2]),
            slots: Growing::start(slots, count, [[0; 4]; 2]),
        };
        (writers, motion)
    }
}

/// What a frame needs besides its samples.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Info {
    pub size: Video,
    /// First visible column and row.
    pub crop: [usize; 2],
    pub color: Option<ColorTags>,
    pub pts: Option<Timestamp>,
}

impl Info {
    pub fn new(sps: &Sps, size: Video, pts: Option<Timestamp>) -> Self {
        Self {
            size,
            // Units of two samples for progressive 4:2:0.
            crop: [sps.crop[0] as usize * 2, sps.crop[2] as usize * 2],
            color: sps.color(),
            pts,
        }
    }
}

/// How the decoding of a picture went.
#[derive(Clone, Debug, Default)]
pub(crate) struct Outcome {
    /// Macroblocks were lost.
    pub lost: bool,
    /// Prediction from a picture that was never received.
    pub missing: bool,
    /// Pictures that this one was predicted from, by slot.
    pub used: Vec<bool>,
}

/// What another picture has to finish first.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Need {
    /// Rows of luma samples. Those of chroma are ready with them.
    Lines(usize),
    /// Motion of the macroblocks up to this one.
    Motion(usize),
}

#[derive(Default)]
struct Progress {
    outcome: Option<Outcome>,
    waiting: Vec<(Need, Box<Job>)>,
}

pub(crate) struct Picture {
    planes: [Arc<Growing<u8>>; 3],
    motion: Motion,
    /// IDs of the pictures that the slices refer to.
    pub numbers: Vec<u32>,
    pub info: Info,
    /// Some samples may differ from those that the encoder intended. Set
    /// before the picture leaves the decoder.
    pub damaged: AtomicBool,
    progress: Mutex<Progress>,
    complete: Condvar,
    pool: Arc<Pool>,
}

impl Drop for Picture {
    fn drop(&mut self) {
        let mut free = lock(&self.pool.free);
        if free.len() < MOST_FREE {
            free.push(Buffers {
                planes: self.planes.clone(),
                motion: Motion {
                    vectors: self.motion.vectors.clone(),
                    references: self.motion.references.clone(),
                    slots: self.motion.slots.clone(),
                },
            });
        }
    }
}

struct SharedSamples(Arc<Picture>, usize);

impl AsRef<[u8]> for SharedSamples {
    fn as_ref(&self) -> &[u8] {
        self.0.plane(self.1)
    }
}

impl Picture {
    pub fn new(
        pool: &Arc<Pool>,
        planes: &[Writer<u8>; 3],
        motion: &MotionWriter,
        info: Info,
        numbers: Vec<u32>,
    ) -> Arc<Self> {
        let [a, b] = &motion.vectors;
        Arc::new(Self {
            planes: planes.each_ref().map(|p| p.buffer().clone()),
            motion: Motion {
                vectors: [a.buffer().clone(), b.buffer().clone()],
                references: motion.references.buffer().clone(),
                slots: motion.slots.buffer().clone(),
            },
            numbers,
            info,
            damaged: AtomicBool::new(false),
            progress: Mutex::default(),
            complete: Condvar::new(),
            pool: pool.clone(),
        })
    }

    pub fn motion(&self) -> &Motion {
        &self.motion
    }

    /// The rows that are done.
    pub fn plane(&self, index: usize) -> &[u8] {
        self.planes[index].done()
    }

    pub fn has(&self, need: Need) -> bool {
        match need {
            Need::Lines(n) => {
                self.plane(0).len() >= n * self.pool.layout.stride(0)
                    && self.plane(2).len() >= n / 2 * self.pool.layout.stride(2)
            }
            Need::Motion(n) => self.motion.references.done().len() >= n,
        }
    }

    /// Keep `job` until the need is met. Returns it if that is the case.
    pub fn suspend(&self, need: Need, job: Box<Job>) -> Option<Box<Job>> {
        let mut progress = lock(&self.progress);
        // Progress is made before `resume` takes the lock.
        if self.has(need) || progress.outcome.is_some() {
            return Some(job);
        }
        progress.waiting.push((need, job));
        None
    }

    /// Jobs that can go on after progress was made.
    // A job is large, and running it needs the box.
    #[allow(clippy::vec_box)]
    pub fn resume(&self) -> Vec<Box<Job>> {
        let mut progress = lock(&self.progress);
        if progress.waiting.is_empty() {
            return Vec::new();
        }
        let ready = |(need, _): &mut (Need, _)| self.has(*need);
        let jobs = progress.waiting.extract_if(.., ready);
        jobs.map(|(_, job)| job).collect()
    }

    /// `syntax` is not needed any more.
    pub fn finish(&self, outcome: Outcome, syntax: Syntax) {
        self.pool.keep_syntax(syntax);
        lock(&self.progress).outcome = Some(outcome);
        self.complete.notify_all();
    }

    pub fn outcome(&self) -> Option<Outcome> {
        lock(&self.progress).outcome.clone()
    }

    pub fn is_complete(&self) -> bool {
        lock(&self.progress).outcome.is_some()
    }

    /// Block until the picture is complete or the time is over.
    pub fn wait(&self, limit: Duration) -> bool {
        let guard = lock(&self.progress);
        let unfinished = |p: &mut Progress| p.outcome.is_none();
        let result = self.complete.wait_timeout_while(guard, limit, unfinished);
        let (progress, _) = result.unwrap_or_else(PoisonError::into_inner);
        progress.outcome.is_some()
    }

    /// The visible part without a copy.
    pub fn frame(self: Arc<Self>) -> Option<Frame<Yuv420p>> {
        let layout = self.pool.layout;
        let [x, y] = self.info.crop;
        let planes = [0, 1, 2].map(|i| {
            let stride = layout.stride(i);
            let shift = usize::from(i > 0);
            let first = (y >> shift) * stride + (x >> shift);
            let data = Bytes::from_owner(SharedSamples(self.clone(), i));
            SharedPlane {
                data: data.slice(first.min(data.len())..),
                stride,
            }
        });
        let frame = AnyFrame::from_planes(PixelFormat::Yuv420p, self.info.size, &planes)?;
        let mut frame = frame.into_layout::<Yuv420p>().ok()?;
        frame.pts = self.info.pts;
        frame.color = self.info.color;
        frame.damaged = self.damaged.load(Ordering::Relaxed);
        Some(frame)
    }
}

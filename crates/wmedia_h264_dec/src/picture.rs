//! Storage of decoded pictures.
use crate::macroblock::Vector;
use std::sync::{Arc, Mutex, PoisonError};
use wmedia_core::{AnyFrame, PixelFormat};
use wmedia_core::{Bytes, ColorTags, Frame, SharedPlane, Timestamp, Video, Yuv420p};
use wmedia_h264::Sps;

/// Motion of a picture by macroblock, for later pictures and for deblocking.
#[derive(Default)]
pub(crate) struct Motion {
    /// Vectors of the 4×4 blocks for each list. Those of blocks without a
    /// reference are not initialized.
    pub vectors: [Vec<[Vector; 16]>; 2],
    /// Reference index of each quarter by list, below zero without one.
    pub references: Vec<[[i8; 4]; 2]>,
    /// Pictures behind the indices, as positions in `numbers`.
    pub slots: Vec<[[u8; 4]; 2]>,
    /// IDs of the pictures that the slices refer to.
    pub numbers: Vec<u32>,
}

#[derive(Default)]
pub(crate) struct Buffers {
    pub planes: [Vec<u8>; 3],
    pub motion: Motion,
}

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

/// Buffers of pictures that nothing uses any more.
#[derive(Default)]
pub(crate) struct Pool {
    layout: Layout,
    free: Mutex<Vec<Buffers>>,
}

// More are only left after the application held many frames at once.
const MOST_FREE: usize = 20;

impl Pool {
    pub fn new(layout: Layout) -> Arc<Self> {
        Arc::new(Self {
            layout,
            free: Mutex::default(),
        })
    }

    pub fn layout(&self) -> Layout {
        self.layout
    }

    pub fn take(self: &Arc<Self>, info: Info) -> Picture {
        let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        let buffers = free.pop();
        drop(free);
        let mut buffers = buffers.unwrap_or_else(|| {
            let layout = self.layout;
            let count = layout.len();
            Buffers {
                planes: [0, 1, 2].map(|i| {
                    let rows = layout.height * if i == 0 { 16 } else { 8 };
                    vec![128; layout.stride(i) * rows]
                }),
                motion: Motion {
                    vectors: [(); 2].map(|()| vec![[[0; 2]; 16]; count]),
                    references: vec![[[-1; 4]; 2]; count],
                    slots: vec![[[0; 4]; 2]; count],
                    numbers: Vec::new(),
                },
            }
        });
        buffers.motion.numbers.clear();
        Picture {
            buffers,
            info,
            pool: self.clone(),
        }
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
    /// Some samples may differ from those that the encoder intended.
    pub damaged: bool,
}

impl Info {
    pub fn new(sps: &Sps, size: Video, pts: Option<Timestamp>) -> Self {
        Self {
            size,
            // Units of two samples for progressive 4:2:0.
            crop: [sps.crop[0] as usize * 2, sps.crop[2] as usize * 2],
            color: sps.color(),
            pts,
            damaged: false,
        }
    }
}

pub(crate) struct Picture {
    pub buffers: Buffers,
    pub info: Info,
    pool: Arc<Pool>,
}

impl Drop for Picture {
    fn drop(&mut self) {
        let mut free = self
            .pool
            .free
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if free.len() < MOST_FREE {
            free.push(std::mem::take(&mut self.buffers));
        }
    }
}

struct SharedSamples(Arc<Picture>, usize);

impl AsRef<[u8]> for SharedSamples {
    fn as_ref(&self) -> &[u8] {
        &self.0.buffers.planes[self.1]
    }
}

impl Picture {
    pub fn motion(&self) -> &Motion {
        &self.buffers.motion
    }

    pub fn plane(&self, index: usize) -> &[u8] {
        &self.buffers.planes[index]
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
        frame.damaged = self.info.damaged;
        Some(frame)
    }
}

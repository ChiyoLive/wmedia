//! Memory of decoded pictures.
use crate::{
    growing::{Growing, Writer},
    job::lock,
};
use std::sync::{Arc, Mutex};
use wmedia_core::{Bytes, SharedPlane};

/// Samples of 8 or of 10 bits.
pub(crate) trait Sample: Copy + Default + Send + Sync + 'static {
    /// The middle of the range.
    const GRAY: Self;
}

impl Sample for u8 {
    const GRAY: Self = 128;
}

impl Sample for u16 {
    const GRAY: Self = 512;
}

/// Size of the memory for a 4:2:0 picture in luma samples. It holds whole
/// blocks of the largest size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Layout {
    pub width: usize,
    pub height: usize,
}

impl Layout {
    /// Samples from one row to the next.
    #[inline(always)]
    pub fn stride(self, plane: usize) -> usize {
        // Whole cache lines keep rows aligned with each other.
        self.width.next_multiple_of(128) >> usize::from(plane > 0)
    }

    pub fn lines(self, plane: usize) -> usize {
        self.height >> usize::from(plane > 0)
    }
}

type Buffers<S> = [Arc<Growing<S>>; 3];

/// Memory of pictures that nothing uses any more.
pub(crate) struct Pool<S> {
    layout: Layout,
    free: Mutex<Vec<Buffers<S>>>,
}

impl<S> Default for Pool<S> {
    fn default() -> Self {
        Self {
            layout: Layout::default(),
            free: Mutex::default(),
        }
    }
}

// More are only left after the application held many frames at once.
const MOST_FREE: usize = 24;

impl<S: Sample> Pool<S> {
    pub fn new(layout: Layout) -> Arc<Self> {
        Arc::new(Self {
            layout,
            ..Self::default()
        })
    }

    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// Memory for one more picture, to write and to read.
    pub fn take(self: &Arc<Self>) -> ([Writer<S>; 3], Planes<S>) {
        let mut old = match lock(&self.free).pop() {
            Some(old) => old.map(Some),
            None => [None, None, None],
        };
        let writers = [0, 1, 2].map(|i| {
            let len = self.layout.stride(i) * self.layout.lines(i);
            Growing::start(old[i].take(), len, S::GRAY)
        });
        let planes = Planes {
            buffers: writers.each_ref().map(|w| w.buffer().clone()),
            pool: self.clone(),
        };
        (writers, planes)
    }
}

/// The samples of a picture as far as they are done.
pub(crate) struct Planes<S: Sample> {
    buffers: Buffers<S>,
    pool: Arc<Pool<S>>,
}

impl<S: Sample> Drop for Planes<S> {
    fn drop(&mut self) {
        let mut free = lock(&self.pool.free);
        if free.len() < MOST_FREE {
            free.push(self.buffers.clone());
        }
    }
}

impl<S: Sample> Planes<S> {
    pub fn layout(&self) -> Layout {
        self.pool.layout
    }

    #[inline]
    pub fn plane(&self, index: usize) -> &[S] {
        self.buffers[index].done()
    }
}

/// A type that owns [Planes] of bytes.
pub(crate) trait Bytewise: Send + Sync + 'static {
    fn planes(&self) -> &Planes<u8>;
}

impl Bytewise for Planes<u8> {
    fn planes(&self) -> &Planes<u8> {
        self
    }
}

struct Shared<P>(Arc<P>, usize);

impl<P: Bytewise> AsRef<[u8]> for Shared<P> {
    fn as_ref(&self) -> &[u8] {
        self.0.planes().plane(self.1)
    }
}

/// The planes of a complete picture without a copy.
pub(crate) fn share<P: Bytewise>(picture: &Arc<P>) -> [SharedPlane; 3] {
    [0, 1, 2].map(|i| SharedPlane {
        data: Bytes::from_owner(Shared(picture.clone(), i)),
        stride: picture.planes().layout().stride(i),
    })
}

/// One plane of a reference picture.
#[derive(Clone, Copy)]
pub(crate) struct Reference<'a, S> {
    pub data: &'a [S],
    pub stride: usize,
    /// The part whose border is repeated outside.
    pub size: [usize; 2],
}

impl<S: Sample> Reference<'_, S> {
    /// Call `f` with a window at any position. `N` is the room for it when
    /// parts are outside, with rows of `ROW`.
    #[inline(always)]
    pub fn window<const N: usize, const ROW: usize, R>(
        &self,
        [x, y]: [i32; 2],
        [w, h]: [usize; 2],
        f: impl FnOnce(&[S], usize) -> R,
    ) -> R {
        let [width, height] = self.size;
        if let (Ok(left), Ok(top)) = (usize::try_from(x), usize::try_from(y))
            && left + w <= width
            && top + h <= height
        {
            return f(&self.data[top * self.stride + left..], self.stride);
        }
        let copy = self.border::<N, ROW>([x, y], [w, h]);
        f(&copy, ROW)
    }

    #[inline(never)]
    fn border<const N: usize, const ROW: usize>(
        &self,
        [x, y]: [i32; 2],
        [w, h]: [usize; 2],
    ) -> [S; N] {
        let [width, height] = self.size;
        let mut copy = [S::default(); N];
        // The same interval of every row is inside the picture. The window
        // may lie entirely to either side.
        let left = x.saturating_neg().clamp(0, w as i32) as usize;
        let start = x.clamp(0, width as i32) as usize;
        let count = (width - start).min(w - left);
        let rows = copy.as_chunks_mut::<ROW>().0.iter_mut();
        for (row, y) in rows.zip(y..).take(h) {
            let line = &self.data[y.clamp(0, height as i32 - 1) as usize * self.stride..][..width];
            row[..left].fill(line[0]);
            row[left..left + count].copy_from_slice(&line[start..start + count]);
            row[left + count..w].fill(line[width - 1]);
        }
        copy
    }
}

#[test]
fn windows_repeat_the_border() {
    let data: Vec<u8> = (0..40).collect();
    let plane = Reference {
        data: &data,
        stride: 8,
        size: [6, 5],
    };
    for x in -9..14 {
        for y in -9..14 {
            plane.window::<{ 16 * 5 }, 16, _>([x, y], [7, 5], |window, stride| {
                for (i, row) in window.chunks(stride).take(5).enumerate() {
                    for (j, &v) in row[..7].iter().enumerate() {
                        let line = (y + i as i32).clamp(0, 4) as u8;
                        let column = (x + j as i32).clamp(0, 5) as u8;
                        assert_eq!(v, line * 8 + column, "{x} {y} {i} {j}");
                    }
                }
            });
        }
    }
}

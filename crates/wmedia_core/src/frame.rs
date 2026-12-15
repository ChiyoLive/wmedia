use crate::{Timestamp, Video};
use std::{marker::PhantomData, sync::Arc};

/// CPU layout. Dimensions describe visible row bytes and row count for each plane.
pub trait PixelLayout {
    /// Number of independent planes.
    const PLANES: usize;
    /// Rejects unavailable planes and arithmetic overflow.
    fn shape(size: Video, index: usize) -> Option<(usize, usize)>;
}

/// Planar 8-bit 4:2:0.
pub struct Yuv420p;
/// 8-bit 4:2:0 with interleaved chroma.
pub struct Nv12;
/// Packed blue, green, red and alpha.
pub struct Bgra;
/// Packed red, green, blue and alpha.
pub struct Rgba;

impl PixelLayout for Yuv420p {
    const PLANES: usize = 3;
    fn shape(size: Video, index: usize) -> Option<(usize, usize)> {
        let (w, h) = (size.width.get() as usize, size.height.get() as usize);
        match index {
            0 => Some((w, h)),
            1 | 2 => Some((w.div_ceil(2), h.div_ceil(2))),
            _ => None,
        }
    }
}

impl PixelLayout for Nv12 {
    const PLANES: usize = 2;
    fn shape(size: Video, index: usize) -> Option<(usize, usize)> {
        let (w, h) = Yuv420p::shape(size, index)?;
        match index {
            0 => Some((w, h)),
            1 => Some((w.checked_mul(2)?, h)),
            _ => None,
        }
    }
}

impl PixelLayout for Rgba {
    const PLANES: usize = 1;
    fn shape(size: Video, index: usize) -> Option<(usize, usize)> {
        if index != 0 {
            return None;
        }
        Some((
            (size.width.get() as usize).checked_mul(4)?,
            size.height.get() as usize,
        ))
    }
}

impl PixelLayout for Bgra {
    const PLANES: usize = 1;
    fn shape(size: Video, index: usize) -> Option<(usize, usize)> {
        Rgba::shape(size, index)
    }
}

/// A plane starting at the first visible pixel. The last row may omit padding.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    /// Accessible bytes.
    pub data: &'a [u8],
    /// Distance between consecutive rows in bytes.
    pub stride: usize,
}

struct Buffer {
    data: Vec<u8>,
    stride: usize,
}

enum Planes<'a> {
    External(&'a [Plane<'a>]),
    Pooled(&'a [Buffer]),
}

/// Validated, borrowed CPU image. Does not require a reference-frame border.
pub struct FrameRef<'a, P: PixelLayout> {
    size: Video,
    planes: Planes<'a>,
    layout: PhantomData<P>,
}

impl<'a, P: PixelLayout> FrameRef<'a, P> {
    /// Checks all visible rows before accepting external memory.
    pub fn new(size: Video, planes: &'a [Plane<'a>]) -> Option<Self> {
        if planes.len() != P::PLANES {
            return None;
        }
        for (i, plane) in planes.iter().enumerate() {
            let (width, height) = P::shape(size, i)?;
            let required = plane
                .stride
                .checked_mul(height.checked_sub(1)?)?
                .checked_add(width)?;
            if plane.stride < width || plane.data.len() < required {
                return None;
            }
        }
        Some(Self {
            size,
            planes: Planes::External(planes),
            layout: PhantomData,
        })
    }

    /// Visible dimensions.
    pub fn size(&self) -> Video {
        self.size
    }

    /// A plane with its actual row stride.
    pub fn plane(&self, index: usize) -> Option<Plane<'a>> {
        match self.planes {
            Planes::External(planes) => planes.get(index).copied(),
            Planes::Pooled(planes) => planes.get(index).map(|p| Plane {
                data: &p.data,
                stride: p.stride,
            }),
        }
    }
}

/// A fixed number of preallocated CPU images for a single producer.
pub struct FramePool<P: PixelLayout> {
    size: Video,
    slots: Vec<Arc<Vec<Buffer>>>,
    layout: PhantomData<P>,
}

impl<P: PixelLayout> FramePool<P> {
    /// Rounds each stride up to a multiple of 64 bytes. Invalid sizes or reservation failures return None.
    pub fn new(size: Video, capacity: usize) -> Option<Self> {
        if capacity == 0 {
            return None;
        }
        let mut slots = Vec::new();
        slots.try_reserve_exact(capacity).ok()?;
        for _ in 0..capacity {
            let mut planes = Vec::new();
            planes.try_reserve_exact(P::PLANES).ok()?;
            for i in 0..P::PLANES {
                let (width, height) = P::shape(size, i)?;
                let stride = width.checked_next_multiple_of(64)?;
                let len = stride.checked_mul(height)?;
                let mut data = Vec::new();
                data.try_reserve_exact(len).ok()?;
                data.resize(len, 0);
                planes.push(Buffer { data, stride });
            }
            slots.push(Arc::new(planes));
        }
        Some(Self {
            size,
            slots,
            layout: PhantomData,
        })
    }

    /// Borrows one unshared slot without waiting. Overwrite visible pixels before freezing.
    pub fn try_acquire(&mut self) -> Option<FrameMut<'_, P>> {
        for slot in &mut self.slots {
            if Arc::get_mut(slot).is_some() {
                return Some(FrameMut {
                    slot,
                    size: self.size,
                    layout: PhantomData,
                });
            }
        }
        None
    }
}

/// Exclusive write access until dropped or frozen.
pub struct FrameMut<'a, P: PixelLayout> {
    slot: &'a mut Arc<Vec<Buffer>>,
    size: Video,
    layout: PhantomData<P>,
}

impl<P: PixelLayout> FrameMut<'_, P> {
    /// Returns a writable plane and its stride in bytes.
    pub fn plane_mut(&mut self, index: usize) -> Option<(&mut [u8], usize)> {
        let plane = Arc::get_mut(self.slot)?.get_mut(index)?;
        Some((&mut plane.data, plane.stride))
    }

    /// Share pixels without copying. Releases the mutable pool borrow.
    pub fn freeze(self) -> Frame<P> {
        Frame {
            planes: Arc::clone(self.slot),
            size: self.size,
            pts: None,
            layout: PhantomData,
        }
    }
}

/// Immutable shared pixels with per-submission timing.
pub struct Frame<P: PixelLayout> {
    planes: Arc<Vec<Buffer>>,
    size: Video,
    /// Presentation position, if known.
    pub pts: Option<Timestamp>,
    layout: PhantomData<P>,
}

impl<P: PixelLayout> std::fmt::Debug for Frame<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Frame")
            .field("layout", &std::any::type_name::<P>())
            .field("size", &self.size)
            .field("pts", &self.pts)
            .finish_non_exhaustive()
    }
}

impl<P: PixelLayout> Clone for Frame<P> {
    fn clone(&self) -> Self {
        Self {
            planes: self.planes.clone(),
            size: self.size,
            pts: self.pts,
            layout: PhantomData,
        }
    }
}

impl<P: PixelLayout> Frame<P> {
    /// Borrow pixels for synchronous processing.
    pub fn view(&self) -> FrameRef<'_, P> {
        FrameRef {
            size: self.size,
            planes: Planes::Pooled(&self.planes),
            layout: PhantomData,
        }
    }
}

/// Runtime layout selection for the initial CPU formats.
pub enum AnyFrame {
    /// Planar 4:2:0.
    Yuv420p(Frame<Yuv420p>),
    /// Semi-planar 4:2:0.
    Nv12(Frame<Nv12>),
    /// Packed BGRA.
    Bgra(Frame<Bgra>),
    /// Packed RGBA.
    Rgba(Frame<Rgba>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TimeBase;

    fn size() -> Video {
        Video {
            width: 3.try_into().unwrap(),
            height: 3.try_into().unwrap(),
        }
    }

    #[test]
    fn shared_frames_hold_the_slot_but_not_each_others_pts() {
        let mut pool = FramePool::<Yuv420p>::new(size(), 1).unwrap();
        let mut writer = pool.try_acquire().unwrap();
        let (plane, stride) = writer.plane_mut(1).unwrap();
        assert_eq!(stride, 64);
        plane[stride + 1] = 42;
        let frame = writer.freeze();
        let mut repeat = frame.clone();
        repeat.pts = Some(Timestamp {
            ticks: 2,
            time_base: TimeBase::new(1, 30).unwrap(),
        });
        assert_eq!(frame.pts, None);
        let data = frame.view().plane(1).unwrap().data;
        assert_eq!(data[stride + 1], 42);
        let ptr = data.as_ptr();
        drop(frame);
        assert!(pool.try_acquire().is_none());
        drop(repeat);
        assert_eq!(
            pool.try_acquire().unwrap().plane_mut(1).unwrap().0.as_ptr(),
            ptr
        );
    }

    #[test]
    fn external_planes_validate_size_stride_and_overflow() {
        let y = Plane {
            data: &[0; 9],
            stride: 3,
        };
        let uv = Plane {
            data: &[0; 8],
            stride: 4,
        };
        assert!(FrameRef::<Nv12>::new(size(), &[y, uv]).is_some());
        assert!(FrameRef::<Nv12>::new(size(), &[y]).is_none());
        assert!(FrameRef::<Nv12>::new(size(), &[y, Plane { stride: 3, ..uv }]).is_none());
        assert!(
            FrameRef::<Nv12>::new(
                size(),
                &[
                    y,
                    Plane {
                        stride: usize::MAX,
                        ..uv
                    }
                ]
            )
            .is_none()
        );
        assert!(
            FrameRef::<Nv12>::new(
                size(),
                &[
                    y,
                    Plane {
                        data: &[0; 7],
                        ..uv
                    }
                ]
            )
            .is_none()
        );
    }
}

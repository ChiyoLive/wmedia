use crate::{ColorTags, PixelFormat, Timestamp, Video};
use bytes::Bytes;
use std::{marker::PhantomData, sync::Arc};

/// CPU layout known at compile time.
pub trait PixelLayout {
    /// The same layout as a run-time value.
    const FORMAT: PixelFormat;
}

/// Planar 8-bit 4:2:0.
pub struct Yuv420p;
/// Planar 8-bit 4:2:0 with alpha.
pub struct Yuva420p;
/// 8-bit 4:2:0 with interleaved chroma.
pub struct Nv12;
/// Packed blue, green, red and alpha.
pub struct Bgra;
/// Packed red, green, blue and alpha.
pub struct Rgba;

macro_rules! layouts {
    ($($name:ident),+) => {$(
        impl PixelLayout for $name {
            const FORMAT: PixelFormat = PixelFormat::$name;
        }
    )+};
}
layouts!(Yuv420p, Yuva420p, Nv12, Bgra, Rgba);

/// A plane starting at the first visible pixel. The last row may omit padding.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    /// Accessible bytes.
    pub data: &'a [u8],
    /// Distance between consecutive rows in bytes.
    pub stride: usize,
}

/// Exclusive access to a plane starting at its first visible byte.
pub struct PlaneMut<'a> {
    /// Writable bytes. The final row may omit padding.
    pub data: &'a mut [u8],
    /// Distance in bytes between consecutive rows.
    pub stride: usize,
}

/// A plane that shares its bytes, for pixels that do not come from a pool.
#[derive(Clone)]
pub struct SharedPlane {
    /// Bytes from the first visible pixel. The last row may omit padding.
    pub data: Bytes,
    /// Distance between consecutive rows in bytes.
    pub stride: usize,
}

// One plane of a pooled picture. It keeps the slot in use.
struct Slot(Arc<Vec<Buffer>>, usize);

impl AsRef<[u8]> for Slot {
    fn as_ref(&self) -> &[u8] {
        &self.0[self.1].data
    }
}

struct Buffer {
    data: Vec<u8>,
    stride: usize,
}

enum Planes<'a> {
    External(&'a [Plane<'a>]),
    Pooled(&'a [Buffer]),
    Shared(&'a [SharedPlane]),
}

impl<'a> Planes<'a> {
    fn get(&self, index: usize) -> Option<Plane<'a>> {
        match self {
            Self::External(planes) => planes.get(index).copied(),
            Self::Pooled(planes) => planes.get(index).map(|p| Plane {
                data: &p.data,
                stride: p.stride,
            }),
            Self::Shared(planes) => planes.get(index).map(|p| Plane {
                data: &p.data,
                stride: p.stride,
            }),
        }
    }

    // Whether every visible row of every plane is there.
    fn cover(&self, format: PixelFormat, size: Video) -> bool {
        (0..format.planes()).all(|i| {
            let (Some(plane), Some((width, height))) = (self.get(i), format.shape(size, i)) else {
                return false;
            };
            let required = plane
                .stride
                .checked_mul(height - 1)
                .and_then(|n| n.checked_add(width));
            plane.stride >= width && required.is_some_and(|n| plane.data.len() >= n)
        })
    }
}

#[derive(Clone)]
enum Storage {
    Pooled(Arc<Vec<Buffer>>),
    Shared(Arc<[SharedPlane]>),
}

impl Storage {
    fn planes(&self) -> Planes<'_> {
        match self {
            Self::Pooled(planes) => Planes::Pooled(planes),
            Self::Shared(planes) => Planes::Shared(planes),
        }
    }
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
        let count = planes.len();
        let planes = Planes::External(planes);
        (count == P::FORMAT.planes() && planes.cover(P::FORMAT, size)).then_some(Self {
            size,
            planes,
            layout: PhantomData,
        })
    }

    /// Visible dimensions.
    pub fn size(&self) -> Video {
        self.size
    }

    /// A plane with its actual row stride.
    pub fn plane(&self, index: usize) -> Option<Plane<'a>> {
        self.planes.get(index)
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
            planes.try_reserve_exact(P::FORMAT.planes()).ok()?;
            for i in 0..P::FORMAT.planes() {
                let (width, height) = P::FORMAT.shape(size, i)?;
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
    /// Visible dimensions of the pool slot.
    pub fn size(&self) -> Video {
        self.size
    }

    /// Borrow all disjoint planes together without allocating.
    pub fn planes_mut(&mut self) -> impl Iterator<Item = PlaneMut<'_>> {
        Arc::get_mut(self.slot)
            .into_iter()
            .flatten()
            .map(|plane| PlaneMut {
                data: &mut plane.data,
                stride: plane.stride,
            })
    }

    /// Returns a writable plane and its stride in bytes.
    pub fn plane_mut(&mut self, index: usize) -> Option<(&mut [u8], usize)> {
        let plane = Arc::get_mut(self.slot)?.get_mut(index)?;
        Some((&mut plane.data, plane.stride))
    }

    /// Share pixels without copying. Releases the mutable pool borrow.
    pub fn freeze(self) -> Frame<P> {
        Frame {
            planes: Storage::Pooled(Arc::clone(self.slot)),
            size: self.size,
            pts: None,
            color: None,
            damaged: false,
            layout: PhantomData,
        }
    }
}

/// Immutable shared pixels with per-submission timing.
pub struct Frame<P: PixelLayout> {
    planes: Storage,
    size: Video,
    /// Presentation position, if known.
    pub pts: Option<Timestamp>,
    /// Interpretation of the samples, if known. Decoders and conversions set
    /// it. An encoder describes its stream once, in its own settings.
    pub color: Option<ColorTags>,
    /// The samples may differ from the intended ones, because a decoder had
    /// to work around lost or damaged data.
    pub damaged: bool,
    layout: PhantomData<P>,
}

impl<P: PixelLayout> std::fmt::Debug for Frame<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Frame")
            .field("layout", &std::any::type_name::<P>())
            .field("size", &self.size)
            .field("pts", &self.pts)
            .field("color", &self.color)
            .field("damaged", &self.damaged)
            .finish_non_exhaustive()
    }
}

impl<P: PixelLayout> Clone for Frame<P> {
    fn clone(&self) -> Self {
        Self {
            planes: self.planes.clone(),
            size: self.size,
            pts: self.pts,
            color: self.color,
            damaged: self.damaged,
            layout: PhantomData,
        }
    }
}

impl<P: PixelLayout> Frame<P> {
    /// Borrow pixels for synchronous processing.
    pub fn view(&self) -> FrameRef<'_, P> {
        FrameRef {
            size: self.size,
            planes: self.planes.planes(),
            layout: PhantomData,
        }
    }
}

/// Immutable shared pixels whose layout is known at run time. Every
/// [`Frame`] converts into it without a copy.
#[derive(Clone)]
pub struct AnyFrame {
    format: PixelFormat,
    planes: Storage,
    size: Video,
    /// Presentation position, if known.
    pub pts: Option<Timestamp>,
    /// Interpretation of the samples, as in [`Frame::color`].
    pub color: Option<ColorTags>,
    /// Whether data was missing, as in [`Frame::damaged`].
    pub damaged: bool,
}

impl AnyFrame {
    /// Share existing planes without a copy. Returns `None` unless all visible
    /// rows of every plane are there.
    pub fn from_planes(format: PixelFormat, size: Video, planes: &[SharedPlane]) -> Option<Self> {
        (planes.len() == format.planes() && Planes::Shared(planes).cover(format, size)).then(|| {
            Self {
                format,
                planes: Storage::Shared(planes.into()),
                size,
                pts: None,
                color: None,
                damaged: false,
            }
        })
    }

    /// Memory layout.
    pub fn format(&self) -> PixelFormat {
        self.format
    }

    /// Visible dimensions.
    pub fn size(&self) -> Video {
        self.size
    }

    /// A plane with its actual row stride.
    pub fn plane(&self, index: usize) -> Option<Plane<'_>> {
        self.planes.planes().get(index)
    }

    /// All planes, to build another picture from them without a copy.
    pub fn shared_planes(&self) -> Vec<SharedPlane> {
        match &self.planes {
            Storage::Shared(planes) => planes.to_vec(),
            Storage::Pooled(planes) => (0..planes.len())
                .map(|i| SharedPlane {
                    data: Bytes::from_owner(Slot(planes.clone(), i)),
                    stride: planes[i].stride,
                })
                .collect(),
        }
    }

    /// Select the layout at compile time. Returns the frame when it has
    /// another layout.
    pub fn into_layout<P: PixelLayout>(self) -> Result<Frame<P>, Self> {
        if self.format != P::FORMAT {
            return Err(self);
        }
        Ok(Frame {
            planes: self.planes,
            size: self.size,
            pts: self.pts,
            color: self.color,
            damaged: self.damaged,
            layout: PhantomData,
        })
    }
}

impl<P: PixelLayout> From<Frame<P>> for AnyFrame {
    fn from(frame: Frame<P>) -> Self {
        Self {
            format: P::FORMAT,
            planes: frame.planes,
            size: frame.size,
            pts: frame.pts,
            color: frame.color,
            damaged: frame.damaged,
        }
    }
}

impl std::fmt::Debug for AnyFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnyFrame")
            .field("format", &self.format)
            .field("size", &self.size)
            .field("pts", &self.pts)
            .field("color", &self.color)
            .field("damaged", &self.damaged)
            .finish_non_exhaustive()
    }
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

    #[test]
    fn layouts_convert_both_ways_without_copies() {
        let mut pool = FramePool::<Yuv420p>::new(size(), 1).unwrap();
        let mut frame = pool.try_acquire().unwrap().freeze();
        frame.color = Some(ColorTags::BT709);
        let at = frame.view().plane(2).unwrap().data.as_ptr();
        let any = AnyFrame::from(frame);
        assert_eq!((any.format(), any.size()), (PixelFormat::Yuv420p, size()));
        assert_eq!(any.shared_planes()[2].data.as_ptr(), at);
        let any = any.into_layout::<Nv12>().map(drop).unwrap_err();
        let frame = any.into_layout::<Yuv420p>().unwrap();
        assert_eq!(frame.view().plane(2).unwrap().data.as_ptr(), at);
        assert_eq!(frame.color, Some(ColorTags::BT709));
    }

    #[test]
    fn shared_planes_keep_their_bytes_and_are_checked() {
        let plane = |bytes: usize, stride| SharedPlane {
            data: vec![7; bytes].into(),
            stride,
        };
        // The last chroma row leaves out its padding.
        let planes = [plane(18, 6), plane(18, 10)];
        let frame = AnyFrame::from_planes(PixelFormat::P010, size(), &planes).unwrap();
        assert_eq!(
            frame.plane(1).unwrap().data.as_ptr(),
            planes[1].data.as_ptr()
        );
        assert!(frame.plane(2).is_none());
        for bad in [
            &planes[..1],
            &[plane(17, 6), plane(18, 10)],
            &[plane(18, 5), plane(18, 10)],
        ] {
            assert!(AnyFrame::from_planes(PixelFormat::P010, size(), bad).is_none());
        }
    }
}

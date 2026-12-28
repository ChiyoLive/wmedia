use super::{Error, Image, Side, color};
use wmedia_core::{AnyFrame, Frame, FrameRef, PixelLayout, Plane, Timestamp};

const EMPTY: Plane<'static> = Plane {
    data: &[],
    stride: 0,
};

/// Borrowed pixels with per-frame metadata. Accepts &Frame, &AnyFrame or &FrameRef.
pub struct Source<'a> {
    image: Image,
    planes: [Plane<'a>; 4],
    /// Presentation timestamp with its original time base.
    pub pts: Option<Timestamp>,
    /// Damage marker to propagate to the output.
    pub damaged: bool,
}

impl<'a> Source<'a> {
    /// Attach metadata to external planes without copying their pixels.
    pub fn new(image: Image, planes: &[Plane<'a>]) -> Result<Self, Error> {
        image.validate()?;
        check(
            image,
            Side::Input,
            planes.iter().map(|p| (p.data.len(), p.stride)),
        )?;
        Ok(Self::borrow(image, |i| planes.get(i).copied()))
    }

    fn borrow(image: Image, mut plane: impl FnMut(usize) -> Option<Plane<'a>>) -> Self {
        Self {
            image,
            planes: std::array::from_fn(|i| plane(i).unwrap_or(EMPTY)),
            pts: None,
            damaged: false,
        }
    }

    pub(super) fn planes(&self) -> &[Plane<'a>] {
        &self.planes[..self.image.format.planes()]
    }

    pub(super) fn check(&self, expected: Image) -> Result<(), Error> {
        if self.image.size != expected.size
            || self.image.format != expected.format
            || !color::matches(expected.color, self.image.color)
        {
            return Err(Error::Changed(Side::Input, self.image));
        }
        Ok(())
    }
}

impl<'a, P: PixelLayout> From<&FrameRef<'a, P>> for Source<'a> {
    fn from(frame: &FrameRef<'a, P>) -> Self {
        Self::borrow(Image::new(frame.size(), P::FORMAT), |i| frame.plane(i))
    }
}

impl<'a, P: PixelLayout> From<&'a Frame<P>> for Source<'a> {
    fn from(frame: &'a Frame<P>) -> Self {
        let mut src = Self::from(&frame.view());
        src.image.color = frame.color;
        src.pts = frame.pts;
        src.damaged = frame.damaged;
        src
    }
}

impl<'a> From<&'a AnyFrame> for Source<'a> {
    fn from(frame: &'a AnyFrame) -> Self {
        let mut src = Self::borrow(
            Image {
                size: frame.size(),
                format: frame.format(),
                color: frame.color,
            },
            |i| frame.plane(i),
        );
        src.pts = frame.pts;
        src.damaged = frame.damaged;
        src
    }
}

pub(super) fn check(
    image: Image,
    side: Side,
    planes: impl ExactSizeIterator<Item = (usize, usize)>,
) -> Result<(), Error> {
    if planes.len() != image.format.planes() {
        return Err(Error::Planes(side, image.format, planes.len()));
    }
    for (i, (len, stride)) in planes.enumerate() {
        let (width, rows) = image
            .format
            .shape(image.size, i)
            .ok_or(Error::Dimensions(image.size))?;
        check_plane(side, i, len, stride, width, rows)?;
    }
    Ok(())
}

pub(super) fn check_plane(
    side: Side,
    i: usize,
    len: usize,
    stride: usize,
    width: usize,
    rows: usize,
) -> Result<(), Error> {
    if stride < width {
        return Err(Error::Stride(side, i));
    }
    let bytes = stride
        .checked_mul(rows - 1)
        .and_then(|n| n.checked_add(width))
        .ok_or(Error::Overflow(side, i))?;
    if len < bytes {
        return Err(Error::Length(side, i));
    }
    Ok(())
}

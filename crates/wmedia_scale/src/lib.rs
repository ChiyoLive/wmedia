#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod color;
mod convert;
mod view;

use wmedia_core::{ColorTags, Frame, FrameMut, PixelFormat, PixelLayout, Plane, PlaneMut, Video};
use wmedia_dsp::pixel::{Layout, Matrix, Tap};

pub use view::Source;

/// Dimensions, layout and interpretation fixed for one side of a conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image {
    /// Visible extent. Each dimension must be at most 65,535.
    pub size: Video,
    /// Byte layout of the planes.
    pub format: PixelFormat,
    /// Input interpretation or requested output tags. See the color rules.
    pub color: Option<ColorTags>,
}

impl Image {
    /// Declare a layout without color tags.
    pub const fn new(size: Video, format: PixelFormat) -> Self {
        Self {
            size,
            format,
            color: None,
        }
    }

    /// Give the input interpretation or request a specific output.
    pub const fn with_color(mut self, color: ColorTags) -> Self {
        self.color = Some(color);
        self
    }

    fn rgb(self) -> bool {
        matches!(self.format, PixelFormat::Rgba | PixelFormat::Bgra)
    }

    fn validate(self) -> Result<(), Error> {
        if !matches!(
            self.format,
            PixelFormat::Yuv420p | PixelFormat::Nv12 | PixelFormat::Bgra | PixelFormat::Rgba
        ) {
            return Err(Error::Unsupported(self.format));
        }
        let (w, h) = dimensions(self.size);
        if w > 65535 || h > 65535 {
            return Err(Error::Dimensions(self.size));
        }
        for i in 0..self.format.planes() {
            self.format
                .shape(self.size, i)
                .and_then(|(row, rows)| row.checked_mul(rows))
                .filter(|&len| len <= isize::MAX as usize)
                .ok_or(Error::Dimensions(self.size))?;
        }
        Ok(())
    }
}

/// How to handle a straight (unassociated) alpha channel.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub enum Alpha {
    /// Keep alpha, filtering it with premultiplied color on resize.
    #[default]
    Preserve,
    /// Allow conversion to a format without alpha. Ignore alpha in that conversion.
    Discard,
    /// Premultiplied inputs cannot be converted by this version.
    Premultiplied,
}

/// Resampling kernel.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub enum Filter {
    /// Interpolate the two adjacent samples on each axis.
    #[default]
    Bilinear,
}

/// Options shared by all frames. Defaults preserve alpha and detect SIMD once.
#[derive(Clone, Copy, Default, Debug)]
pub struct Options {
    /// Alpha policy.
    pub alpha: Alpha,
    /// Resampling kernel.
    pub filter: Filter,
    /// Force portable kernels for differential testing.
    pub scalar: bool,
}

/// Side of a failing conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Read-only input.
    Input,
    /// Writable output.
    Output,
}

/// Parameters and views are checked before the first output byte is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A dimension exceeds the supported limit or the image cannot be addressed.
    Dimensions(Video),
    /// Cannot convert this layout.
    Unsupported(PixelFormat),
    /// Conversion needs an explicit YUV matrix and range.
    MissingColor,
    /// Unknown matrix for this conversion or invalid RGB interpretation.
    Color(ColorTags),
    /// The requested transform would change primaries, transfer or YUV interpretation.
    ColorChange,
    /// Alpha loss was not allowed, or the input is premultiplied.
    Alpha(Alpha),
    /// A pooled image or frame has a different layout, extent or interpretation.
    Changed(Side, Image),
    /// Wrong number of planes. Contains the count supplied.
    Planes(Side, PixelFormat, usize),
    /// A plane's row stride is too small. Contains its zero-based index.
    Stride(Side, usize),
    /// A plane is too short. Contains its zero-based index.
    Length(Side, usize),
    /// A plane's extent overflows. Contains its zero-based index.
    Overflow(Side, usize),
    /// Could not reserve the sampling tables.
    Allocation,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "image conversion failed ({self:?})")
    }
}

impl std::error::Error for Error {}

fn dimensions(size: Video) -> (usize, usize) {
    (size.width.get() as usize, size.height.get() as usize)
}

struct Grid {
    x: Vec<Tap>,
    y: Vec<Tap>,
}

impl Grid {
    fn new(src: Video, dst: Video, src_step: usize, dst_step: usize) -> Result<Self, Error> {
        let axis = |s: usize, d: usize| {
            let count = d.div_ceil(dst_step);
            let mut taps = Vec::new();
            taps.try_reserve_exact(count)
                .map_err(|_| Error::Allocation)?;
            let ratio = (s * dst_step) as f64 / (d * src_step) as f64;
            for n in 0..count {
                taps.push(Tap::linear(
                    (n as f64 + 0.5) * ratio - 0.5,
                    s.div_ceil(src_step),
                ));
            }
            Ok(taps)
        };
        let (sw, sh) = dimensions(src);
        let (dw, dh) = dimensions(dst);
        Ok(Self {
            x: axis(sw, dw)?,
            y: axis(sh, dh)?,
        })
    }

    fn bytes(&self) -> usize {
        (self.x.capacity() + self.y.capacity()) * size_of::<Tap>()
    }
}

/// An immutable, reusable CPU conversion. Takes no ownership of either image.
pub struct Plan {
    src: Image,
    dst: Image,
    layout: Layout,
    full: Option<Grid>,
    chroma: Option<Grid>,
    matrix: Option<Matrix>,
}

impl Plan {
    /// Validate both formats and prepare center-aligned samples for the requested size.
    pub fn new(src: Image, mut dst: Image, options: Options) -> Result<Self, Error> {
        src.validate()?;
        dst.validate()?;
        if options.alpha == Alpha::Premultiplied
            || (src.rgb() && !dst.rgb() && options.alpha != Alpha::Discard)
        {
            return Err(Error::Alpha(options.alpha));
        }
        let matrix = color::resolve(src, &mut dst)?;
        let resize = src.size != dst.size;
        let full = resize
            .then(|| Grid::new(src.size, dst.size, 1, 1))
            .transpose()?;
        let chroma = (!src.rgb() && (resize || dst.rgb()))
            .then(|| Grid::new(src.size, dst.size, 2, if dst.rgb() { 1 } else { 2 }))
            .transpose()?;
        Ok(Self {
            src,
            dst,
            full,
            chroma,
            matrix,
            layout: if options.scalar {
                Layout::scalar()
            } else {
                Layout::detect()
            },
        })
    }

    /// Exact output layout and resolved tags for external buffers and encoder settings.
    pub fn output(&self) -> Image {
        self.dst
    }

    /// The original frame can be forwarded, including its declared tags.
    pub fn passthrough(&self) -> bool {
        self.src == self.dst
    }

    /// Bytes reserved for sampling tables. The converter needs no scratch images.
    pub fn workspace_bytes(&self) -> usize {
        self.full.iter().chain(&self.chroma).map(Grid::bytes).sum()
    }

    /// Number of chroma pairs in a vector, one for the portable layout kernels.
    pub fn layout_width(&self) -> usize {
        self.layout.width()
    }

    /// Convert external planes with the interpretation declared at construction.
    /// Timing and damage remain the caller's responsibility.
    pub fn convert(&self, src: &[Plane<'_>], dst: &mut [PlaneMut<'_>]) -> Result<(), Error> {
        view::check(
            self.src,
            Side::Input,
            src.iter().map(|p| (p.data.len(), p.stride)),
        )?;
        view::check(
            self.dst,
            Side::Output,
            dst.iter().map(|p| (p.data.len(), p.stride)),
        )?;
        self.run(src, dst);
        Ok(())
    }

    /// Write a borrowed frame, checking that its interpretation still matches this plan.
    pub fn write<'a>(
        &self,
        src: impl Into<Source<'a>>,
        dst: &mut [PlaneMut<'_>],
    ) -> Result<(), Error> {
        let src = src.into();
        src.check(self.src)?;
        self.convert(src.planes(), dst)
    }

    /// Convert directly into one slot, freeze it and transfer frame metadata.
    pub fn frame<'a, P: PixelLayout>(
        &self,
        src: impl Into<Source<'a>>,
        mut dst: FrameMut<'_, P>,
    ) -> Result<Frame<P>, Error> {
        if P::FORMAT != self.dst.format || dst.size() != self.dst.size {
            return Err(Error::Changed(
                Side::Output,
                Image::new(dst.size(), P::FORMAT),
            ));
        }
        let src = src.into();
        let (pts, damaged) = (src.pts, src.damaged);
        {
            let mut planes = dst.planes_mut();
            let mut views: [_; 3] = std::array::from_fn(|_| {
                planes.next().unwrap_or(PlaneMut {
                    data: &mut [],
                    stride: 0,
                })
            });
            self.write(src, &mut views[..P::FORMAT.planes()])?;
        }
        let mut out = dst.freeze();
        out.pts = pts;
        out.damaged = damaged;
        out.color = self.dst.color;
        Ok(out)
    }
}

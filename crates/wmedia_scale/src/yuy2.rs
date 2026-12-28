use super::{
    Alpha, ColorTags, Error, Grid, Image, Options, PixelFormat, Plane, PlaneMut, Side, Video,
    color, convert, dimensions, view,
};
use wmedia_dsp::pixel::Matrix;

/// Camera input in Y0 U Y1 V byte order. This is a CPU-only borrowed layout.
pub struct Yuy2Plan {
    input: Video,
    output: Image,
    luma: Grid,
    chroma: Grid,
    matrix: Matrix,
}

impl Yuy2Plan {
    /// Require even input width and an RGBA or BGRA destination.
    pub fn new(
        input: Video,
        color: ColorTags,
        mut output: Image,
        options: Options,
    ) -> Result<Self, Error> {
        output.validate()?;
        if !output.rgb() {
            return Err(Error::Unsupported(output.format));
        }
        if options.alpha == Alpha::Premultiplied {
            return Err(Error::Alpha(options.alpha));
        }
        let (w, h) = dimensions(input);
        if !w.is_multiple_of(2) {
            return Err(Error::OddWidth(input));
        }
        if w > 65535
            || h > 65535
            || (w * 2)
                .checked_mul(h)
                .is_none_or(|n| n > isize::MAX as usize)
        {
            return Err(Error::Dimensions(input));
        }
        // Color semantics of 8-bit 4:2:2, independent of the packing.
        let yuv = Image::new(input, PixelFormat::Nv16).with_color(color);
        let matrix = color::resolve(yuv, &mut output)?.ok_or(Error::MissingColor)?;
        Ok(Self {
            input,
            output,
            matrix,
            luma: Grid::full(input, output.size, options.filter)?,
            chroma: Grid::new(input, output.size, [2, 1], 1, options.filter)?,
        })
    }

    /// Actual output including full-range RGB tags.
    pub fn output(&self) -> Image {
        self.output
    }

    /// Bytes reserved for the sampling tables.
    pub fn workspace_bytes(&self) -> usize {
        self.luma.bytes() + self.chroma.bytes()
    }

    /// Check both planes, then convert visible rows directly into the caller's buffer.
    pub fn convert(&self, src: Plane<'_>, mut dst: PlaneMut<'_>) -> Result<(), Error> {
        let (sw, sh) = dimensions(self.input);
        let (w, h) = dimensions(self.output.size);
        view::check_plane(Side::Input, 0, src.data.len(), src.stride, 2 * sw, sh)?;
        view::check_plane(Side::Output, 0, dst.data.len(), dst.stride, 4 * w, h)?;
        let bgr = self.output.format == PixelFormat::Bgra;
        for y in 0..h {
            for (x, d) in convert::output(&mut dst, y, w * 4)
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                let [l] = self
                    .luma
                    .sample(x, y, |x, y| [src.data[src.stride * y + 2 * x] as f32]);
                let [u, v] = self.chroma.sample(x, y, |x, y| {
                    let at = src.stride * y + 4 * x;
                    [src.data[at + 1] as f32, src.data[at + 3] as f32]
                });
                let [r, g, b] = self.matrix.rgb([l, u, v]);
                convert::store(d, [r, g, b, 255.], bgr);
            }
        }
        Ok(())
    }
}

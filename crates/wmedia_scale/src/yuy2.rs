use super::{
    Alpha, ColorTags, Error, Grid, Image, Options, PixelFormat, Plane, PlaneMut, Side, Video,
    color, dimensions, view,
};
use wmedia_dsp::pixel::{Conversion, Layout, Matrix};

/// Camera input in Y0 U Y1 V byte order. This is a CPU-only borrowed layout.
pub struct Yuy2Plan {
    input: Video,
    output: Image,
    luma: Grid,
    chroma: Grid,
    matrix: Matrix,
    layout: Layout,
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
            layout: if options.portable {
                Layout::portable()
            } else {
                Layout::detect()
            },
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

        self.layout.convert(
            Conversion::Yuy2 {
                full: self.luma.view(),
                chroma: self.chroma.view(),
                matrix: self.matrix,
                bgr: self.output.format == PixelFormat::Bgra,
            },
            [w, h],
            &[src],
            std::slice::from_mut(&mut dst),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_matches_detection_on_a_partial_row() {
        let src = Video::new(8, 3).unwrap();
        let dst = Image::new(Video::new(7, 5).unwrap(), PixelFormat::Bgra);
        let data = std::array::from_fn::<_, 50, _>(|i| (i * 113) as u8);
        let mut plan = Yuy2Plan::new(src, ColorTags::BT601_525, dst, Options::default()).unwrap();
        let run = |plan: &Yuy2Plan| {
            let mut bytes = [0x42; 144];
            plan.convert(
                Plane {
                    data: &data,
                    stride: 17,
                },
                PlaneMut {
                    data: &mut bytes,
                    stride: 29,
                },
            )
            .unwrap();
            bytes
        };
        let detected = run(&plan);
        plan.layout = Layout::new(fearless_simd::Level::fallback());
        assert_eq!(detected, run(&plan));
    }
}

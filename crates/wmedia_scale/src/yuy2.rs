use super::{
    Alpha, ColorTags, Error, Grid, Image, Options, PixelFormat, Plane, PlaneMut, Side, Video,
    color, convert, dimensions, view,
};
use fearless_simd::{Level, Simd, SimdBase, dispatch, f32x4 as F};
use wmedia_dsp::pixel::Matrix;

/// Camera input in Y0 U Y1 V byte order. This is a CPU-only borrowed layout.
pub struct Yuy2Plan {
    input: Video,
    output: Image,
    luma: Grid,
    chroma: Grid,
    matrix: Matrix,
    level: Level,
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
            level: Level::baseline(),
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
        dispatch!(self.level, s => self.rows(s, src, &mut dst, w, h));
        Ok(())
    }

    #[inline(always)]
    fn rows<S: Simd>(&self, s: S, src: Plane<'_>, dst: &mut PlaneMut<'_>, w: usize, h: usize) {
        let bgr = self.output.format == PixelFormat::Bgra;
        for y in 0..h {
            for (j, d) in convert::output(dst, y, w * 4).chunks_mut(16).enumerate() {
                let x = convert::columns(j * 4, w);
                let [l] = self.luma.sample(s, x, y, |col, row| {
                    [F::from_fn(s, |i| {
                        src.data[src.stride * row + 2 * col[i]] as f32
                    })]
                });
                let [u, v] = self.chroma.sample(s, x, y, |col, row| {
                    [1, 3].map(|k| {
                        F::from_fn(s, |i| src.data[src.stride * row + 4 * col[i] + k] as f32)
                    })
                });
                let [r, g, b] = self.matrix.rgb([l, u, v]);
                wmedia_dsp::pixel::store(d, [r, g, b, F::splat(s, 255.)], bgr);
            }
        }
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
        plan.level = Level::fallback();
        assert_eq!(detected, run(&plan));
    }
}

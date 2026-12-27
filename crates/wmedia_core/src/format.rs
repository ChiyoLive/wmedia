use crate::Video;

/// Memory layout of a picture, shared by encoders, decoders and conversion.
///
/// Samples of ten bits use the upper bits of 16-bit little-endian words.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum PixelFormat {
    /// 8-bit 4:2:0 in three planes.
    Yuv420p,
    /// 8-bit 4:2:0 in three planes and a fourth one with full-size alpha. Zero
    /// is transparent, and the colors are not multiplied with it.
    Yuva420p,
    /// 8-bit 4:2:0, luma and interleaved chroma.
    Nv12,
    /// 10-bit 4:2:0, luma and interleaved chroma.
    P010,
    /// 8-bit 4:2:2, luma and interleaved chroma.
    Nv16,
    /// 10-bit 4:2:2, luma and interleaved chroma.
    P210,
    /// 8-bit 4:4:4 in three planes.
    Yuv444p,
    /// 10-bit 4:4:4 in three planes.
    Yuv444p10,
    /// Packed 4:4:4 with the bytes V, U, Y, A.
    Ayuv,
    /// Packed bytes B, G, R, A.
    Bgra,
    /// Packed bytes R, G, B, A.
    Rgba,
    /// 32-bit words with blue in the lowest ten bits.
    Bgr10A2,
    /// 32-bit words with red in the lowest ten bits.
    Rgb10A2,
}

impl PixelFormat {
    /// Every format.
    pub const ALL: [Self; 13] = [
        Self::Yuv420p,
        Self::Yuva420p,
        Self::Nv12,
        Self::P010,
        Self::Nv16,
        Self::P210,
        Self::Yuv444p,
        Self::Yuv444p10,
        Self::Ayuv,
        Self::Bgra,
        Self::Rgba,
        Self::Bgr10A2,
        Self::Rgb10A2,
    ];

    /// Chroma resolution, or `None` for RGB.
    pub const fn chroma(self) -> Option<Chroma> {
        match self {
            Self::Yuv420p | Self::Yuva420p | Self::Nv12 | Self::P010 => Some(Chroma::Yuv420),
            Self::Nv16 | Self::P210 => Some(Chroma::Yuv422),
            Self::Yuv444p | Self::Yuv444p10 | Self::Ayuv => Some(Chroma::Yuv444),
            Self::Bgra | Self::Rgba | Self::Bgr10A2 | Self::Rgb10A2 => None,
        }
    }

    /// Bits per color sample.
    pub const fn depth(self) -> BitDepth {
        match self {
            Self::P010 | Self::P210 | Self::Yuv444p10 | Self::Bgr10A2 | Self::Rgb10A2 => {
                BitDepth::Ten
            }
            _ => BitDepth::Eight,
        }
    }

    /// Number of planes.
    pub const fn planes(self) -> usize {
        match self {
            Self::Yuva420p => 4,
            Self::Yuv420p | Self::Yuv444p | Self::Yuv444p10 => 3,
            Self::Nv12 | Self::P010 | Self::Nv16 | Self::P210 => 2,
            Self::Ayuv | Self::Bgra | Self::Rgba | Self::Bgr10A2 | Self::Rgb10A2 => 1,
        }
    }

    /// Visible bytes per row and number of rows of one plane. Odd sizes round
    /// the chroma up. Returns `None` for a missing plane or on overflow.
    pub fn shape(self, size: Video, plane: usize) -> Option<(usize, usize)> {
        if plane >= self.planes() {
            return None;
        }
        let (w, h) = (size.width.get() as usize, size.height.get() as usize);
        let bytes = match self.depth() {
            _ if self.planes() == 1 => 4,
            BitDepth::Eight => 1,
            BitDepth::Ten => 2,
        };
        if plane == 0 || plane == 3 {
            return Some((w.checked_mul(bytes)?, h));
        }
        let (columns, rows) = match self.chroma()? {
            Chroma::Yuv420 => (w.div_ceil(2), h.div_ceil(2)),
            Chroma::Yuv422 => (w.div_ceil(2), h),
            Chroma::Yuv444 => (w, h),
        };
        // Two planes hold both chroma samples in one row.
        let samples = if self.planes() == 2 { 2 } else { 1 };
        Some((columns.checked_mul(samples * bytes)?, rows))
    }
}

/// Chroma resolution relative to luma.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Chroma {
    /// Half width and half height.
    Yuv420,
    /// Half width.
    Yuv422,
    /// Full size.
    Yuv444,
}

/// Bits per sample.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum BitDepth {
    /// 8 bits.
    Eight,
    /// 10 bits.
    Ten,
}

/// How to interpret the samples of a picture or stream. The numbers are the
/// code points of ITU-T H.273, which H.264, HEVC, AV1 and the containers
/// share. Two means unspecified. Setting these tags converts nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ColorTags {
    /// colour_primaries.
    pub primaries: u8,
    /// transfer_characteristics.
    pub transfer: u8,
    /// matrix_coefficients.
    pub matrix: u8,
    /// Luma covers 0 to 255 instead of 16 to 235.
    pub full_range: bool,
}

impl ColorTags {
    /// BT.709 in limited range, the usual choice for HD video.
    pub const BT709: Self = Self::limited(1, 1, 1);
    /// BT.601 with 525-line primaries (SMPTE 170M) in limited range.
    pub const BT601_525: Self = Self::limited(6, 6, 6);
    /// BT.2020 primaries, ten-bit transfer code and non-constant luminance
    /// in limited range.
    pub const BT2020: Self = Self::limited(9, 14, 9);

    const fn limited(primaries: u8, transfer: u8, matrix: u8) -> Self {
        Self {
            primaries,
            transfer,
            matrix,
            full_range: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_round_chroma_up_and_refuse_missing_planes() {
        let size = Video {
            width: 5.try_into().unwrap(),
            height: 3.try_into().unwrap(),
        };
        let expected: [&[(usize, usize)]; 13] = [
            &[(5, 3), (3, 2), (3, 2)],
            &[(5, 3), (3, 2), (3, 2), (5, 3)],
            &[(5, 3), (6, 2)],
            &[(10, 3), (12, 2)],
            &[(5, 3), (6, 3)],
            &[(10, 3), (12, 3)],
            &[(5, 3); 3],
            &[(10, 3); 3],
            &[(20, 3)],
            &[(20, 3)],
            &[(20, 3)],
            &[(20, 3)],
            &[(20, 3)],
        ];
        for (format, shapes) in PixelFormat::ALL.into_iter().zip(expected) {
            assert_eq!(format.planes(), shapes.len(), "{format:?}");
            for (i, &shape) in shapes.iter().enumerate() {
                assert_eq!(format.shape(size, i), Some(shape), "{format:?} {i}");
            }
            assert_eq!(format.shape(size, shapes.len()), None);
        }
    }
}

//! Colour description in the VUI of a sequence parameter set.
use crate::{
    Error,
    bits::{BitReader, BitWriter},
};

/// How a player should interpret the samples. The numbers are the code
/// points of ITU-T H.264 tables E-3, E-4 and E-5. Two means unspecified.
/// Setting these tags does not convert any samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

    pub(crate) fn write(self, w: &mut BitWriter) -> Result<(), Error> {
        let codes = [self.primaries, self.transfer, self.matrix];
        // Zero is reserved, or an RGB matrix that 4:2:0 cannot use.
        if codes.iter().any(|&n| n == 0 || n == 3) {
            return Err(Error::Range);
        }
        w.bits(5, 3)?; // unspecified video_format
        w.flag(self.full_range);
        w.flag(true); // colour_description_present_flag
        for n in codes {
            w.bits(n.into(), 8)?;
        }
        Ok(())
    }

    pub(crate) fn read(r: &mut BitReader<'_>) -> Result<Self, Error> {
        r.bits(3)?; // video_format
        let full_range = r.flag()?;
        let mut codes = [2; 3];
        if r.flag()? {
            for n in &mut codes {
                *n = r.bits(8)? as u8;
            }
        }
        let [primaries, transfer, matrix] = codes;
        Ok(Self {
            primaries,
            transfer,
            matrix,
            full_range,
        })
    }
}

#[test]
fn tags_survive_the_sps_and_leave_timing_alone() {
    use crate::{BaselineInfo, Layout, ParameterSets, nal};
    use wmedia_core::{Codec, TimeBase, Video};
    let size = Video {
        width: 1920.try_into().unwrap(),
        height: 1080.try_into().unwrap(),
    };
    let interval = TimeBase::new(1001, 60000).unwrap();
    let full = ColorTags {
        full_range: true,
        ..ColorTags::BT601_525
    };
    for layout in [Layout::Baseline, Layout::Main, Layout::HighPyramid] {
        for color in [
            None,
            Some(ColorTags::BT709),
            Some(ColorTags::BT2020),
            Some(full),
        ] {
            let sets = ParameterSets::tagged(size, interval, layout, None, color).unwrap();
            let (_, _, data) = crate::H264::describe(&sets);
            let sps = nal::split_annex_b(&data).unwrap()[0];
            let info = BaselineInfo::read(sps).unwrap();
            assert_eq!(info.color, color);
            assert_eq!(info.interval, Some(interval));
            assert_eq!(info.size, size);
        }
    }
    for matrix in [0, 3] {
        let bad = ColorTags {
            matrix,
            ..ColorTags::BT709
        };
        assert!(matches!(
            ParameterSets::tagged(size, interval, Layout::High, None, Some(bad)),
            Err(Error::Range)
        ));
    }
}

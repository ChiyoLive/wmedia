//! Colour description in the VUI of a sequence parameter set.
use crate::{
    Error,
    bits::{BitReader, BitWriter},
};
use wmedia_core::ColorTags;

pub(crate) fn write(tags: ColorTags, w: &mut BitWriter) -> Result<(), Error> {
    let codes = [tags.primaries, tags.transfer, tags.matrix];
    // Zero is reserved, or an RGB matrix that 4:2:0 cannot use.
    if codes.iter().any(|&n| n == 0 || n == 3) {
        return Err(Error::Range);
    }
    w.bits(5, 3)?; // unspecified video_format
    w.flag(tags.full_range);
    w.flag(true); // colour_description_present_flag
    for n in codes {
        w.bits(n.into(), 8)?;
    }
    Ok(())
}

pub(crate) fn read(r: &mut BitReader<'_>) -> Result<ColorTags, Error> {
    r.bits(3)?; // video_format
    let full_range = r.flag()?;
    let mut codes = [2; 3];
    if r.flag()? {
        for n in &mut codes {
            *n = r.bits(8)? as u8;
        }
    }
    let [primaries, transfer, matrix] = codes;
    Ok(ColorTags {
        primaries,
        transfer,
        matrix,
        full_range,
    })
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

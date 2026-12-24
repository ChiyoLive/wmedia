use crate::{Error, bits::BitReader, color, nal::unescape};
use wmedia_core::{ColorTags, TimeBase, Video};

/// Metadata from a progressive Baseline, Main or 8-bit 4:2:0 High sequence parameter set.
#[derive(Debug, PartialEq, Eq)]
pub struct BaselineInfo {
    /// Visible size after cropping.
    pub size: Video,
    /// Bitstream level_idc.
    pub level_idc: u8,
    /// Nominal seconds per frame from VUI timing, when present.
    pub interval: Option<TimeBase>,
    /// Colour tags from the VUI, when present.
    pub color: Option<ColorTags>,
}

impl BaselineInfo {
    /// Read one SPS NAL including its header, without a start code. This
    /// metadata probe supports POC types 0 and 2. It stops after timing info
    /// and does not validate the remaining VUI or RBSP trailing bits.
    pub fn read(nal: &[u8]) -> Result<Self, Error> {
        let (&header, payload) = nal.split_first().ok_or(Error::Truncated)?;
        if header & 0x9f != 7 || header & 0x60 == 0 {
            return Err(Error::InvalidNal);
        }
        let raw = unescape(payload)?;
        let mut r = BitReader::new(&raw);
        let profile = r.bits(8)?;
        if !matches!(profile, 66 | 77 | 100) || r.bits(8)? & 3 != 0 {
            return Err(Error::Range);
        }
        let level_idc = r.bits(8)? as u8;
        if r.ue()? > 31 {
            return Err(Error::Range);
        }
        if profile == 100
            && (r.ue()? != 1 || r.ue()? != 0 || r.ue()? != 0 || r.flag()? || r.flag()?)
        {
            return Err(Error::Range);
        }
        if r.ue()? > 12 {
            return Err(Error::Range);
        }
        match r.ue()? {
            0 if r.ue()? <= 12 => (),
            2 => (),
            _ => return Err(Error::Range),
        }
        r.ue()?; // max_num_ref_frames
        r.flag()?; // gaps_in_frame_num_value_allowed_flag
        let cols = r.ue()?;
        let rows = r.ue()?;
        if !r.flag()? {
            return Err(Error::Range);
        } // frame_mbs_only_flag
        r.flag()?; // direct_8x8_inference_flag
        let crop = if r.flag()? {
            [r.ue()?, r.ue()?, r.ue()?, r.ue()?]
        } else {
            [0; 4]
        };
        let dimension = |minus_one: u32, first: u32, last: u32| {
            let visible =
                (i64::from(minus_one) + 1) * 16 - (i64::from(first) + i64::from(last)) * 2;
            u32::try_from(visible)
                .ok()
                .and_then(std::num::NonZeroU32::new)
                .ok_or(Error::Range)
        };
        let size = Video {
            width: dimension(cols, crop[0], crop[1])?,
            height: dimension(rows, crop[2], crop[3])?,
        };
        let (color, interval) = if r.flag()? {
            vui(&mut r)?
        } else {
            (None, None)
        };
        Ok(Self {
            size,
            level_idc,
            interval,
            color,
        })
    }
}

fn vui(r: &mut BitReader<'_>) -> Result<(Option<ColorTags>, Option<TimeBase>), Error> {
    if r.flag()? && r.bits(8)? == 255 {
        r.bits(32)?;
    } // extended SAR
    if r.flag()? {
        r.flag()?;
    } // overscan
    let color = if r.flag()? {
        Some(color::read(r)?)
    } else {
        None
    };
    if r.flag()? {
        r.ue()?;
        r.ue()?;
    } // chroma location
    if !r.flag()? {
        return Ok((color, None));
    }
    let units = r.bits(32)?;
    let scale = r.bits(32)?;
    r.flag()?; // fixed_frame_rate_flag
    let base = if scale.is_multiple_of(2) {
        TimeBase::new(units, scale / 2)
    } else {
        TimeBase::new(units.checked_mul(2).ok_or(Error::Range)?, scale)
    };
    Ok((color, Some(base.ok_or(Error::Range)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ParameterSets, nal::split_annex_b};

    #[test]
    fn read_visible_size_and_fractional_rate() {
        let size = Video {
            width: 1920.try_into().unwrap(),
            height: 1080.try_into().unwrap(),
        };
        let interval = TimeBase::new(1001, 60000).unwrap();
        let sets = ParameterSets::baseline(size, interval).unwrap();
        let units = split_annex_b(&sets.data).unwrap();
        assert_eq!(
            BaselineInfo::read(units[0]),
            Ok(BaselineInfo {
                size,
                interval: Some(interval),
                level_idc: 42,
                color: None,
            })
        );
        assert_eq!(BaselineInfo::read(units[1]), Err(Error::InvalidNal));
        assert_eq!(BaselineInfo::read(&units[0][..4]), Err(Error::Truncated));
    }
}

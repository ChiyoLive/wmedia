//! Sequence parameter sets with their video usability information.
use crate::{
    Error, Feature,
    bits::{BitReader, BitWriter},
    nal,
    scaling::ScalingLists,
};
use wmedia_core::{Chroma, ColorTags, TimeBase, Video};

/// Sequence parameter set (clause 7.3.2.1.1). The same structure is written by
/// encoders and read by decoders and containers.
///
/// The default describes one macroblock of progressive 8-bit 4:2:0 video in
/// Constrained Baseline. Use struct update syntax for everything else.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sps {
    /// profile_idc.
    pub profile: u8,
    /// constraint_set0_flag in the highest bit to constraint_set5_flag.
    pub constraints: u8,
    /// level_idc.
    pub level: u8,
    /// seq_parameter_set_id from 0 to 31.
    pub id: u8,
    /// Chroma resolution, or `None` for monochrome. Profiles before High are
    /// always 4:2:0 with 8 bits.
    pub chroma: Option<Chroma>,
    /// Code the planes of 4:4:4 as three monochrome pictures.
    pub separate_planes: bool,
    /// Bits per luma and chroma sample, from 8 to 14.
    pub bit_depth: [u8; 2],
    /// qpprime_y_zero_transform_bypass_flag.
    pub transform_bypass: bool,
    /// Scaling lists, or `None` for flat scaling.
    pub scaling: Option<ScalingLists>,
    /// Bits of frame_num, from 4 to 16.
    pub frame_num_bits: u8,
    /// How pictures signal their display order.
    pub order: PictureOrder,
    /// max_num_ref_frames, from 0 to 16.
    pub reference_frames: u8,
    /// gaps_in_frame_num_value_allowed_flag.
    pub frame_num_gaps: bool,
    /// Width in macroblocks.
    pub width_mbs: u32,
    /// Height in macroblocks, or in pairs of them unless
    /// [frame_only](Self::frame_only) is set.
    pub height_units: u32,
    /// frame_mbs_only_flag. All pictures are progressive frames.
    pub frame_only: bool,
    /// mb_adaptive_frame_field_flag.
    pub adaptive_fields: bool,
    /// direct_8x8_inference_flag.
    pub direct_8x8_inference: bool,
    /// Cropped columns at the left and right and rows at the top and bottom,
    /// in units of the chroma format.
    pub crop: [u32; 4],
    /// Video usability information.
    pub vui: Option<Vui>,
}

/// Derivation of the picture order count (clause 8.2.1).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PictureOrder {
    /// Type 0: every picture carries the low bits of its count.
    Explicit {
        /// Number of bits, from 4 to 16.
        bits: u8,
    },
    /// Type 1: a repeating pattern of offsets plus corrections.
    Pattern {
        /// Slices carry no corrections.
        no_corrections: bool,
        /// offset_for_non_ref_pic.
        non_reference: i32,
        /// offset_for_top_to_bottom_field.
        bottom: i32,
        /// Offsets of the reference pictures in one cycle, at most 255.
        cycle: Vec<i32>,
    },
    /// Type 2: display order is decoding order.
    Decoding,
}

/// Video usability information (annex E).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Vui {
    /// Width and height of one sample.
    pub sample_aspect: Option<(u16, u16)>,
    /// overscan_appropriate_flag.
    pub overscan: Option<bool>,
    /// video_format, 5 if unspecified. Transmitted together with the color tags.
    pub video_format: u8,
    /// Interpretation of the samples.
    pub color: Option<ColorTags>,
    /// Chroma sample position of the top and bottom field.
    pub chroma_location: Option<(u8, u8)>,
    /// Field rate.
    pub timing: Option<Timing>,
    /// Buffer model of the NAL stream.
    pub nal_hrd: Option<Hrd>,
    /// Buffer model of the slice data.
    pub vcl_hrd: Option<Hrd>,
    /// low_delay_hrd_flag. Transmitted together with a buffer model.
    pub low_delay: bool,
    /// Picture timing messages contain pic_struct.
    pub picture_structure: bool,
    /// Limits that decoders can rely on.
    pub restrictions: Option<Restrictions>,
}

/// Duration of one field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Timing {
    /// num_units_in_tick.
    pub units: u32,
    /// time_scale.
    pub scale: u32,
    /// fixed_frame_rate_flag.
    pub fixed: bool,
}

/// Hypothetical reference decoder parameters (clause E.1.2).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Hrd {
    /// bit_rate_scale.
    pub bitrate_scale: u8,
    /// cpb_size_scale.
    pub buffer_scale: u8,
    /// bit_rate_value_minus1, cpb_size_value_minus1 and cbr_flag of 1 to 32
    /// schedules.
    pub schedules: Vec<(u32, u32, bool)>,
    /// initial_cpb_removal_delay_length_minus1.
    pub initial_delay_bits: u8,
    /// cpb_removal_delay_length_minus1.
    pub removal_delay_bits: u8,
    /// dpb_output_delay_length_minus1.
    pub output_delay_bits: u8,
    /// time_offset_length.
    pub time_offset_bits: u8,
}

/// Bitstream restrictions of the video usability information.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Restrictions {
    /// motion_vectors_over_pic_boundaries_flag.
    pub motion_over_edges: bool,
    /// max_bytes_per_pic_denom.
    pub picture_bytes_denominator: u32,
    /// max_bits_per_mb_denom.
    pub macroblock_bits_denominator: u32,
    /// log2_max_mv_length_horizontal and log2_max_mv_length_vertical.
    pub log2_motion: [u32; 2],
    /// max_num_reorder_frames.
    pub reorder_frames: u32,
    /// max_dec_frame_buffering.
    pub buffered_frames: u32,
}

impl Default for Vui {
    fn default() -> Self {
        Self {
            sample_aspect: None,
            overscan: None,
            video_format: 5,
            color: None,
            chroma_location: None,
            timing: None,
            nal_hrd: None,
            vcl_hrd: None,
            low_delay: false,
            picture_structure: false,
            restrictions: None,
        }
    }
}

impl Default for Sps {
    fn default() -> Self {
        Self {
            profile: 66,
            constraints: 0xc0,
            level: 10,
            id: 0,
            chroma: Some(Chroma::Yuv420),
            separate_planes: false,
            bit_depth: [8; 2],
            transform_bypass: false,
            scaling: None,
            frame_num_bits: 4,
            order: PictureOrder::Decoding,
            reference_frames: 1,
            frame_num_gaps: false,
            width_mbs: 1,
            height_units: 1,
            frame_only: true,
            adaptive_fields: false,
            direct_8x8_inference: true,
            crop: [0; 4],
            vui: None,
        }
    }
}

// In macroblocks. Level 6.2 allows 139,264 of them and √(8 × 139,264) per side.
const LONGEST_SIDE: u32 = 1055;

fn number<T: TryFrom<u32>>(value: u32, limit: u32) -> Result<T, Error> {
    if value > limit {
        return Err(Error::Range);
    }
    T::try_from(value).map_err(|_| Error::Range)
}

impl Sps {
    pub(crate) fn read_id(unit: &[u8]) -> Result<u8, Error> {
        let raw = nal::parameter_set(unit, 7)?;
        let mut r = BitReader::new(&raw);
        r.skip(24)?;
        number(r.ue()?, 31)
    }

    /// Read one NAL unit including its header, without a start code. Data
    /// after the known syntax is ignored.
    pub fn read(unit: &[u8]) -> Result<Self, Error> {
        let raw = nal::parameter_set(unit, 7)?;
        let mut r = BitReader::new(&raw);
        let mut s = Self {
            profile: r.bits(8)? as u8,
            constraints: r.bits(8)? as u8,
            level: r.bits(8)? as u8,
            id: number(r.ue()?, 31)?,
            ..Self::default()
        };
        if s.describes_format() {
            s.chroma = match r.ue()? {
                0 => None,
                1 => Some(Chroma::Yuv420),
                2 => Some(Chroma::Yuv422),
                3 => Some(Chroma::Yuv444),
                _ => return Err(Error::Range),
            };
            s.separate_planes = s.chroma == Some(Chroma::Yuv444) && r.flag()?;
            for depth in &mut s.bit_depth {
                *depth = 8 + number::<u8>(r.ue()?, 6)?;
            }
            s.transform_bypass = r.flag()?;
            if r.flag()? {
                s.scaling = Some(ScalingLists::read(&mut r, s.large_lists())?);
            }
        }
        s.frame_num_bits = 4 + number::<u8>(r.ue()?, 12)?;
        s.order = match r.ue()? {
            0 => PictureOrder::Explicit {
                bits: 4 + number::<u8>(r.ue()?, 12)?,
            },
            1 => PictureOrder::Pattern {
                no_corrections: r.flag()?,
                non_reference: r.se()?,
                bottom: r.se()?,
                cycle: {
                    let count: u8 = number(r.ue()?, 255)?;
                    (0..count).map(|_| r.se()).collect::<Result<_, _>>()?
                },
            },
            2 => PictureOrder::Decoding,
            _ => return Err(Error::Range),
        };
        s.reference_frames = number(r.ue()?, 16)?;
        s.frame_num_gaps = r.flag()?;
        s.width_mbs = 1 + number::<u32>(r.ue()?, LONGEST_SIDE - 1)?;
        s.height_units = 1 + number::<u32>(r.ue()?, LONGEST_SIDE - 1)?;
        s.frame_only = r.flag()?;
        s.adaptive_fields = !s.frame_only && r.flag()?;
        s.direct_8x8_inference = r.flag()?;
        if r.flag()? {
            for n in &mut s.crop {
                *n = r.ue()?;
            }
        }
        if s.size().is_none() {
            return Err(Error::Range);
        }
        if r.flag()? {
            s.vui = Some(Vui::read(&mut r)?);
        }
        Ok(s)
    }

    /// Write one NAL unit with a four-byte start code.
    pub fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        if self.size().is_none()
            || self.width_mbs.max(self.height_units) > LONGEST_SIDE
            || !(4..=16).contains(&self.frame_num_bits)
            || self.reference_frames > 16
            || self.id > 31
            || (!self.describes_format()
                && (self.chroma, self.bit_depth) != (Some(Chroma::Yuv420), [8; 2]))
        {
            return Err(Error::Range);
        }
        let mut w = BitWriter::default();
        for n in [self.profile, self.constraints, self.level] {
            w.bits(n.into(), 8)?;
        }
        w.ue(self.id.into());
        if self.describes_format() {
            w.ue(self.chroma.map_or(0, |c| c as u32 + 1));
            if self.chroma == Some(Chroma::Yuv444) {
                w.flag(self.separate_planes);
            }
            for depth in self.bit_depth {
                w.ue(u32::from(depth).checked_sub(8).ok_or(Error::Range)?);
            }
            w.flag(self.transform_bypass);
            w.flag(self.scaling.is_some());
            if let Some(lists) = &self.scaling {
                lists.write(&mut w, self.large_lists())?;
            }
        }
        w.ue(u32::from(self.frame_num_bits) - 4);
        match &self.order {
            PictureOrder::Explicit { bits } => {
                if !(4..=16).contains(bits) {
                    return Err(Error::Range);
                }
                w.ue(0);
                w.ue(u32::from(*bits) - 4);
            }
            PictureOrder::Pattern {
                no_corrections,
                non_reference,
                bottom,
                cycle,
            } => {
                w.ue(1);
                w.flag(*no_corrections);
                w.se(*non_reference);
                w.se(*bottom);
                w.ue(u8::try_from(cycle.len()).map_err(|_| Error::Range)?.into());
                for &offset in cycle {
                    w.se(offset);
                }
            }
            PictureOrder::Decoding => w.ue(2),
        }
        w.ue(self.reference_frames.into());
        w.flag(self.frame_num_gaps);
        w.ue(self.width_mbs - 1);
        w.ue(self.height_units - 1);
        w.flag(self.frame_only);
        if !self.frame_only {
            w.flag(self.adaptive_fields);
        }
        w.flag(self.direct_8x8_inference);
        w.flag(self.crop != [0; 4]);
        if self.crop != [0; 4] {
            for n in self.crop {
                w.ue(n);
            }
        }
        w.flag(self.vui.is_some());
        if let Some(vui) = &self.vui {
            vui.write(&mut w, self.chroma == Some(Chroma::Yuv444))?;
        }
        nal::append_annex_b(out, 0x67, &w.finish_rbsp())
    }

    // Whether the profile makes the set describe the sample format.
    pub(crate) fn describes_format(&self) -> bool {
        matches!(
            self.profile,
            100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
        )
    }

    fn large_lists(&self) -> usize {
        if self.chroma == Some(Chroma::Yuv444) {
            6
        } else {
            2
        }
    }

    /// Height of a frame in macroblocks.
    pub fn height_mbs(&self) -> u32 {
        self.height_units << u32::from(!self.frame_only)
    }

    /// Visible size after cropping, or `None` if nothing remains.
    pub fn size(&self) -> Option<Video> {
        let (x, y) = match self.chroma {
            _ if self.separate_planes => (1, 1),
            None | Some(Chroma::Yuv444) => (1, 1),
            Some(Chroma::Yuv420) => (2, 2),
            Some(Chroma::Yuv422) => (2, 1),
        };
        let visible = |mbs: u32, unit: u64, first: u32, last: u32| {
            let cropped = (u64::from(first) + u64::from(last)) * unit;
            u32::try_from((u64::from(mbs) * 16).checked_sub(cropped)?).ok()
        };
        let [left, right, top, bottom] = self.crop;
        Video::new(
            visible(self.width_mbs, x, left, right)?,
            visible(
                self.height_mbs(),
                y << u32::from(!self.frame_only),
                top,
                bottom,
            )?,
        )
    }

    /// Nominal seconds per frame, or `None` without usable timing.
    pub fn interval(&self) -> Option<TimeBase> {
        let Timing { units, scale, .. } = self.vui.as_ref()?.timing?;
        if scale.is_multiple_of(2) {
            TimeBase::new(units, scale / 2)
        } else {
            TimeBase::new(units.checked_mul(2)?, scale)
        }
    }

    /// Interpretation of the samples, if transmitted.
    pub fn color(&self) -> Option<ColorTags> {
        self.vui.as_ref()?.color
    }

    /// Refuse everything except progressive 8-bit 4:2:0.
    pub fn require_basic(&self) -> Result<(), Error> {
        if !self.frame_only {
            return Err(Error::Unsupported(Feature::Interlaced));
        }
        if self.chroma != Some(Chroma::Yuv420) {
            return Err(Error::Unsupported(Feature::Chroma));
        }
        if self.bit_depth != [8; 2] {
            return Err(Error::Unsupported(Feature::BitDepth));
        }
        Ok(())
    }
}

const EXTENDED_ASPECT: u32 = 255;
// Table E-1, starting with aspect_ratio_idc 1.
const ASPECTS: [(u16, u16); 16] = [
    (1, 1),
    (12, 11),
    (10, 11),
    (16, 11),
    (40, 33),
    (24, 11),
    (20, 11),
    (32, 11),
    (80, 33),
    (18, 11),
    (15, 11),
    (64, 33),
    (160, 99),
    (4, 3),
    (3, 2),
    (2, 1),
];

impl Vui {
    fn read(r: &mut BitReader<'_>) -> Result<Self, Error> {
        let mut v = Self::default();
        if r.flag()? {
            v.sample_aspect = match r.bits(8)? {
                EXTENDED_ASPECT => Some((r.bits(16)? as u16, r.bits(16)? as u16)),
                n => (n as usize)
                    .checked_sub(1)
                    .and_then(|i| ASPECTS.get(i))
                    .copied(),
            };
        }
        if r.flag()? {
            v.overscan = Some(r.flag()?);
        }
        if r.flag()? {
            v.video_format = r.bits(3)? as u8;
            let full_range = r.flag()?;
            let mut codes = [2; 3];
            if r.flag()? {
                for n in &mut codes {
                    *n = r.bits(8)? as u8;
                }
            }
            let [primaries, transfer, matrix] = codes;
            v.color = Some(ColorTags {
                primaries,
                transfer,
                matrix,
                full_range,
            });
        }
        if r.flag()? {
            v.chroma_location = Some((number(r.ue()?, 5)?, number(r.ue()?, 5)?));
        }
        if r.flag()? {
            v.timing = Some(Timing {
                units: r.bits(32)?,
                scale: r.bits(32)?,
                fixed: r.flag()?,
            });
        }
        for hrd in [&mut v.nal_hrd, &mut v.vcl_hrd] {
            if r.flag()? {
                *hrd = Some(Hrd::read(r)?);
            }
        }
        if v.nal_hrd.is_some() || v.vcl_hrd.is_some() {
            v.low_delay = r.flag()?;
        }
        v.picture_structure = r.flag()?;
        if r.flag()? {
            v.restrictions = Some(Restrictions {
                motion_over_edges: r.flag()?,
                picture_bytes_denominator: r.ue()?,
                macroblock_bits_denominator: r.ue()?,
                log2_motion: [r.ue()?, r.ue()?],
                reorder_frames: r.ue()?,
                buffered_frames: r.ue()?,
            });
        }
        Ok(v)
    }

    fn write(&self, w: &mut BitWriter, full_chroma: bool) -> Result<(), Error> {
        w.flag(self.sample_aspect.is_some());
        if let Some(aspect) = self.sample_aspect {
            match ASPECTS.iter().position(|&a| a == aspect) {
                Some(i) => w.bits(i as u32 + 1, 8)?,
                None => {
                    w.bits(EXTENDED_ASPECT, 8)?;
                    w.bits(aspect.0.into(), 16)?;
                    w.bits(aspect.1.into(), 16)?;
                }
            }
        }
        w.flag(self.overscan.is_some());
        if let Some(appropriate) = self.overscan {
            w.flag(appropriate);
        }
        w.flag(self.color.is_some());
        if let Some(tags) = self.color {
            // Zero is reserved, or an RGB matrix that needs 4:4:4.
            if [tags.primaries, tags.transfer, tags.matrix].contains(&3)
                || tags.primaries == 0
                || tags.transfer == 0
                || (tags.matrix == 0 && !full_chroma)
            {
                return Err(Error::Range);
            }
            w.bits(self.video_format.into(), 3)?;
            w.flag(tags.full_range);
            w.flag(true); // colour_description_present_flag
            for n in [tags.primaries, tags.transfer, tags.matrix] {
                w.bits(n.into(), 8)?;
            }
        }
        w.flag(self.chroma_location.is_some());
        if let Some((top, bottom)) = self.chroma_location {
            w.ue(top.into());
            w.ue(bottom.into());
        }
        w.flag(self.timing.is_some());
        if let Some(t) = self.timing {
            w.bits(t.units, 32)?;
            w.bits(t.scale, 32)?;
            w.flag(t.fixed);
        }
        for hrd in [&self.nal_hrd, &self.vcl_hrd] {
            w.flag(hrd.is_some());
            if let Some(hrd) = hrd {
                hrd.write(w)?;
            }
        }
        if self.nal_hrd.is_some() || self.vcl_hrd.is_some() {
            w.flag(self.low_delay);
        }
        w.flag(self.picture_structure);
        w.flag(self.restrictions.is_some());
        if let Some(limits) = &self.restrictions {
            w.flag(limits.motion_over_edges);
            for n in [
                limits.picture_bytes_denominator,
                limits.macroblock_bits_denominator,
                limits.log2_motion[0],
                limits.log2_motion[1],
                limits.reorder_frames,
                limits.buffered_frames,
            ] {
                w.ue(n);
            }
        }
        Ok(())
    }
}

impl Hrd {
    fn read(r: &mut BitReader<'_>) -> Result<Self, Error> {
        let count: u8 = number(r.ue()?, 31)?;
        Ok(Self {
            bitrate_scale: r.bits(4)? as u8,
            buffer_scale: r.bits(4)? as u8,
            schedules: (0..=count)
                .map(|_| Ok((r.ue()?, r.ue()?, r.flag()?)))
                .collect::<Result<_, Error>>()?,
            initial_delay_bits: r.bits(5)? as u8,
            removal_delay_bits: r.bits(5)? as u8,
            output_delay_bits: r.bits(5)? as u8,
            time_offset_bits: r.bits(5)? as u8,
        })
    }

    fn write(&self, w: &mut BitWriter) -> Result<(), Error> {
        if !(1..=32).contains(&self.schedules.len()) {
            return Err(Error::Range);
        }
        w.ue(self.schedules.len() as u32 - 1);
        w.bits(self.bitrate_scale.into(), 4)?;
        w.bits(self.buffer_scale.into(), 4)?;
        for &(bitrate, buffer, constant) in &self.schedules {
            w.ue(bitrate);
            w.ue(buffer);
            w.flag(constant);
        }
        for n in [
            self.initial_delay_bits,
            self.removal_delay_bits,
            self.output_delay_bits,
            self.time_offset_bits,
        ] {
            w.bits(n.into(), 5)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scaling::ScalingList;

    fn unit(sps: &Sps) -> Vec<u8> {
        let mut out = Vec::new();
        sps.write(&mut out).unwrap();
        out.split_off(4)
    }

    #[test]
    fn every_field_survives_writing_and_reading() {
        let hrd = |n: u32| Hrd {
            bitrate_scale: 3,
            buffer_scale: 5,
            schedules: (0..n).map(|i| (1000 + i, 2000 - i, i % 2 == 0)).collect(),
            initial_delay_bits: 23,
            removal_delay_bits: 9,
            output_delay_bits: 7,
            time_offset_bits: 24,
        };
        let mut lists = ScalingLists::default();
        lists.four[1] = ScalingList::Default;
        lists.four[4] = ScalingList::Explicit(std::array::from_fn(|i| 255 - 16 * i as u8));
        lists.eight[5] = ScalingList::Explicit([16; 64]);
        let full = Sps {
            profile: 244,
            constraints: 0x10,
            level: 52,
            id: 31,
            chroma: Some(Chroma::Yuv444),
            separate_planes: true,
            bit_depth: [10, 14],
            transform_bypass: true,
            scaling: Some(lists),
            frame_num_bits: 16,
            order: PictureOrder::Pattern {
                no_corrections: true,
                non_reference: -3,
                bottom: 1,
                cycle: vec![4, -2, 9],
            },
            reference_frames: 16,
            frame_num_gaps: true,
            width_mbs: 120,
            height_units: 34,
            frame_only: false,
            adaptive_fields: true,
            direct_8x8_inference: true,
            crop: [1, 2, 3, 4],
            vui: Some(Vui {
                sample_aspect: Some((7, 5)),
                overscan: Some(true),
                video_format: 2,
                color: Some(ColorTags {
                    matrix: 0,
                    full_range: true,
                    ..ColorTags::BT2020
                }),
                chroma_location: Some((1, 5)),
                timing: Some(Timing {
                    units: 1001,
                    scale: 60_000,
                    fixed: true,
                }),
                nal_hrd: Some(hrd(1)),
                vcl_hrd: Some(hrd(32)),
                low_delay: true,
                picture_structure: true,
                restrictions: Some(Restrictions {
                    motion_over_edges: true,
                    picture_bytes_denominator: 2,
                    macroblock_bits_denominator: 1,
                    log2_motion: [16, 15],
                    reorder_frames: 2,
                    buffered_frames: 16,
                }),
            }),
        };
        let bytes = unit(&full);
        assert_eq!(Sps::read(&bytes).as_ref(), Ok(&full));
        // Interlaced crops count pairs of rows, also with separate planes.
        assert_eq!(full.size(), Video::new(1920 - 3, 1088 - 14));
        assert_eq!(full.interval(), TimeBase::new(1001, 30_000));
        for order in [PictureOrder::Explicit { bits: 16 }, PictureOrder::Decoding] {
            let sps = Sps {
                order,
                ..Sps::default()
            };
            assert_eq!(Sps::read(&unit(&sps)), Ok(sps));
        }
        for end in 1..bytes.len() - 2 {
            assert!(Sps::read(&bytes[..end]).is_err(), "{end}");
        }
    }

    #[test]
    fn aspect_codes_match_the_table_and_odd_rates_stay_exact() {
        for aspect in [(1, 1), (4, 3), (160, 99), (5, 4)] {
            let sps = Sps {
                vui: Some(Vui {
                    sample_aspect: Some(aspect),
                    timing: Some(Timing {
                        units: 1,
                        scale: 25,
                        fixed: false,
                    }),
                    ..Vui::default()
                }),
                ..Sps::default()
            };
            let read = Sps::read(&unit(&sps)).unwrap();
            assert_eq!(read, sps);
            assert_eq!(read.interval(), TimeBase::new(2, 25));
        }
    }

    #[test]
    fn refuse_impossible_sizes_colors_and_other_units() {
        let good = Sps::default();
        assert_eq!(Sps::read(&[]), Err(Error::InvalidNal));
        for header in [0x68, 0x07, 0xe7] {
            let mut bytes = unit(&good);
            bytes[0] = header;
            assert_eq!(Sps::read(&bytes), Err(Error::InvalidNal));
        }
        let mut out = Vec::new();
        for bad in [
            Sps {
                crop: [8, 0, 0, 0],
                ..good.clone()
            },
            Sps {
                bit_depth: [10; 2],
                ..good.clone()
            },
            Sps {
                vui: Some(Vui {
                    color: Some(ColorTags {
                        matrix: 0,
                        ..ColorTags::BT709
                    }),
                    ..Vui::default()
                }),
                ..good.clone()
            },
        ] {
            assert_eq!(bad.write(&mut out), Err(Error::Range));
        }
        assert!(out.is_empty());
        assert_eq!(good.require_basic(), Ok(()));
        for (sps, feature) in [
            (
                Sps {
                    frame_only: false,
                    ..good.clone()
                },
                Feature::Interlaced,
            ),
            (
                Sps {
                    chroma: None,
                    ..good.clone()
                },
                Feature::Chroma,
            ),
            (
                Sps {
                    bit_depth: [8, 9],
                    ..good
                },
                Feature::BitDepth,
            ),
        ] {
            assert_eq!(sps.require_basic(), Err(Error::Unsupported(feature)));
        }
    }
}

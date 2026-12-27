//! Sequence parameter sets.
use crate::{Bits, Error, Feature, ScalingLists, nal, ue, ue8};
use wmedia_core::{ColorTags, TimeBase, Video};

/// Sequence parameter set (clause 7.4.3.2). Sizes of blocks are binary
/// logarithms.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sps {
    /// sps_seq_parameter_set_id.
    pub id: u8,
    /// chroma_format_idc.
    pub chroma_format: u8,
    /// separate_colour_plane_flag.
    pub separate_planes: bool,
    /// Width of the whole picture in luma samples.
    pub width: u32,
    /// Height of the whole picture in luma samples.
    pub height: u32,
    /// Invisible luma samples: left, right, top, bottom.
    pub crop: [u32; 4],
    /// Bits per luma and chroma sample.
    pub bit_depth: [u8; 2],
    /// Bits of slice_pic_order_cnt_lsb.
    pub order_bits: u8,
    /// Memory that the whole stream needs, with all temporal layers.
    pub buffering: Buffering,
    /// Smallest and largest coding block.
    pub coding_block: [u8; 2],
    /// Smallest and largest transform block.
    pub transform_block: [u8; 2],
    /// max_transform_hierarchy_depth_inter and max_transform_hierarchy_depth_intra.
    pub transform_depth: [u8; 2],
    /// Scaling lists, unless all factors are the same.
    pub scaling: Option<ScalingLists>,
    /// amp_enabled_flag.
    pub asymmetric_partitions: bool,
    /// sample_adaptive_offset_enabled_flag.
    pub adaptive_offset: bool,
    /// Blocks of samples without compression.
    pub pcm: Option<Pcm>,
    /// Sets of short-term references that slices can choose.
    pub reference_sets: Vec<ReferenceSet>,
    /// Long-term references that slices can choose. None if there are none in
    /// the whole stream.
    pub long_term: Option<Vec<LongTermCandidate>>,
    /// sps_temporal_mvp_enabled_flag.
    pub temporal_motion: bool,
    /// strong_intra_smoothing_enabled_flag.
    pub strong_smoothing: bool,
    /// Each picture is a field of interlaced video.
    pub fields: bool,
    /// Interpretation of the samples, if transmitted.
    pub color: Option<ColorTags>,
    /// Coding tools of the range extensions are in use.
    pub range_extensions: bool,
    /// Coding tools for screen content are in use.
    pub screen_content: bool,
}

/// How many pictures a decoder has to keep.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Buffering {
    /// Pictures in memory including the current one.
    pub pictures: u8,
    /// Pictures that can wait for one that is decoded later.
    pub reorder: u8,
    /// Pictures that can be decoded before a waiting one is displayed.
    pub latency: Option<u32>,
}

/// Format of blocks without compression.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pcm {
    /// Bits per luma and chroma sample.
    pub bit_depth: [u8; 2],
    /// Smallest and largest block.
    pub block: [u8; 2],
    /// pcm_loop_filter_disabled_flag.
    pub unfiltered: bool,
}

/// Short-term reference picture set (clause 7.4.8).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReferenceSet {
    /// Pictures that are displayed before the current one, nearest first.
    pub before: Vec<ShortTerm>,
    /// Pictures that are displayed after the current one, nearest first.
    pub after: Vec<ShortTerm>,
}

/// A short-term reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShortTerm {
    /// Distance from the current picture in display order.
    pub distance: i32,
    /// The current picture can refer to it, not only later ones.
    pub used: bool,
}

/// A long-term reference in the sequence parameter set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LongTermCandidate {
    /// Low bits of the picture order count.
    pub order_lsb: u32,
    /// The current picture can refer to it, not only later ones.
    pub used: bool,
}

impl ReferenceSet {
    /// Number of pictures in the set.
    pub fn len(&self) -> usize {
        self.before.len() + self.after.len()
    }

    /// Whether the set has no pictures.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Read the set that follows `sets`. Slices can have one of their own.
    /// Also returns the size of the set that this one was predicted from.
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        sets: &[Self],
        in_slice: bool,
    ) -> Result<(Self, u8), Error> {
        if !sets.is_empty() && bits.flag()? {
            return Self::predict(bits, sets, in_slice);
        }
        let count = [ue(bits, 16)?, ue(bits, 16)?];
        if count[0] + count[1] > 16 {
            return Err(Error::Range);
        }
        let mut side = |count, sign| {
            let mut distance = 0;
            let mut side = Vec::new();
            for _ in 0..count {
                distance += sign * (ue(bits, 0x7fff)? as i32 + 1);
                side.push(ShortTerm {
                    distance,
                    used: bits.flag()?,
                });
            }
            Ok::<_, Error>(side)
        };
        let set = Self {
            before: side(count[0], -1)?,
            after: side(count[1], 1)?,
        };
        Ok((set, 0))
    }

    // The set of another picture as seen from this one, with its picture.
    fn predict(bits: &mut Bits<'_>, sets: &[Self], in_slice: bool) -> Result<(Self, u8), Error> {
        let back = if in_slice {
            ue(bits, sets.len() as u32 - 1)? as usize + 1
        } else {
            1
        };
        let base = &sets[sets.len() - back];
        let negative = bits.flag()?;
        let shift = ue(bits, 0x7fff)? as i32 + 1;
        let shift = if negative { -shift } else { shift };
        // None drops the picture, else whether the current one refers to it.
        let mut choice = || -> Result<Option<bool>, Error> {
            Ok(if bits.flag()? {
                Some(true)
            } else if bits.flag()? {
                Some(false)
            } else {
                None
            })
        };
        let mut moved = Vec::new();
        for reference in base.before.iter().chain(&base.after) {
            moved.extend(choice()?.map(|used| ShortTerm {
                distance: reference.distance + shift,
                used,
            }));
        }
        moved.extend(choice()?.map(|used| ShortTerm {
            distance: shift,
            used,
        }));
        moved.sort_by_key(|reference| reference.distance.abs());
        let (before, after) = moved
            .into_iter()
            .filter(|reference| reference.distance != 0)
            .partition(|reference| reference.distance < 0);
        let set = Self { before, after };
        if set.len() > 16 {
            return Err(Error::Range);
        }
        Ok((set, base.len() as u8))
    }
}

type TimedSps = (Sps, Option<TimeBase>);

impl Sps {
    /// Read a complete NAL unit.
    pub fn read(unit: &[u8]) -> Result<Self, Error> {
        Self::read_unit(unit)?.1
    }

    /// Read a complete NAL unit and its nominal VUI timing when available.
    /// This is the time for one POC step when signalled, otherwise one
    /// clock tick. Prefer actual packet timing for presentation.
    pub fn read_with_timing(unit: &[u8]) -> Result<(Self, Option<TimeBase>), Error> {
        Self::parse(unit)?.1
    }

    /// The ID, even if the rest cannot be read.
    pub(crate) fn read_unit(unit: &[u8]) -> Result<(u8, Result<Self, Error>), Error> {
        let (id, parsed) = Self::parse(unit)?;
        Ok((id, parsed.map(|(sps, _)| sps)))
    }

    fn parse(unit: &[u8]) -> Result<(u8, Result<TimedSps, Error>), Error> {
        if nal::Header::read(unit).is_none_or(|header| header.kind != nal::SPS) {
            return Err(Error::InvalidNal);
        }
        let data = nal::payload(unit);
        let bits = &mut Bits::new(&data);
        bits.skip(4)?;
        let layers = bits.bits(3)? as usize;
        bits.skip(1)?;
        profile(bits, layers)?;
        let id = ue8(bits, 15)?;
        Ok((id, Self::read_rest(bits, id, layers)))
    }

    fn read_rest(bits: &mut Bits<'_>, id: u8, layers: usize) -> Result<TimedSps, Error> {
        let chroma_format = ue8(bits, 3)?;
        let separate_planes = chroma_format == 3 && bits.flag()?;
        // No decoder has larger pictures.
        let [width, height] = [ue(bits, 16384)?, ue(bits, 16384)?];
        let mut crop = [0; 4];
        if bits.flag()? {
            let [x, y] = match chroma_format {
                1 => [2, 2],
                2 => [2, 1],
                _ => [1, 1],
            };
            for (edge, unit) in crop.iter_mut().zip([x, x, y, y]) {
                *edge = unit * ue(bits, 16384)?;
            }
        }
        let bit_depth = [8 + ue8(bits, 8)?, 8 + ue8(bits, 8)?];
        let order_bits = 4 + ue8(bits, 12)?;
        let mut buffering = Buffering::default();
        let all = bits.flag()?;
        // The last values are for all layers together.
        for _ in 0..if all { layers + 1 } else { 1 } {
            let pictures = 1 + ue8(bits, 15)?;
            let reorder = ue8(bits, pictures - 1)?;
            let increase = ue(bits, u32::MAX - 1)?;
            buffering = Buffering {
                pictures,
                reorder,
                latency: increase
                    .checked_sub(1)
                    .map(|n| n.saturating_add(reorder.into())),
            };
        }
        let coding_block = range(bits, 3, 6)?;
        let transform_block = range(bits, 2, 5)?;
        let depth = coding_block[1].saturating_sub(transform_block[0]);
        let transform_depth = [ue8(bits, depth)?, ue8(bits, depth)?];
        let step = (1 << coding_block[0]) - 1;
        if width == 0
            || height == 0
            || (width | height) & step != 0
            || coding_block[1] < 4
            || transform_block[0] >= coding_block[0]
            || transform_block[1] > coding_block[1].min(5)
        {
            return Err(Error::Range);
        }
        let scaling = if !bits.flag()? {
            None
        } else if bits.flag()? {
            Some(ScalingLists::read(bits)?)
        } else {
            Some(ScalingLists::default())
        };
        let asymmetric_partitions = bits.flag()?;
        let adaptive_offset = bits.flag()?;
        let pcm = if bits.flag()? {
            Some(Pcm {
                bit_depth: [bits.bits(4)? as u8 + 1, bits.bits(4)? as u8 + 1],
                block: range(bits, 3, 5)?,
                unfiltered: bits.flag()?,
            })
        } else {
            None
        };
        let mut reference_sets = Vec::new();
        for _ in 0..ue(bits, 64)? {
            let (set, _) = ReferenceSet::read(bits, &reference_sets, false)?;
            reference_sets.push(set);
        }
        let long_term = if bits.flag()? {
            let mut candidates = Vec::new();
            for _ in 0..ue(bits, 32)? {
                candidates.push(LongTermCandidate {
                    order_lsb: bits.bits(order_bits)?,
                    used: bits.flag()?,
                });
            }
            Some(candidates)
        } else {
            None
        };
        let mut sps = Self {
            id,
            chroma_format,
            separate_planes,
            width,
            height,
            crop,
            bit_depth,
            order_bits,
            buffering,
            coding_block,
            transform_block,
            transform_depth,
            scaling,
            asymmetric_partitions,
            adaptive_offset,
            pcm,
            reference_sets,
            long_term,
            temporal_motion: bits.flag()?,
            strong_smoothing: bits.flag()?,
            fields: false,
            color: None,
            range_extensions: false,
            screen_content: false,
        };
        let timing = if bits.flag()? {
            sps.read_vui(bits, layers)?
        } else {
            None
        };
        if bits.flag()? {
            let [range, multilayer, three_d, screen] =
                [bits.flag()?, bits.flag()?, bits.flag()?, bits.flag()?];
            // Extensions that are not known yet have to be ignored.
            bits.skip(4)?;
            sps.range_extensions = range && bits.bits(9)? != 0;
            sps.screen_content = screen && !multilayer && !three_d;
        }
        Ok((sps, timing))
    }

    // Annex E. Only a part of it matters to decoders.
    fn read_vui(&mut self, bits: &mut Bits<'_>, layers: usize) -> Result<Option<TimeBase>, Error> {
        if bits.flag()? && bits.bits(8)? == 255 {
            bits.skip(32)?;
        }
        if bits.flag()? {
            bits.skip(1)?;
        }
        if bits.flag()? {
            bits.skip(3)?;
            let full_range = bits.flag()?;
            let mut codes = [2; 3];
            if bits.flag()? {
                for code in &mut codes {
                    *code = bits.bits(8)? as u8;
                }
            }
            let [primaries, transfer, matrix] = codes;
            self.color = Some(ColorTags {
                primaries,
                transfer,
                matrix,
                full_range,
            });
        }
        if bits.flag()? {
            ue(bits, 5)?;
            ue(bits, 5)?;
        }
        bits.skip(1)?;
        self.fields = bits.flag()?;
        bits.skip(1)?;
        // Default display window. Decoders are free to show everything.
        if bits.flag()? {
            for _ in 0..4 {
                bits.ue()?;
            }
        }
        let mut timing = None;
        if bits.flag()? {
            // H.265 E.3.1. Some encoders signal several ticks per POC step.
            let units = bits.bits(32)?;
            let scale = bits.bits(32)?;
            let ticks = if bits.flag()? {
                bits.ue()?.checked_add(1)
            } else {
                Some(1)
            };
            timing = ticks
                .and_then(|n| units.checked_mul(n))
                .and_then(|num| TimeBase::new(num, scale));
            if bits.flag()? {
                reference_decoder(bits, layers)?;
            }
        }
        if bits.flag()? {
            bits.skip(3)?;
            for _ in 0..5 {
                bits.ue()?;
            }
        }
        Ok(timing)
    }

    /// Visible size.
    pub fn size(&self) -> Option<Video> {
        let [left, right, top, bottom] = self.crop;
        Video::new(
            self.width.checked_sub(left + right)?,
            self.height.checked_sub(top + bottom)?,
        )
    }

    /// Width and height in coding tree blocks.
    pub fn tree_blocks(&self) -> [u32; 2] {
        [self.width, self.height].map(|size| size.div_ceil(1 << self.coding_block[1]))
    }

    /// Refuse everything except progressive 4:2:0 with 8 or 10 bits, as in the
    /// profiles Main and Main 10.
    pub fn require_basic(&self) -> Result<(), Error> {
        Err(Error::Unsupported(if self.fields {
            Feature::Interlaced
        } else if self.chroma_format != 1 {
            Feature::Chroma
        } else if ![[8; 2], [10; 2]].contains(&self.bit_depth) {
            Feature::BitDepth
        } else if self.range_extensions {
            Feature::RangeExtensions
        } else if self.screen_content {
            Feature::ScreenContent
        } else {
            return Ok(());
        }))
    }
}

// The smallest and the largest size of a kind of block.
fn range(bits: &mut Bits<'_>, least: u8, most: u8) -> Result<[u8; 2], Error> {
    let small = least + ue8(bits, most - least)?;
    Ok([small, small + ue8(bits, most - small)?])
}

// profile_tier_level (clause 7.3.3). The tools in use say more.
fn profile(bits: &mut Bits<'_>, layers: usize) -> Result<(), Error> {
    bits.skip(88 + 8)?;
    let mut present = Vec::new();
    for _ in 0..layers {
        present.push([bits.flag()?, bits.flag()?]);
    }
    if layers > 0 {
        bits.skip(2 * (8 - layers))?;
    }
    for [profile, level] in present {
        bits.skip(88 * usize::from(profile) + 8 * usize::from(level))?;
    }
    Ok(())
}

// hrd_parameters (clause E.2.2), only to find its end.
fn reference_decoder(bits: &mut Bits<'_>, layers: usize) -> Result<(), Error> {
    let kinds = [bits.flag()?, bits.flag()?];
    let mut parts = false;
    if kinds != [false; 2] {
        parts = bits.flag()?;
        bits.skip(if parts { 19 } else { 0 })?;
        bits.skip(8)?;
        bits.skip(if parts { 4 } else { 0 })?;
        bits.skip(15)?;
    }
    for _ in 0..=layers {
        let general = bits.flag()?;
        let fixed = general || bits.flag()?;
        let low_delay = if fixed {
            ue(bits, 2047)?;
            false
        } else {
            bits.flag()?
        };
        let buffers = if low_delay { 1 } else { 1 + ue(bits, 31)? };
        for _ in kinds.iter().filter(|&&present| present) {
            for _ in 0..buffers {
                for _ in 0..if parts { 4 } else { 2 } {
                    bits.ue()?;
                }
                bits.skip(1)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use wmedia_h264::bits::BitWriter;

    /// A unit of a small stream with one set of references.
    pub(crate) fn unit(width: u32, bit_depth: u8, fields: bool) -> Vec<u8> {
        with_timing(width, bit_depth, fields, None)
    }

    fn with_timing(width: u32, bit_depth: u8, fields: bool, ticks: Option<u32>) -> Vec<u8> {
        let mut w = BitWriter::default();
        w.bits(0, 4).unwrap();
        // Two temporal layers, the lower one with a level.
        w.bits(1, 3).unwrap();
        w.flag(true);
        (0..3).for_each(|_| w.bits(0x0101_0101, 32).unwrap());
        w.bits(0b01, 2).unwrap();
        w.bits(0, 14).unwrap();
        w.bits(90, 8).unwrap();
        // ID, 4:2:0, size and cropping.
        [3, 1, width, 144].into_iter().for_each(|n| w.ue(n));
        w.flag(true);
        [1, 2, 0, 3].into_iter().for_each(|n| w.ue(n));
        w.ue((bit_depth - 8).into());
        w.ue((bit_depth - 8).into());
        w.ue(4);
        w.flag(true);
        [1, 0, 0, 4, 2, 3].into_iter().for_each(|n| w.ue(n));
        // Coding blocks 8 to 64, transform blocks 4 to 32.
        [0, 3, 0, 3, 1, 2].into_iter().for_each(|n| w.ue(n));
        w.flag(false);
        w.flag(true);
        w.flag(true);
        w.flag(false);
        // One set, then the same moved by one picture.
        w.ue(2);
        [2, 1].into_iter().for_each(|n| w.ue(n));
        [(0, true), (1, false), (0, true)]
            .into_iter()
            .for_each(|(n, used)| {
                w.ue(n);
                w.flag(used);
            });
        w.flag(true);
        w.flag(true);
        w.ue(0);
        // Used, kept, dropped, and the picture itself.
        [true, false, true, false, false, true]
            .into_iter()
            .for_each(|b| w.flag(b));
        w.flag(false);
        w.flag(true);
        w.flag(false);
        // Color and fields.
        w.flag(true);
        w.flag(false);
        w.flag(false);
        w.flag(true);
        w.bits(5, 3).unwrap();
        w.flag(false);
        w.flag(true);
        [9, 16, 9].into_iter().for_each(|n| w.bits(n, 8).unwrap());
        w.flag(false);
        w.flag(false);
        w.flag(fields);
        w.flag(false);
        w.flag(false);
        w.flag(ticks.is_some());
        if let Some(n) = ticks {
            w.bits(1001, 32).unwrap();
            w.bits(60_000, 32).unwrap();
            w.flag(n != 0);
            if n != 0 {
                w.ue(n - 1);
            }
            w.flag(false);
        }
        w.flag(false);
        w.flag(false);
        let mut data = Vec::new();
        wmedia_h264::nal::append_annex_b(
            &mut data,
            nal::SPS << 1,
            &[&[1], &w.finish_rbsp()[..]].concat(),
        )
        .unwrap();
        data.split_off(4)
    }

    #[test]
    fn timing_preserves_fractional_rates_and_ticks_per_poc() {
        for (ticks, rate) in [
            (None, None),
            (Some(0), Some(60_000)),
            (Some(2), Some(30_000)),
        ] {
            let unit = with_timing(176, 8, false, ticks);
            let (sps, timing) = Sps::read_with_timing(&unit).unwrap();
            assert_eq!(sps, Sps::read(&unit).unwrap());
            assert_eq!(timing, rate.and_then(|r| TimeBase::new(1001, r)));
        }
    }

    #[test]
    fn parameters_are_read() {
        let unit = unit(176, 10, false);
        let sps = Sps::read(&unit).unwrap();
        assert_eq!((sps.id, sps.width, sps.height), (3, 176, 144));
        assert_eq!(sps.size(), Video::new(170, 138));
        assert_eq!(sps.tree_blocks(), [3, 3]);
        assert_eq!((sps.bit_depth, sps.order_bits), ([10; 2], 8));
        let expected = Buffering {
            pictures: 5,
            reorder: 2,
            latency: Some(4),
        };
        assert_eq!(sps.buffering, expected);
        assert_eq!((sps.coding_block, sps.transform_block), ([3, 6], [2, 5]));
        assert_eq!(sps.transform_depth, [1, 2]);
        let short = |distance, used| ShortTerm { distance, used };
        let first = ReferenceSet {
            before: vec![short(-1, true), short(-3, false)],
            after: vec![short(1, true)],
        };
        let second = ReferenceSet {
            before: vec![short(-1, true), short(-2, true), short(-4, false)],
            after: vec![],
        };
        assert_eq!(sps.reference_sets, [first, second]);
        assert_eq!(sps.color.unwrap().transfer, 16);
        assert_eq!(sps.require_basic(), Ok(()));
        for end in 0..unit.len() - 1 {
            assert!(Sps::read(&unit[..end]).is_err());
        }
    }

    #[test]
    fn other_kinds_of_video_are_refused() {
        let refused = |unit: Vec<u8>| Sps::read(&unit).unwrap().require_basic();
        let feature = |feature| Err(Error::Unsupported(feature));
        assert_eq!(refused(unit(176, 12, false)), feature(Feature::BitDepth));
        assert_eq!(refused(unit(176, 8, true)), feature(Feature::Interlaced));
        assert_eq!(Sps::read(&unit(177, 8, false)), Err(Error::Range));
    }
}

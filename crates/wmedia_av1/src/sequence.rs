//! Sequence headers, clause 5.5 of the specification.
use crate::{Bits, Error, Feature};
use wmedia_core::{ColorTags, Video};

/// Format of the samples.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Shape {
    /// Bits per sample.
    pub bit_depth: u8,
    /// Without chroma.
    pub monochrome: bool,
    /// Whether the chroma planes have half the width and height.
    pub subsampling: [bool; 2],
}

/// A sequence header. The fields without a description have the names of the
/// specification and tell which tools the pictures can use.
#[derive(Clone, Debug, PartialEq)]
#[expect(missing_docs, reason = "names of the specification")]
pub struct Sequence {
    /// Profile, 0 to 2.
    pub profile: u8,
    /// The headers of the pictures have a short form for single images.
    pub(crate) reduced: bool,
    // Bits of the presentation time and the removal time in picture headers.
    pub(crate) presentation_bits: Option<u8>,
    pub(crate) removal_bits: Option<u8>,
    pub(crate) points: Vec<OperatingPoint>,
    // Bits for width and height.
    pub(crate) size_bits: [u8; 2],
    /// Largest size of the pictures.
    pub largest: [u32; 2],
    // Bits of the number of a picture and of a difference of them.
    pub(crate) number_bits: Option<[u8; 2]>,
    pub use_128x128_superblock: bool,
    pub enable_filter_intra: bool,
    pub enable_intra_edge_filter: bool,
    pub enable_interintra_compound: bool,
    pub enable_masked_compound: bool,
    pub enable_warped_motion: bool,
    pub enable_dual_filter: bool,
    /// Bits of the order hints. Zero if there are none.
    pub order_hint_bits: u8,
    pub enable_jnt_comp: bool,
    pub enable_ref_frame_mvs: bool,
    // Each picture tells it if there is no value.
    pub(crate) screen_content: Option<bool>,
    pub(crate) integer_motion: Option<bool>,
    pub(crate) superres: bool,
    pub enable_cdef: bool,
    pub enable_restoration: bool,
    /// Format of the samples.
    pub shape: Shape,
    /// How to show the samples.
    pub color: ColorTags,
    pub(crate) separate_chroma: bool,
    pub film_grain_params_present: bool,
}

/// Which layers a decoder of a certain capability takes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct OperatingPoint {
    pub layers: u16,
    // The pictures have removal times for it.
    pub timed: bool,
}

impl OperatingPoint {
    /// Whether a unit of these layers belongs to it.
    pub fn has(self, [temporal, spatial]: [u8; 2]) -> bool {
        self.layers == 0
            || self.layers >> temporal & 1 != 0 && self.layers >> (8 + spatial) & 1 != 0
    }
}

impl Sequence {
    /// Read a header from the content of its unit.
    pub fn read(data: &[u8]) -> Result<Self, Error> {
        let bits = &mut Bits::new(data);
        let profile = bits.bits(3)? as u8;
        if profile > 2 {
            return Err(Error::Range);
        }
        let still = bits.flag()?;
        let reduced = bits.flag()?;
        if reduced && !still {
            return Err(Error::Range);
        }
        let mut points = Vec::new();
        let mut removal_bits = None;
        let mut presentation_bits = None;
        if reduced {
            bits.bits(5)?;
            points.push(OperatingPoint {
                layers: 0,
                timed: false,
            });
        } else {
            let mut delay_bits = 0;
            if bits.flag()? {
                bits.bits(32)?;
                bits.bits(32)?;
                let equal_intervals = bits.flag()?;
                if equal_intervals {
                    skip_uvlc(bits)?;
                }
                if bits.flag()? {
                    delay_bits = bits.bits(5)? as u8 + 1;
                    bits.bits(32)?;
                    removal_bits = Some(bits.bits(5)? as u8 + 1);
                    let width = bits.bits(5)? as u8 + 1;
                    presentation_bits = (!equal_intervals).then_some(width);
                }
            }
            let display_delay = bits.flag()?;
            for _ in 0..=bits.bits(5)? {
                let layers = bits.bits(12)? as u16;
                // Level and tier.
                if bits.bits(5)? > 7 {
                    bits.flag()?;
                }
                let timed = removal_bits.is_some() && bits.flag()?;
                if timed {
                    bits.bits(delay_bits)?;
                    bits.bits(delay_bits)?;
                    bits.flag()?;
                }
                if display_delay && bits.flag()? {
                    bits.bits(4)?;
                }
                points.push(OperatingPoint { layers, timed });
            }
        }
        let size_bits = [bits.bits(4)? as u8 + 1, bits.bits(4)? as u8 + 1];
        let largest = [bits.bits(size_bits[0])? + 1, bits.bits(size_bits[1])? + 1];
        let mut number_bits = None;
        if !reduced && bits.flag()? {
            let difference = bits.bits(4)? as u8 + 2;
            let number = bits.bits(3)? as u8 + 1 + difference;
            if number > 16 {
                return Err(Error::Range);
            }
            number_bits = Some([number, difference]);
        }
        let use_128x128_superblock = bits.flag()?;
        let enable_filter_intra = bits.flag()?;
        let enable_intra_edge_filter = bits.flag()?;
        let mut tools = [false; 6];
        let mut order_hint_bits = 0;
        let mut screen_content = None;
        let mut integer_motion = None;
        if !reduced {
            let hints = &mut [false];
            for tool in tools[..4].iter_mut().chain(hints.iter_mut()) {
                *tool = bits.flag()?;
            }
            let [hints] = *hints;
            if hints {
                tools[4] = bits.flag()?;
                tools[5] = bits.flag()?;
            }
            if !bits.flag()? {
                screen_content = Some(bits.flag()?);
            }
            if screen_content != Some(false) && !bits.flag()? {
                integer_motion = Some(bits.flag()?);
            }
            if hints {
                order_hint_bits = bits.bits(3)? as u8 + 1;
            }
        }
        let [
            enable_interintra_compound,
            enable_masked_compound,
            enable_warped_motion,
            enable_dual_filter,
            enable_jnt_comp,
            enable_ref_frame_mvs,
        ] = tools;
        let superres = bits.flag()?;
        let enable_cdef = bits.flag()?;
        let enable_restoration = bits.flag()?;
        let (shape, color, separate_chroma) = read_color(bits, profile)?;
        Ok(Self {
            profile,
            reduced,
            presentation_bits,
            removal_bits,
            points,
            size_bits,
            largest,
            number_bits,
            use_128x128_superblock,
            enable_filter_intra,
            enable_intra_edge_filter,
            enable_interintra_compound,
            enable_masked_compound,
            enable_warped_motion,
            enable_dual_filter,
            order_hint_bits,
            enable_jnt_comp,
            enable_ref_frame_mvs,
            screen_content,
            integer_motion,
            superres,
            enable_cdef,
            enable_restoration,
            shape,
            color,
            separate_chroma,
            film_grain_params_present: bits.flag()?,
        })
    }

    /// Largest size of the pictures.
    pub fn size(&self) -> Option<Video> {
        let [width, height] = self.largest;
        Video::new(width, height)
    }

    /// Reject what the decoders of this library do not implement.
    pub fn require_basic(&self) -> Result<(), Error> {
        if self.shape.bit_depth > 10 {
            return Err(Error::Unsupported(Feature::BitDepth));
        }
        if self.shape.subsampling != [true; 2] {
            return Err(Error::Unsupported(Feature::Chroma));
        }
        Ok(())
    }

    #[cfg(feature = "decode")]
    /// The first operating point, which has the best quality.
    pub(crate) fn point(&self) -> OperatingPoint {
        self.points[0]
    }

    #[cfg(feature = "decode")]
    /// Whether a temporal unit can have the same picture in several sizes.
    pub(crate) fn has_spatial_layers(&self) -> bool {
        (self.point().layers >> 8).count_ones() > 1
    }
}

fn skip_uvlc(bits: &mut Bits<'_>) -> Result<(), Error> {
    let mut zeros = 0;
    while !bits.flag()? {
        zeros += 1;
        if zeros == 32 {
            return Ok(());
        }
    }
    bits.bits(zeros)?;
    Ok(())
}

fn read_color(bits: &mut Bits<'_>, profile: u8) -> Result<(Shape, ColorTags, bool), Error> {
    const UNSPECIFIED: u8 = 2;
    const SRGB: [u8; 3] = [1, 13, 0];
    let high = bits.flag()?;
    let bit_depth = match (profile, high) {
        (_, false) => 8,
        (2, true) if bits.flag()? => 12,
        _ => 10,
    };
    let monochrome = profile != 1 && bits.flag()?;
    let mut tags = [UNSPECIFIED; 3];
    if bits.flag()? {
        for tag in &mut tags {
            *tag = bits.bits(8)? as u8;
        }
    }
    let rgb = !monochrome && tags == SRGB;
    let full_range = rgb || bits.flag()?;
    let subsampling = match profile {
        _ if monochrome => [true; 2],
        _ if rgb => [false; 2],
        0 => [true; 2],
        1 => [false; 2],
        _ if bit_depth < 12 => [true, false],
        _ => {
            let horizontal = bits.flag()?;
            [horizontal, horizontal && bits.flag()?]
        }
    };
    if !monochrome && !rgb && subsampling == [true; 2] {
        // Position of the chroma samples.
        bits.bits(2)?;
    }
    let shape = Shape {
        bit_depth,
        monochrome,
        subsampling,
    };
    let [primaries, transfer, matrix] = tags;
    let color = ColorTags {
        primaries,
        transfer,
        matrix,
        full_range,
    };
    Ok((shape, color, !monochrome && bits.flag()?))
}

#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod access;
#[cfg(feature = "decode")]
pub mod decode;
mod hvcc;
pub mod nal;
#[cfg(feature = "decode")]
mod pictures;
mod pps;
mod scaling;
mod sei;
mod sets;
mod slice;
mod sps;

pub use access::AccessUnits;
pub use hvcc::HevcRecord;
#[cfg(feature = "decode")]
pub use pictures::{Current, Kept, Pictures, Reference, Started};
pub use pps::{Pps, Tiles};
pub use scaling::ScalingLists;
pub use sei::recovery_point;
pub use sets::ParameterStore;
pub use slice::{LongTerm, SliceHeader, SliceKind};
pub use sps::{Buffering, LongTermCandidate, Pcm, ReferenceSet, ShortTerm, Sps};

use wmedia_core::{Bytes, Codec, CodecId, FramingId, Video};

/// Errors while reading H.265 syntax.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// Syntax element outside the range of the standard.
    Range,
    /// Unexpected end of bitstream.
    Truncated,
    /// Not the expected kind of NAL unit.
    InvalidNal,
    /// A slice or picture parameter set refers to a set that is not known.
    MissingParameterSet,
    /// Valid syntax that is not implemented.
    Unsupported(Feature),
}

/// Part of the standard that is not implemented.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Feature {
    /// Fields of interlaced video.
    Interlaced,
    /// Chroma formats other than 4:2:0.
    Chroma,
    /// More than 10 bits per sample, or other depths for luma and chroma.
    BitDepth,
    /// Coding tools of the range extensions.
    RangeExtensions,
    /// Coding tools for screen content.
    ScreenContent,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Range => "unsupported H.265 syntax value",
            Self::Truncated => "truncated H.265 syntax element",
            Self::InvalidNal => "invalid H.265 NAL unit",
            Self::MissingParameterSet => "missing H.265 parameter set",
            Self::Unsupported(feature) => {
                return write!(f, "H.265 streams with {feature} are not supported");
            }
        })
    }
}
impl std::error::Error for Error {}

impl std::fmt::Display for Feature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Interlaced => "interlaced pictures",
            Self::Chroma => "a chroma format other than 4:2:0",
            Self::BitDepth => "more than 10 bits per sample or unequal bit depths",
            Self::RangeExtensions => "tools of the range extensions",
            Self::ScreenContent => "tools for screen content",
        })
    }
}

// The bit reader is that of H.264.
impl From<wmedia_h264::Error> for Error {
    fn from(error: wmedia_h264::Error) -> Self {
        match error {
            wmedia_h264::Error::Truncated => Self::Truncated,
            _ => Self::Range,
        }
    }
}

/// H.265 video (HEVC) with one complete access unit per packet.
pub struct H265;

/// Units behind start codes. The initialization data holds the parameter sets
/// in the same form and may be empty, because the packets can repeat them.
pub const ANNEX_B: FramingId = FramingId("h265/annex-b");

/// Units behind length fields, as in MP4. The initialization data is the
/// HEVCDecoderConfigurationRecord.
pub const LENGTH_PREFIXED: FramingId = FramingId("h265/length-prefixed");

/// Parameter sets in Annex B form.
#[derive(Clone, Debug)]
pub struct ParameterSets {
    size: Video,
    data: Bytes,
}

impl ParameterSets {
    /// Check the sets. All pictures must have the same size.
    pub fn read(data: Bytes) -> Result<Self, Error> {
        let mut sets = ParameterStore::default();
        for unit in nal::annex_b_units(&data) {
            sets.insert(unit)?;
        }
        let mut size = None;
        for pair in sets.pairs() {
            let found = pair?.0.size().ok_or(Error::Range)?;
            if *size.get_or_insert(found) != found {
                return Err(Error::Range);
            }
        }
        let size = size.ok_or(Error::MissingParameterSet)?;
        Ok(Self { size, data })
    }
}

impl Codec for H265 {
    type Media = Video;
    type Config = ParameterSets;
    const ID: CodecId = CodecId("h265");
    fn describe(config: &ParameterSets) -> (Video, FramingId, Bytes) {
        (config.size, ANNEX_B, config.data.clone())
    }
}

type Bits<'a> = wmedia_h264::bits::BitReader<'a>;

/// Read an unsigned value that must not exceed `most`.
fn ue(bits: &mut Bits<'_>, most: u32) -> Result<u32, Error> {
    let value = bits.ue()?;
    if value > most {
        return Err(Error::Range);
    }
    Ok(value)
}

/// As [ue], for limits below 256.
fn ue8(bits: &mut Bits<'_>, most: u8) -> Result<u8, Error> {
    Ok(ue(bits, most.into())? as u8)
}

/// Read a signed value within `-most..=most`.
fn se8(bits: &mut Bits<'_>, most: i8) -> Result<i8, Error> {
    match i8::try_from(bits.se()?) {
        Ok(value) if value.unsigned_abs() <= most.unsigned_abs() => Ok(value),
        _ => Err(Error::Range),
    }
}

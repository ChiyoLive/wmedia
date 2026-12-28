#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod access;
pub mod avc;
pub mod bits;
#[cfg(feature = "entropy")]
pub mod cabac;
#[cfg(feature = "entropy")]
pub mod cavlc;
#[cfg(feature = "decode")]
pub mod decode;
mod level;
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
pub use level::Vbv;
#[cfg(feature = "decode")]
pub use pictures::{Kept, Pictures, Reference, Started};
pub use pps::{Pps, WeightedB};
pub use scaling::{ScalingList, ScalingLists, ScalingMatrices};
pub use sei::recovery_point;
pub use sets::ParameterStore;
pub use slice::{
    Deblocking, Field, FilteredEdges, ListChange, Marking, MarkingOperation, SliceHeader,
    SliceKind, SliceOrder, Weight, Weights,
};
pub use sps::{Hrd, PictureOrder, Restrictions, Sps, Timing, Vui};

use wmedia_core::{Bytes, Codec, CodecId, FramingId, Video};

/// Errors while reading or writing H.264 syntax.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// Syntax element or configuration outside the supported range.
    Range,
    /// Unexpected end of bitstream.
    Truncated,
    /// Malformed Annex B framing or emulation prevention.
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
    /// Interlaced frames or fields.
    Interlaced,
    /// Chroma formats other than 4:2:0.
    Chroma,
    /// More than 8 bits per sample.
    BitDepth,
    /// Flexible macroblock ordering.
    SliceGroups,
    /// SP and SI slices.
    SwitchingSlices,
    /// Slices split into partitions.
    DataPartitions,
    /// Arbitrary slice order.
    SliceOrder,
    /// Redundant coded pictures, which only some decoders skip.
    RedundantPictures,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Range => "unsupported H.264 syntax value or configuration",
            Self::Truncated => "truncated H.264 syntax element",
            Self::InvalidNal => "invalid H.264 NAL unit",
            Self::MissingParameterSet => "missing H.264 parameter set",
            Self::Unsupported(feature) => {
                return write!(f, "H.264 streams with {feature} are not supported");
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
            Self::BitDepth => "more than 8 bits per sample",
            Self::SliceGroups => "slice groups",
            Self::SwitchingSlices => "SP or SI slices",
            Self::DataPartitions => "data partitions",
            Self::SliceOrder => "slices in arbitrary order",
            Self::RedundantPictures => "redundant pictures",
        })
    }
}

/// H.264 video with one complete access unit per packet.
pub struct H264;

/// Units behind start codes. The initialization data holds the parameter sets
/// in the same form and may be empty, because the packets can repeat them.
pub const ANNEX_B: FramingId = FramingId("h264/annex-b");

/// Units behind length fields, as in MP4 and FLV. The initialization data is
/// the AVCDecoderConfigurationRecord.
pub const LENGTH_PREFIXED: FramingId = FramingId("h264/length-prefixed");

/// One sequence and one picture parameter set with their Annex B form.
#[derive(Clone, Debug)]
pub struct ParameterSets {
    sps: Sps,
    pps: Pps,
    size: Video,
    data: Bytes,
}

impl ParameterSets {
    /// Write both sets.
    pub fn new(sps: Sps, pps: Pps) -> Result<Self, Error> {
        let mut data = Vec::new();
        sps.write(&mut data)?;
        pps.write(&sps, &mut data)?;
        Ok(Self {
            size: sps.size().ok_or(Error::Range)?,
            sps,
            pps,
            data: data.into(),
        })
    }

    /// Sequence parameter set.
    pub fn sps(&self) -> &Sps {
        &self.sps
    }

    /// Picture parameter set.
    pub fn pps(&self) -> &Pps {
        &self.pps
    }
}

impl Codec for H264 {
    type Media = Video;
    type Config = ParameterSets;
    const ID: CodecId = CodecId("h264");
    fn describe(config: &ParameterSets) -> (Video, FramingId, Bytes) {
        (config.size, ANNEX_B, config.data.clone())
    }
}

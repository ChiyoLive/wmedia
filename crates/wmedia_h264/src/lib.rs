#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

pub mod avc;
pub mod bits;
pub mod cavlc;
mod level;
pub mod nal;
mod pps;
mod scaling;
mod slice;
mod sps;

pub use level::Vbv;
pub use pps::{Pps, WeightedB};
pub use scaling::{ScalingList, ScalingLists};
pub use slice::{
    Deblocking, Field, FilteredEdges, ListChange, Marking, MarkingOperation, SliceHeader,
    SliceKind, SliceOrder, Weight, Weights,
};
pub use sps::{Hrd, PictureOrder, Restrictions, Sps, Timing, Vui};

use wmedia_core::{Bytes, Codec, CodecId, FramingId, Video};

/// Errors while reading, writing or producing H.264 syntax.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// Syntax element or configuration outside the supported range.
    Range,
    /// Even the maximum QP exceeded the available VBV budget.
    BufferExceeded,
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
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Range => "unsupported H.264 syntax value or configuration",
            Self::BufferExceeded => "frame exceeds available VBV budget",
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
        })
    }
}

/// H.264 video with one complete access unit per packet.
pub struct H264;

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
        (config.size, FramingId("h264/annex-b"), config.data.clone())
    }
}

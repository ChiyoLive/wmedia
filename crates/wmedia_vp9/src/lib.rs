#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(feature = "decode")]
pub mod decode;
mod header;
mod superframe;
#[cfg(all(test, feature = "decode"))]
mod tests;

pub use header::{
    Filter, Frame, Header, Headers, LoopFilter, Quantizer, Segmentation, Shape, valid_reference,
};
pub use superframe::frames;

use wmedia_core::{Bytes, Codec, CodecId, FramingId, Video};

/// Errors while reading VP9 syntax.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// Syntax element outside the range of the specification.
    Range,
    /// Unexpected end of the data.
    Truncated,
    /// A picture refers to one that was never received.
    MissingReference,
    /// Valid syntax that is not implemented.
    Unsupported(Feature),
}

/// Part of the specification that is not implemented.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Feature {
    /// Chroma formats other than 4:2:0.
    Chroma,
    /// 12 bits per sample.
    BitDepth,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Range => "invalid VP9 syntax value",
            Self::Truncated => "truncated VP9 picture",
            Self::MissingReference => "missing VP9 reference picture",
            Self::Unsupported(feature) => {
                return write!(f, "VP9 streams with {feature} are not supported");
            }
        })
    }
}
impl std::error::Error for Error {}

impl std::fmt::Display for Feature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Chroma => "a chroma format other than 4:2:0",
            Self::BitDepth => "12 bits per sample",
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

/// VP9 video. Each packet has one picture or a superframe, as in WebM, MP4 and
/// IVF.
pub struct Vp9;

/// The only form of the packets. There is no initialization data. That of a
/// container is ignored, because the packets repeat it.
pub const FRAMES: FramingId = FramingId("vp9/frames");

impl Codec for Vp9 {
    type Media = Video;
    type Config = Video;
    const ID: CodecId = CodecId("vp9");
    fn describe(config: &Video) -> (Video, FramingId, Bytes) {
        (*config, FRAMES, Bytes::new())
    }
}

type Bits<'a> = wmedia_h264::bits::BitReader<'a>;

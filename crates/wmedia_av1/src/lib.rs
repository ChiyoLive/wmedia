#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(feature = "decode")]
pub mod decode;
mod grain;
mod header;
mod motion;
mod record;
mod sequence;
#[cfg(all(test, feature = "decode"))]
mod tests;
mod tiles;
mod unit;

pub use grain::Grain;
pub use header::{
    Cdef, Frame, Header, Headers, Kind, LoopFilter, NO_PRIMARY, Quantizer, Restoration,
    Segmentation,
};
pub use motion::Motion;
pub use record::Av1Record;
pub use sequence::{Sequence, Shape};
pub use tiles::Tiles;
pub use unit::{Unit, UnitKind, units};

use wmedia_core::{Bytes, Codec, CodecId, FramingId, Video};

/// Errors while reading AV1 syntax.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// Syntax element outside the range of the specification.
    Range,
    /// Unexpected end of the data.
    Truncated,
    /// A picture came before the sequence header.
    MissingSequence,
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
            Self::Range => "invalid AV1 syntax value",
            Self::Truncated => "truncated AV1 unit",
            Self::MissingSequence => "missing AV1 sequence header",
            Self::MissingReference => "missing AV1 reference picture",
            Self::Unsupported(feature) => {
                return write!(f, "AV1 streams with {feature} are not supported");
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

/// AV1 video with one temporal unit per packet.
pub struct Av1;

/// The only form of the packets, the low-overhead format of units with a size,
/// as in MP4, WebM and IVF. The initialization data is an [Av1Record] or
/// empty, because the packets can repeat the sequence header.
pub const UNITS: FramingId = FramingId("av1/units");

impl Codec for Av1 {
    type Media = Video;
    type Config = Av1Record;
    const ID: CodecId = CodecId("av1");
    fn describe(config: &Av1Record) -> (Video, FramingId, Bytes) {
        (config.size, UNITS, config.data.clone())
    }
}

type Bits<'a> = wmedia_h264::bits::BitReader<'a>;

/// An unsigned value below `count`, which must not be zero.
fn below(bits: &mut Bits<'_>, count: u32) -> Result<u32, Error> {
    let width = 32 - count.leading_zeros() as u8;
    let short = ((1u64 << width) - u64::from(count)) as u32;
    let value = bits.bits(width - 1)?;
    if value < short {
        return Ok(value);
    }
    Ok((value << 1) - short + u32::from(bits.flag()?))
}

/// A signed value with this many bits.
fn signed(bits: &mut Bits<'_>, width: u8) -> Result<i16, Error> {
    let value = bits.bits(width)? as i16;
    let sign = 1 << (width - 1);
    Ok((value ^ sign) - sign)
}

#[test]
fn values_have_the_right_width() {
    // Five values take two bits, or three from the fourth on.
    let mut bits = Bits::new(&[0b0001_1011, 0b0111_1000]);
    let read: Vec<_> = (0..5).map(|_| below(&mut bits, 5).unwrap()).collect();
    assert_eq!(read, [0, 1, 2, 3, 4]);
    assert_eq!(below(&mut bits, 1), Ok(0));
    let mut bits = Bits::new(&[0b0111_1000, 0xff]);
    let read = [4, 4, 7].map(|width| signed(&mut bits, width).unwrap());
    assert_eq!(read, [7, -8, -1]);
}

// Its examples need these features, so other builds do not test them.
#![cfg_attr(
    any(not(doctest), all(feature = "vp8_dec", feature = "vp9_dec")),
    doc = include_str!("../README.md")
)]
#![deny(unsafe_code)]

mod alpha;
#[cfg(any(feature = "vp8_dec", feature = "vp9_dec"))]
mod bits;
#[cfg(any(feature = "vp8_dec", feature = "vp9_dec"))]
mod growing;
#[cfg(any(feature = "vp8_dec", feature = "vp9_dec"))]
mod job;
#[cfg(any(feature = "vp8_dec", feature = "vp9_dec"))]
mod picture;
#[cfg(feature = "vp8_dec")]
mod vp8;
#[cfg(feature = "vp9_dec")]
mod vp9;

use std::fmt;

pub use alpha::AlphaDecoder;
#[cfg(feature = "vp8_dec")]
pub use vp8::{VP8_FRAME, Vp8, Vp8Decoder, Vp8DecoderConfig};
#[cfg(feature = "vp9_dec")]
pub use vp9::{Vp9Decoder, Vp9DecoderConfig};

/// Why the decoder cannot do what was asked.
///
/// Lost and damaged data is not an error. It leaves frames with
/// [damaged](wmedia_core::Frame::damaged) set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The data is not a picture.
    InvalidData,
    /// Transparent pictures are only supported with 8 bits.
    AlphaDepth,
    /// The VP9 stream uses something that is not supported.
    #[cfg(feature = "vp9_dec")]
    Vp9(wmedia_vp9::Error),
}

#[cfg(feature = "vp9_dec")]
impl From<wmedia_vp9::Error> for Error {
    fn from(error: wmedia_vp9::Error) -> Self {
        Self::Vp9(error)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidData => f.write_str("the data is not a picture"),
            Self::AlphaDepth => f.write_str("unsupported: transparency with 10 bits"),
            #[cfg(feature = "vp9_dec")]
            Self::Vp9(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

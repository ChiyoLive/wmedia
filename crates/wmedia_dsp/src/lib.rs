// Its examples need these features, so other builds do not test them.
#![cfg_attr(
    any(not(doctest), all(feature = "h264", feature = "opus", feature = "pixel", feature = "dct4", feature = "vp8", feature = "vp9")),
    doc = include_str!("../README.md")
)]
#![deny(unsafe_code)]

#[cfg(any(
    feature = "flac",
    feature = "pcm",
    feature = "audio",
    feature = "h264",
    feature = "vp8",
    feature = "vp9"
))]
mod vectors;

#[cfg(feature = "audio")]
pub mod audio;

#[cfg(feature = "aac")]
pub mod aac;

#[cfg(all(feature = "aac_dec", feature = "he_aac_dec"))]
pub mod he_aac;

#[cfg(feature = "flac")]
pub mod flac;
#[cfg(feature = "mp3")]
pub mod mp3;
#[cfg(feature = "pcm")]
pub mod pcm;
#[cfg(feature = "vorbis")]
pub mod vorbis;

/// 8-bit H.264 motion, transform and filtering kernels.
#[cfg(feature = "h264")]
pub mod h264;

/// Rotations before and after the complex FFT of a DCT-IV.
#[cfg(feature = "dct4")]
pub mod dct4;

/// SILK and CELT kernels for Opus encoding and decoding.
#[cfg(feature = "opus")]
pub mod opus;

/// Color transforms, interpolation and 8-bit pixel layout kernels.
#[cfg(feature = "pixel")]
pub mod pixel;

#[cfg(any(feature = "vp8", feature = "vp9"))]
mod edge;
/// VP8 prediction, transform and filtering kernels.
#[cfg(feature = "vp8")]
pub mod vp8;
/// VP9 prediction, transform and filtering kernels.
#[cfg(feature = "vp9")]
#[allow(clippy::too_many_arguments)]
pub mod vp9;

#[cfg(any(feature = "vp8", feature = "vp9"))]
mod simd;

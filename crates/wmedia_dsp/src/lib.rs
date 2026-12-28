#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]

/// 8-bit H.264 motion, transform and filtering kernels.
pub mod h264;

/// Rotations before and after the complex FFT of a DCT-IV.
pub mod dct4;

/// Pitch analysis shared by SILK and CELT.
#[cfg(feature = "opus")]
pub mod opus;

/// Color transforms, interpolation and 8-bit pixel layout kernels.
#[cfg(feature = "pixel")]
pub mod pixel;

/// VP8 prediction, transform and filtering kernels.
pub mod vp8;
#[allow(clippy::too_many_arguments)]
pub mod vp9;

mod simd;

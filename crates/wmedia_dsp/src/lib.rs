#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]

/// 8-bit H.264 motion, transform and filtering kernels.
pub mod h264;

/// Rotations before and after the complex FFT of a DCT-IV.
pub mod dct4;

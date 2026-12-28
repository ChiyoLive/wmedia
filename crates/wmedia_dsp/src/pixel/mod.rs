//! Kernels shared by image converters. RGB and YUV components use byte units.
mod dispatch;
mod portable;
mod types;
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
mod x86;

pub use dispatch::Layout;
pub use portable::color::{codes, quantize, store, unpack};
pub use portable::filter::{cubic, half_row, sample};
pub use portable::layout::swap_rb;
pub use types::{Conversion, Cubic, Grid, Matrix, Tap};

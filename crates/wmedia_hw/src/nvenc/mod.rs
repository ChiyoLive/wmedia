//! H.264 encoding on NVIDIA GPUs through the driver's own interface.
//!
//! [probe] lists the adapters and what they can do. [Nvenc::open] opens one
//! driver session, [Nvenc::preset] reads NVIDIA's settings for a preset, and
//! [Nvenc::encoder] starts encoding with the edited settings.
//!
//! Nothing in this module falls back. A missing driver, an old driver, a
//! setting the GPU lacks and a failed encode are separate values of [Error],
//! and the application decides whether to use another encoder.
//!
//! Declarations for everything else in the interface, including HEVC and AV1,
//! are in [sys]. [functions] returns the driver's function table for them.
mod api;
mod config;
mod device;
mod error;
mod picture;
mod session;
mod surface;
pub mod sys;
#[cfg(test)]
mod sys_layout;
#[cfg(test)]
mod tests;

#[cfg(feature = "h264_mf_enc")]
pub(crate) use api::opening;
pub use api::{ApiVersion, StructVersion, driver_api, functions};
pub use config::*;
pub use device::{Capabilities, Gpu, Nvenc, probe};
pub use error::{Error, Status};
pub use picture::*;
pub use session::Encoder;

#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

pub mod audio;
pub mod curve;
pub mod video;

pub use curve::{Point, SharedRates, bd_quality, bd_rate, shared_bd_rates, tool_effect};
pub use video::h264::coding_tools;

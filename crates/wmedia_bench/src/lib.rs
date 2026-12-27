#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

pub mod audio;
pub mod curve;
pub mod demux;
pub mod mux;
pub mod video;

pub use curve::{Point, SharedRates, bd_quality, bd_rate, shared_bd_rates, tool_effect};

/// Any failure of a benchmark. It ends the run with a message.
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

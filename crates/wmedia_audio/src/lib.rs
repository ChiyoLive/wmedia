#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

pub mod aac;
mod downmix;

pub use downmix::downmix_to_stereo;

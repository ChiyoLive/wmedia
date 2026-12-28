// Its examples need these features, so other builds do not test them.
#![cfg_attr(
    any(not(doctest), all(feature = "aac_enc", feature = "aac_dec")),
    doc = include_str!("../README.md")
)]
#![forbid(unsafe_code)]

#[cfg(any(feature = "aac_enc", feature = "aac_dec"))]
pub mod aac;
mod downmix;

pub use downmix::downmix_to_stereo;

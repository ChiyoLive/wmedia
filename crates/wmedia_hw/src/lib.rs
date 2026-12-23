#![doc = include_str!("../README.md")]

#[cfg(all(windows, target_pointer_width = "64"))]
pub mod nvenc;

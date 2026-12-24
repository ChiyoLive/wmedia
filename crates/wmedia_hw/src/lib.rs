#![doc = include_str!("../README.md")]

#[cfg(all(windows, target_pointer_width = "64"))]
pub mod d3d;
#[cfg(all(windows, target_pointer_width = "64"))]
pub mod dxva;
#[cfg(all(windows, target_pointer_width = "64"))]
pub mod nvenc;
/// The version of the `windows` crate whose types appear in this interface.
#[cfg(all(windows, target_pointer_width = "64"))]
pub use windows;

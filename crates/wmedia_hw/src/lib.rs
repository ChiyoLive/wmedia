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

/// Applications open codecs on one thread and run them on another.
#[cfg(all(windows, target_pointer_width = "64"))]
const _: () = {
    const fn movable<T: Send>() {}
    movable::<d3d::Device>();
    movable::<d3d::Texture>();
    movable::<d3d::Frame>();
    movable::<d3d::Download>();
    movable::<dxva::H264Decoder>();
    movable::<dxva::H265Decoder>();
    movable::<dxva::Vp9Decoder>();
    movable::<dxva::Av1Decoder>();
    movable::<nvenc::Nvenc>();
    movable::<nvenc::H264Config>();
    movable::<nvenc::Picture>();
    movable::<nvenc::Encoder>();
};

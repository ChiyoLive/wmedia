// Its examples need these features, so other builds do not test them.
#![cfg_attr(
    any(
        not(doctest),
        all(feature = "h264_nvenc", feature = "h264_dxva", feature = "h264_mf_enc")
    ),
    doc = include_str!("../README.md")
)]

// Parts of it serve only the encoder or only the decoders.
#[cfg(all(windows, target_pointer_width = "64"))]
#[cfg_attr(
    not(all(feature = "h264_nvenc", feature = "dxva")),
    allow(dead_code, unused_imports)
)]
pub mod d3d;
#[cfg(all(windows, target_pointer_width = "64", feature = "dxva"))]
pub mod dxva;
// Parts of it serve only some of the codecs.
#[cfg(all(windows, target_pointer_width = "64", feature = "mf"))]
#[cfg_attr(
    not(all(
        feature = "aac_mf_dec",
        feature = "aac_mf_enc",
        feature = "h264_mf_dec",
        feature = "h264_mf_enc"
    )),
    allow(dead_code, unused_imports)
)]
pub mod mf;
#[cfg(all(windows, target_pointer_width = "64", feature = "h264_nvenc"))]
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
    #[cfg(feature = "h264_dxva")]
    movable::<dxva::H264Decoder>();
    #[cfg(feature = "h265_dxva")]
    movable::<dxva::H265Decoder>();
    #[cfg(feature = "vp9_dxva")]
    movable::<dxva::Vp9Decoder>();
    #[cfg(feature = "av1_dxva")]
    movable::<dxva::Av1Decoder>();
    #[cfg(feature = "aac_mf_dec")]
    movable::<mf::AacDecoder>();
    #[cfg(feature = "aac_mf_enc")]
    movable::<mf::AacEncoder>();
    #[cfg(feature = "h264_mf_dec")]
    movable::<mf::H264Decoder>();
    #[cfg(feature = "h264_mf_enc")]
    movable::<mf::H264Encoder>();
    #[cfg(feature = "h264_nvenc")]
    movable::<nvenc::Nvenc>();
    #[cfg(feature = "h264_nvenc")]
    movable::<nvenc::H264Config>();
    #[cfg(feature = "h264_nvenc")]
    movable::<nvenc::Picture>();
    #[cfg(feature = "h264_nvenc")]
    movable::<nvenc::Encoder>();
};

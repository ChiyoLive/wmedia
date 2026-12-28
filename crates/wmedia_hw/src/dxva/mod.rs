//! Video decoding on the GPU through Direct3D 12 and Direct3D 11.
//!
//! Both interfaces take the picture parameters of DXVA (DirectX Video
//! Acceleration) and work with the GPUs of all vendors. [probe] tells what
//! each adapter decodes. The application picks a device, and nothing here
//! falls back to another one.
// The parts that the decoders share have functions that not all of them use.
#![cfg_attr(
    not(all(
        feature = "h264_dxva",
        feature = "h265_dxva",
        feature = "vp9_dxva",
        feature = "av1_dxva"
    )),
    allow(dead_code)
)]

#[cfg(feature = "av1_dxva")]
mod av1;
mod d3d11;
mod d3d12;
mod data;
#[cfg(feature = "h264_dxva")]
mod h264;
#[cfg(feature = "h265_dxva")]
mod h265;
mod surface;
#[cfg(feature = "vp9_dxva")]
mod vp9;

use crate::d3d::{self, Adapter, Device, Interface};
use std::{fmt, sync::Arc, task::Waker, time::Duration};
use surface::{Picture, Pool, Slot};
use windows::{Win32::Graphics::Dxgi::Common::DXGI_FORMAT, core::GUID};
#[cfg(feature = "av1_dxva")]
use wmedia_av1::{Av1, Av1Record};
use wmedia_core::{
    Codec as _, Decoder, Listener, Output, Packet, Session, StreamDesc, SubmitError, Video,
    decode::Decoded,
};
#[cfg(feature = "h264_dxva")]
use wmedia_h264::H264;
#[cfg(feature = "h265_dxva")]
use wmedia_h265::H265;
#[cfg(feature = "vp9_dxva")]
use wmedia_vp9::Vp9;

/// Pictures that the device works on at once.
const DEPTH: usize = 4;
/// Most frames that the application can ask for. Direct3D 11 has names for
/// 127 textures, which include references and pictures in work.
const MOST_FRAMES: u8 = 64;

/// Why the GPU cannot decode something. Nothing here is replaced with another
/// decoder. The application decides what to do next.
///
/// Lost and damaged data is not an error. It leaves frames with
/// [damaged](d3d::Frame::damaged) set.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The device has no decoder for this kind of video or for pictures of
    /// this size.
    NoDecoder,
    /// The device can only decode into textures that nothing else can read.
    /// This library does not support that kind of Direct3D 12 decoder.
    NeedsCopy,
    /// [DecoderConfig::frames] is more than 64.
    TooManyFrames,
    /// [DecoderConfig::detect_errors] is set, but this interface does not
    /// tell about errors. Only Direct3D 12 does.
    NoErrorReports,
    /// The driver has no room for the data of a picture. Only Direct3D 11 has
    /// such a limit. Later pictures that refer to this one are damaged.
    PictureTooLarge,
    /// The stream uses a part of the standard that this decoder lacks.
    Unsupported(Feature),
    /// The stream should start here, but its parameter sets are not known.
    MissingParameterSet,
    /// The initialization data or a parameter set is not valid.
    InvalidConfiguration,
    /// Problem with the adapter or device.
    Device(d3d::Error),
}

/// Part of a standard that the decoders lack.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Feature {
    /// Part of H.264.
    #[cfg(feature = "h264_dxva")]
    H264(wmedia_h264::Feature),
    /// Part of H.265.
    #[cfg(feature = "h265_dxva")]
    H265(wmedia_h265::Feature),
    /// Part of VP9.
    #[cfg(feature = "vp9_dxva")]
    Vp9(wmedia_vp9::Feature),
    /// Part of AV1.
    #[cfg(feature = "av1_dxva")]
    Av1(wmedia_av1::Feature),
}

impl fmt::Display for Feature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(feature = "h264_dxva")]
            Self::H264(feature) => feature.fmt(f),
            #[cfg(feature = "h265_dxva")]
            Self::H265(feature) => feature.fmt(f),
            #[cfg(feature = "vp9_dxva")]
            Self::Vp9(feature) => feature.fmt(f),
            #[cfg(feature = "av1_dxva")]
            Self::Av1(feature) => feature.fmt(f),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDecoder => f.write_str("the GPU does not decode video of this kind and size"),
            Self::NeedsCopy => {
                f.write_str("the GPU decodes only into textures that nothing else can read")
            }
            Self::TooManyFrames => {
                write!(f, "an application can hold at most {MOST_FRAMES} frames")
            }
            Self::NoErrorReports => {
                f.write_str("only Direct3D 12 tells about errors inside of slices")
            }
            Self::PictureTooLarge => f.write_str("the driver has no room for this picture"),
            Self::Unsupported(feature) => write!(f, "cannot decode {feature}"),
            Self::MissingParameterSet => f.write_str("parameter sets of the stream are missing"),
            Self::InvalidConfiguration => f.write_str("invalid parameter sets"),
            Self::Device(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<d3d::Error> for Error {
    fn from(error: d3d::Error) -> Self {
        Self::Device(error)
    }
}

#[cfg(feature = "h264_dxva")]
impl From<wmedia_h264::Error> for Error {
    fn from(error: wmedia_h264::Error) -> Self {
        match error {
            wmedia_h264::Error::Unsupported(feature) => Self::Unsupported(Feature::H264(feature)),
            wmedia_h264::Error::MissingParameterSet => Self::MissingParameterSet,
            _ => Self::InvalidConfiguration,
        }
    }
}

#[cfg(feature = "h265_dxva")]
impl From<wmedia_h265::Error> for Error {
    fn from(error: wmedia_h265::Error) -> Self {
        match error {
            wmedia_h265::Error::Unsupported(feature) => Self::Unsupported(Feature::H265(feature)),
            wmedia_h265::Error::MissingParameterSet => Self::MissingParameterSet,
            _ => Self::InvalidConfiguration,
        }
    }
}

#[cfg(feature = "vp9_dxva")]
impl From<wmedia_vp9::Error> for Error {
    fn from(error: wmedia_vp9::Error) -> Self {
        match error {
            wmedia_vp9::Error::Unsupported(feature) => Self::Unsupported(Feature::Vp9(feature)),
            _ => Self::InvalidConfiguration,
        }
    }
}

#[cfg(feature = "av1_dxva")]
impl From<wmedia_av1::Error> for Error {
    fn from(error: wmedia_av1::Error) -> Self {
        match error {
            wmedia_av1::Error::Unsupported(feature) => Self::Unsupported(Feature::Av1(feature)),
            wmedia_av1::Error::MissingSequence => Self::MissingParameterSet,
            _ => Self::InvalidConfiguration,
        }
    }
}

/// A kind of video that a GPU can have a decoder for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Format {
    /// H.264 with 8 bits per sample and 4:2:0 chroma.
    #[cfg(feature = "h264_dxva")]
    H264,
    /// H.265 with 8 bits per sample and 4:2:0 chroma, as in the profile Main.
    #[cfg(feature = "h265_dxva")]
    H265,
    /// H.265 with 10 bits per sample and 4:2:0 chroma, as in the profile
    /// Main 10.
    #[cfg(feature = "h265_dxva")]
    H265TenBit,
    /// VP9 with 8 bits per sample and 4:2:0 chroma, as in profile 0.
    #[cfg(feature = "vp9_dxva")]
    Vp9,
    /// VP9 with 10 bits per sample and 4:2:0 chroma, as in profile 2.
    #[cfg(feature = "vp9_dxva")]
    Vp9TenBit,
    /// AV1 with 8 bits per sample and 4:2:0 chroma or none, as in the profile
    /// Main.
    #[cfg(feature = "av1_dxva")]
    Av1,
    /// AV1 with 10 bits per sample and 4:2:0 chroma or none, as in the profile
    /// Main.
    #[cfg(feature = "av1_dxva")]
    Av1TenBit,
}

/// An adapter with one version of Direct3D and what it decodes.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Gpu {
    /// The adapter.
    pub adapter: Adapter,
    /// Version of Direct3D.
    pub interface: Interface,
    /// See [Format::H264].
    #[cfg(feature = "h264_dxva")]
    pub h264: Result<Capabilities, Error>,
    /// See [Format::H265].
    #[cfg(feature = "h265_dxva")]
    pub h265: Result<Capabilities, Error>,
    /// See [Format::H265TenBit].
    #[cfg(feature = "h265_dxva")]
    pub h265_ten_bit: Result<Capabilities, Error>,
    /// See [Format::Vp9].
    #[cfg(feature = "vp9_dxva")]
    pub vp9: Result<Capabilities, Error>,
    /// See [Format::Vp9TenBit].
    #[cfg(feature = "vp9_dxva")]
    pub vp9_ten_bit: Result<Capabilities, Error>,
    /// See [Format::Av1].
    #[cfg(feature = "av1_dxva")]
    pub av1: Result<Capabilities, Error>,
    /// See [Format::Av1TenBit].
    #[cfg(feature = "av1_dxva")]
    pub av1_ten_bit: Result<Capabilities, Error>,
}

/// What a decoder can do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Capabilities {
    /// Largest usual picture size that the driver accepts. The driver can
    /// still refuse such a stream, so ask [check] about a concrete one.
    pub largest: Video,
    /// Whether [DecoderConfig::detect_errors] is available.
    pub error_reports: bool,
}

/// Ask all adapters what they decode, in the order of Windows and with
/// Direct3D 12 first. This creates a device on each adapter.
pub fn probe() -> Result<Vec<Gpu>, Error> {
    let mut found = Vec::new();
    for adapter in d3d::adapters()? {
        for interface in [Interface::D3d12, Interface::D3d11] {
            let device = Device::on_adapter(adapter.luid, interface).map_err(Error::Device);
            let ask = |format| capabilities(device.as_ref().map_err(Clone::clone)?, format);
            found.push(Gpu {
                adapter: adapter.clone(),
                interface,
                #[cfg(feature = "h264_dxva")]
                h264: ask(Format::H264),
                #[cfg(feature = "h265_dxva")]
                h265: ask(Format::H265),
                #[cfg(feature = "h265_dxva")]
                h265_ten_bit: ask(Format::H265TenBit),
                #[cfg(feature = "vp9_dxva")]
                vp9: ask(Format::Vp9),
                #[cfg(feature = "vp9_dxva")]
                vp9_ten_bit: ask(Format::Vp9TenBit),
                #[cfg(feature = "av1_dxva")]
                av1: ask(Format::Av1),
                #[cfg(feature = "av1_dxva")]
                av1_ten_bit: ask(Format::Av1TenBit),
            });
        }
    }
    Ok(found)
}

/// What a device can do with a kind of video.
pub fn capabilities(device: &Device, format: Format) -> Result<Capabilities, Error> {
    const SIZES: [[u16; 2]; 8] = [
        [8192, 8192],
        [8192, 4352],
        [7680, 4320],
        [4096, 4096],
        [4096, 2304],
        [3840, 2160],
        [2560, 1440],
        [1920, 1088],
    ];
    let mut last = Error::NoDecoder;
    for [width, height] in SIZES {
        let size = [width.into(), height.into()];
        let supported = match format {
            #[cfg(feature = "h264_dxva")]
            Format::H264 => h264::supports(device, size),
            #[cfg(feature = "h265_dxva")]
            Format::H265 => h265::supports(device, 8, size),
            #[cfg(feature = "h265_dxva")]
            Format::H265TenBit => h265::supports(device, 10, size),
            #[cfg(feature = "vp9_dxva")]
            Format::Vp9 => vp9::supports(device, 8, size),
            #[cfg(feature = "vp9_dxva")]
            Format::Vp9TenBit => vp9::supports(device, 10, size),
            #[cfg(feature = "av1_dxva")]
            Format::Av1 => av1::supports(device, 8, size),
            #[cfg(feature = "av1_dxva")]
            Format::Av1TenBit => av1::supports(device, 10, size),
        };
        match supported {
            Ok(()) => {
                let size =
                    |v: u16| std::num::NonZeroU32::from(std::num::NonZeroU16::new(v)?).into();
                let (Some(width), Some(height)) = (size(width), size(height)) else {
                    continue;
                };
                return Ok(Capabilities {
                    largest: Video { width, height },
                    error_reports: matches!(device, Device::D3d12(_)),
                });
            }
            Err(error) => last = error,
        }
    }
    Err(last)
}

fn supports(
    device: &Device,
    profile: GUID,
    format: DXGI_FORMAT,
    size: [u32; 2],
) -> Result<(), Error> {
    match device {
        Device::D3d12(device) => d3d12::support(device, profile, format, size).map(|_| ()),
        Device::D3d11(device) => d3d11::support(device, profile, format, size).map(|_| ()),
    }
}

/// Whether the device decodes this stream, as far as its description tells.
/// A codec whose feature is not enabled counts as
/// [NoDecoder](Error::NoDecoder).
///
/// Without parameter sets in the description, as in raw streams and always in
/// VP9, this returns [MissingParameterSet](Error::MissingParameterSet).
#[cfg_attr(
    not(any(feature = "h264_dxva", feature = "h265_dxva", feature = "av1_dxva")),
    allow(unused_variables)
)]
pub fn check(device: &Device, stream: &StreamDesc<Video>) -> Result<(), Error> {
    let any = match stream.codec.codec {
        #[cfg(feature = "h264_dxva")]
        H264::ID => {
            let mut any = false;
            for pair in wmedia_h264::decode::parameter_sets(stream)?.pairs() {
                let (sps, pps) = pair?;
                sps.require_basic()?;
                h264::require(pps)?;
                h264::supports(device, h264::coded_size(sps))?;
                any = true;
            }
            any
        }
        #[cfg(feature = "h265_dxva")]
        H265::ID => {
            let mut any = false;
            for pair in wmedia_h265::decode::parameter_sets(stream)?.pairs() {
                let (sps, pps) = pair?;
                sps.require_basic()?;
                pps.require_basic()?;
                h265::check(device, sps)?;
                any = true;
            }
            any
        }
        #[cfg(feature = "av1_dxva")]
        Av1::ID => {
            let record = stream.codec.init_data.clone();
            let any = !record.is_empty();
            if any {
                av1::check(device, &Av1Record::read(record)?.sequence)?;
            }
            any
        }
        #[cfg(feature = "vp9_dxva")]
        Vp9::ID => false,
        _ => return Err(Error::NoDecoder),
    };
    if any {
        Ok(())
    } else {
        Err(Error::MissingParameterSet)
    }
}

/// One picture in the terms of DXVA.
struct Request<'a> {
    /// References with their entries. Entries can appear twice.
    references: &'a [(u8, &'a Picture)],
    parameters: &'a [u8],
    matrices: &'a [u8],
    slices: &'a [u8],
    bitstream: &'a [u8],
    /// The output has film grain, which references must not have.
    grain: bool,
    /// Blocks can copy from the picture itself.
    copies: bool,
}

/// The textures of a stream.
#[derive(Clone, Copy)]
struct Layout {
    profile: GUID,
    format: DXGI_FORMAT,
    size: [u32; 2],
    /// Most references of a picture.
    references: usize,
    slots: usize,
    /// Pictures can have references of another size. The driver keeps state
    /// between them, so the decoder is made for this size and stays.
    largest: Option<[u32; 2]>,
}

/// Memory for the next picture.
struct Target {
    slot: Slot,
    /// Name of the picture in the parameters.
    entry: u8,
}

/// The part that differs between the versions of Direct3D.
enum Submission {
    D3d11(d3d11::Engine),
    D3d12(d3d12::Engine),
}

struct Engine {
    submission: Submission,
    device: Device,
    listener: Arc<Listener>,
    pool: Arc<Pool>,
}

impl Engine {
    fn new(device: Device, detect_errors: bool) -> Result<Self, Error> {
        let listener = Arc::<Listener>::default();
        Ok(Self {
            submission: match &device {
                Device::D3d12(device) => {
                    Submission::D3d12(d3d12::Engine::new(device, detect_errors)?)
                }
                Device::D3d11(device) => Submission::D3d11(d3d11::Engine::new(device)?),
            },
            device,
            pool: Pool::new(0, listener.clone()),
            listener,
        })
    }

    fn configure(&mut self, layout: Layout) -> Result<(), Error> {
        let result = match &mut self.submission {
            Submission::D3d11(engine) => engine.configure(layout),
            Submission::D3d12(engine) => engine.configure(layout),
        };
        self.checked(result)?;
        // Frames that the application still holds belong to the old pool.
        self.pool = Pool::new(layout.slots, self.listener.clone());
        Ok(())
    }

    /// Choose the texture of the next picture. `taken` tells which entries
    /// its references have.
    fn target(&self, taken: impl Fn(&u8) -> bool) -> Result<Target, Error> {
        let slot = self.pool.take().ok_or(d3d::Error::Lost)?;
        let entry = match &self.submission {
            Submission::D3d11(engine) if engine.is_array() => slot.index as u8,
            _ => (0..=16).find(|e| !taken(e)).unwrap_or(16),
        };
        Ok(Target { slot, entry })
    }

    fn empty(&mut self) -> Result<Picture, Error> {
        let slot = self.pool.take().ok_or(d3d::Error::Lost)?;
        match &mut self.submission {
            Submission::D3d11(engine) => engine.empty(slot),
            Submission::D3d12(engine) => engine.empty(slot),
        }
    }

    fn decode(&mut self, target: Target, request: &Request<'_>) -> Result<Picture, Error> {
        let result = match &mut self.submission {
            Submission::D3d11(engine) => {
                engine.decode(target.slot, target.entry, request, &self.listener)
            }
            Submission::D3d12(engine) => {
                engine.decode(target.slot, target.entry, request, &self.listener)
            }
        };
        self.checked(result)
    }

    /// Any call can fail once the device is lost.
    fn checked<T>(&self, result: Result<T, Error>) -> Result<T, Error> {
        match result {
            Err(_) if self.device.lost() => Err(Error::Device(d3d::Error::Lost)),
            result => result,
        }
    }
}

/// Settings of a decoder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct DecoderConfig {
    /// Frames that the application can hold at once while decoding goes on.
    /// Holding more can make [send](Decoder::send) return
    /// [Full](SubmitError::Full) until one of them is dropped. At most 64.
    pub frames: u8,
    /// Ask the GPU after each picture whether it could decode all of it, and
    /// set [damaged](d3d::Frame::damaged) if not. This finds wrong data inside
    /// of slices. Lost slices and pictures are found without it.
    ///
    /// Off by default, because it takes about 7% of the speed on an RTX 3060.
    /// Only Direct3D 12 has these reports. With Direct3D 11 the decoder does
    /// not open.
    pub detect_errors: bool,
}

impl Default for DecoderConfig {
    fn default() -> Self {
        Self {
            frames: 4,
            detect_errors: false,
        }
    }
}

// The decoders differ only in the syntax that they read.
macro_rules! decoder {
    ($(#[$text:meta])* $name:ident, $format:ident, $syntax:ident, [$($kind:ident),+]) => {
        $(#[$text])*
        ///
        /// Its frames stay in GPU memory. No call blocks.
        /// [receive](Decoder::receive) returns [Pending](Output::Pending)
        /// while the GPU works on the next frame. Frames are complete when they
        /// are received.
        pub struct $name {
            pipeline: $syntax::decode::Pipeline<$format::Hardware>,
        }

        impl $name {
            /// Create a decoder on the device where the frames are needed.
            pub fn new(device: Device, config: DecoderConfig) -> Result<Self, Error> {
                let engine = open(device, config, &[$(Format::$kind),+])?;
                let hardware = $format::Hardware::new(engine, config.frames.into());
                Ok(Self {
                    pipeline: $syntax::decode::Pipeline::new(hardware, DEPTH),
                })
            }
        }

        impl Session for $name {
            type Error = Error;
            fn finish(&mut self) -> Result<(), Error> {
                self.pipeline.finish()
            }
            fn reset(&mut self) -> Result<(), Error> {
                self.pipeline.reset();
                Ok(())
            }
            fn set_waker(&mut self, waker: &Waker) {
                self.pipeline.backend().engine().listener.set(waker);
            }
            fn wait(&self, limit: Duration) -> bool {
                self.pipeline.wait(limit)
            }
        }

        impl Decoder for $name {
            type Media = Video;
            type Frame = d3d::Frame;
            /// Decode one access unit. Returns [Full](SubmitError::Full) while
            /// the GPU works on several pictures, frames wait to be received,
            /// or the application holds too many of them.
            fn send(
                &mut self,
                packet: Packet<Video>,
            ) -> Result<(), SubmitError<Packet<Video>, Error>> {
                self.pipeline.send(packet)
            }
            fn receive(&mut self) -> Result<Output<d3d::Frame>, Error> {
                let output = self.pipeline.receive()?;
                frame(output, &self.pipeline.backend().engine().device)
            }
        }
    };
}

#[cfg(feature = "h264_dxva")]
decoder! {
    /// H.264 decoder on a GPU for progressive video with 8 bits per sample and
    /// 4:2:0 chroma. The frames have the format [Nv12](wmedia_core::PixelFormat::Nv12).
    ///
    /// It takes the same packets as the decoder in software and follows the
    /// same rules.
    H264Decoder, h264, wmedia_h264, [H264]
}

#[cfg(feature = "h265_dxva")]
decoder! {
    /// H.265 decoder on a GPU for progressive video with 4:2:0 chroma.
    ///
    /// The frames of video with 8 bits per sample have the format
    /// [Nv12](wmedia_core::PixelFormat::Nv12), those with 10 bits
    /// [P010](wmedia_core::PixelFormat::P010). HDR is not converted. The
    /// [color](d3d::Frame::color) of a frame tells how to show it.
    H265Decoder, h265, wmedia_h265, [H265, H265TenBit]
}

#[cfg(feature = "vp9_dxva")]
decoder! {
    /// VP9 decoder on a GPU for video with 4:2:0 chroma.
    ///
    /// The frames of video with 8 bits per sample have the format
    /// [Nv12](wmedia_core::PixelFormat::Nv12), those with 10 bits
    /// [P010](wmedia_core::PixelFormat::P010). The size can change with any
    /// frame. A packet gives at most one frame.
    Vp9Decoder, vp9, wmedia_vp9, [Vp9, Vp9TenBit]
}

#[cfg(feature = "av1_dxva")]
decoder! {
    /// AV1 decoder on a GPU for video with 4:2:0 chroma or without chroma.
    ///
    /// The frames of video with 8 bits per sample have the format
    /// [Nv12](wmedia_core::PixelFormat::Nv12), those with 10 bits
    /// [P010](wmedia_core::PixelFormat::P010). The size can change with any
    /// frame. The GPU adds film grain if the video has it.
    Av1Decoder, av1, wmedia_av1, [Av1, Av1TenBit]
}

fn open(device: Device, config: DecoderConfig, formats: &[Format]) -> Result<Engine, Error> {
    let mut supported = Err(Error::NoDecoder);
    for &format in formats {
        supported = capabilities(&device, format);
        if supported.is_ok() {
            break;
        }
    }
    let error_reports = supported?.error_reports;
    if config.frames > MOST_FRAMES {
        return Err(Error::TooManyFrames);
    }
    if config.detect_errors && !error_reports {
        return Err(Error::NoErrorReports);
    }
    Engine::new(device, config.detect_errors)
}

fn frame(
    output: Output<Decoded<Arc<Picture>>>,
    device: &Device,
) -> Result<Output<d3d::Frame>, Error> {
    Ok(match output {
        Output::Ready(_) if device.lost() => return Err(Error::Device(d3d::Error::Lost)),
        Output::Ready(decoded) => Output::Ready(d3d::Frame {
            texture: decoded.picture.texture.clone(),
            format: decoded.picture.format,
            size: decoded.info.size,
            crop: decoded.info.crop,
            lease: decoded.picture.lease(),
            pts: decoded.info.pts,
            color: decoded.info.color,
            damaged: decoded.damaged,
        }),
        Output::NeedInput => Output::NeedInput,
        Output::Pending => Output::Pending,
        Output::End => Output::End,
    })
}

// They need several of the backends together.
#[cfg(all(
    test,
    feature = "h264_dxva",
    feature = "h265_dxva",
    feature = "vp9_dxva",
    feature = "av1_dxva",
    feature = "h264_nvenc"
))]
mod tests;

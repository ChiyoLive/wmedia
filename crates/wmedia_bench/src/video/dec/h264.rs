//! Drives the H.264 decoders with raw Annex B streams.
use super::{Backend, Codec, Command, Feature, Splitter};
use crate::Result;
use std::{
    io::{self, Write},
    path::Path,
};
use wmedia_core::{Bytes, Codec as _, CodecParameters, Frame, Yuv420p};
use wmedia_h264::{ANNEX_B, AccessUnits, H264};
use wmedia_h264_dec::{Error, H264Decoder, H264DecoderConfig};

/// Run a command.
pub fn run(command: Command) -> Result<()> {
    #[cfg(all(windows, target_pointer_width = "64"))]
    use wmedia_hw::d3d::Interface;
    match command.backend() {
        Backend::Software => super::run(Software, command),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::D3d12 => super::run(gpu::hardware(Interface::D3d12)?, command),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::D3d11 => super::run(gpu::hardware(Interface::D3d11)?, command),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::Mf => super::run(mf::Windows, command),
    }
}

/// Access units of a file.
pub(crate) type Units = super::Units<AccessUnits>;

impl Splitter for AccessUnits {
    fn push(&mut self, data: &[u8], output: impl FnMut(Bytes)) {
        self.push(data, output);
    }

    fn finish(&mut self, output: impl FnMut(Bytes)) {
        self.finish(output);
    }
}

/// How raw streams arrive.
fn annex_b() -> CodecParameters {
    CodecParameters {
        codec: H264::ID,
        framing: ANNEX_B,
        init_data: Bytes::new(),
    }
}

struct Software;

impl Codec for Software {
    type Error = Error;
    type Decoder = H264Decoder;
    type Packets = Units;

    fn parameters() -> CodecParameters {
        annex_b()
    }

    fn open(&self, threads: usize) -> Result<H264Decoder> {
        let mut config = H264DecoderConfig::default();
        config.threads = super::threads(threads)?;
        Ok(H264Decoder::new(config))
    }

    fn packets(path: &Path) -> io::Result<Units> {
        Units::open(path)
    }

    fn unsupported(error: &Error) -> Option<Feature> {
        match error {
            Error::Unsupported(feature) => Some(feature.to_string()),
            _ => None,
        }
    }

    fn write(&mut self, frame: &Frame<Yuv420p>, output: &mut impl Write) -> Result<()> {
        Ok(super::write(frame, output)?)
    }
}

#[cfg(all(windows, target_pointer_width = "64"))]
mod mf {
    use super::{
        Codec, CodecParameters, Feature, Frame, Path, Result, Units, Write, Yuv420p, annex_b, io,
    };
    use wmedia_hw::mf::{CodecKind, Error, H264Decoder, H264DecoderConfig, probe};

    /// The decoder of Windows with its low delay.
    pub(super) struct Windows;

    impl Codec for Windows {
        type Error = Error;
        type Decoder = H264Decoder;
        type Packets = Units;

        fn parameters() -> CodecParameters {
            annex_b()
        }

        fn open(&self, threads: usize) -> Result<H264Decoder> {
            if threads > 0 {
                return Err("Windows chooses the threads itself".into());
            }
            let codecs = probe()?;
            let codec = codecs
                .iter()
                .find(|c| c.kind == CodecKind::H264Decoder)
                .ok_or("Windows has no H.264 decoder")?;
            Ok(H264Decoder::new(codec, H264DecoderConfig::default())?)
        }

        fn packets(path: &Path) -> io::Result<Units> {
            Units::open(path)
        }

        fn unsupported(error: &Error) -> Option<Feature> {
            match error {
                Error::Stream(feature) => Some(feature.to_string()),
                Error::Unsupported { setting } => Some((*setting).into()),
                _ => None,
            }
        }

        fn write(&mut self, frame: &Frame<Yuv420p>, output: &mut impl Write) -> Result<()> {
            Ok(super::super::write(frame, output)?)
        }
    }
}

#[cfg(all(windows, target_pointer_width = "64"))]
mod gpu {
    use super::{CodecParameters, Path, Result, Units, annex_b, io};
    use crate::video::dec::gpu::{Hardware, Kind};
    use wmedia_h264::H264;
    use wmedia_hw::{
        d3d::{Device, Interface},
        dxva::{DecoderConfig, Gpu, H264Decoder},
    };

    pub(super) fn hardware(interface: Interface) -> Result<Hardware<H264>> {
        Hardware::new(interface)
    }

    impl Kind for H264 {
        type Decoder = H264Decoder;
        type Packets = Units;

        fn supports(gpu: &Gpu) -> bool {
            gpu.h264.is_ok()
        }

        fn parameters() -> CodecParameters {
            annex_b()
        }

        fn open(device: Device, config: DecoderConfig) -> Result<H264Decoder> {
            Ok(H264Decoder::new(device, config)?)
        }

        fn packets(path: &Path) -> io::Result<Units> {
            Units::open(path)
        }
    }
}

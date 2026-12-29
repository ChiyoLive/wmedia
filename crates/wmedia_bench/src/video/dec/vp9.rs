//! Drives the VP9 decoders with IVF files.
use super::{Backend, Codec, Command, Feature, Picture, ivf::Ivf};
use crate::Result;
use std::{
    io::{self, Write},
    path::Path,
};
use wmedia_core::{AnyFrame, Bytes, Codec as _, CodecParameters, Timestamp};
use wmedia_vp9::{FRAMES, Vp9};
use wmedia_vpx_dec::{Error, Vp9Decoder, Vp9DecoderConfig};

/// Run a command.
pub fn run(command: Command) -> Result<()> {
    #[cfg(all(windows, target_pointer_width = "64"))]
    use wmedia_hw::d3d::Interface;
    match command.backend() {
        Backend::Software => super::run(Software::default(), command),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::D3d12 => super::run(gpu::hardware(Interface::D3d12)?, command),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::D3d11 => super::run(gpu::hardware(Interface::D3d11)?, command),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::Mf => Err(super::ONLY_H264.into()),
    }
}

#[derive(Default)]
struct Software {
    row: Vec<u8>,
}

impl Codec for Software {
    type Error = Error;
    type Decoder = Vp9Decoder;
    type Packets = Ivf;

    fn parameters() -> CodecParameters {
        CodecParameters {
            codec: Vp9::ID,
            framing: FRAMES,
            init_data: Bytes::new(),
        }
    }

    fn open(&self, threads: usize) -> Result<Vp9Decoder> {
        let mut config = Vp9DecoderConfig::default();
        config.threads = super::threads(threads)?;
        Ok(Vp9Decoder::new(config))
    }

    fn packets(path: &Path) -> io::Result<Ivf> {
        Ivf::open(path)
    }

    fn unsupported(error: &Error) -> Option<Feature> {
        match error {
            Error::Vp9(wmedia_vp9::Error::Unsupported(feature)) => Some(feature.to_string()),
            _ => None,
        }
    }

    fn write(&mut self, frame: &AnyFrame, output: &mut impl Write) -> Result<()> {
        let planes = super::planes(Picture::size(frame));
        if frame.format() == wmedia_core::PixelFormat::Yuv420p {
            for (i, [w, h]) in planes.into_iter().enumerate() {
                let plane = frame.plane(i).ok_or("not YUV420P")?;
                for row in plane.data.chunks(plane.stride).take(h) {
                    output.write_all(&row[..w])?;
                }
            }
            return Ok(());
        }
        // FFmpeg has 10 bits at the lower end of 16, P010 at the upper one.
        for (i, [w, h]) in planes.into_iter().enumerate() {
            let (index, first, step) = [(0, 0, 1), (1, 0, 2), (1, 1, 2)][i];
            let plane = frame.plane(index).ok_or("not P010")?;
            for row in plane.data.chunks(plane.stride).take(h) {
                let samples = row.as_chunks::<2>().0.iter();
                let samples = samples.skip(first).step_by(step).take(w);
                self.row.clear();
                self.row
                    .extend(samples.flat_map(|v| (u16::from_le_bytes(*v) >> 6).to_le_bytes()));
                output.write_all(&self.row)?;
            }
        }
        Ok(())
    }
}

impl Picture for AnyFrame {
    fn pts(&self) -> Option<Timestamp> {
        self.pts
    }

    fn damaged(&self) -> bool {
        self.damaged
    }

    fn size(&self) -> [usize; 2] {
        let size = AnyFrame::size(self);
        [size.width, size.height].map(|v| v.get() as usize)
    }
}

#[cfg(all(windows, target_pointer_width = "64"))]
mod gpu {
    use crate::{
        Result,
        video::dec::{
            gpu::{Hardware, Kind},
            ivf::Ivf,
        },
    };
    use std::{io, path::Path};
    use wmedia_core::{Bytes, Codec as _, CodecParameters};
    use wmedia_hw::{
        d3d::{Device, Interface},
        dxva::{DecoderConfig, Gpu, Vp9Decoder},
    };
    use wmedia_vp9::{FRAMES, Vp9};

    pub(super) fn hardware(interface: Interface) -> Result<Hardware<Vp9>> {
        Hardware::new(interface)
    }

    impl Kind for Vp9 {
        type Decoder = Vp9Decoder;
        type Packets = Ivf;

        // A GPU that decodes 10 bits also decodes 8.
        fn supports(gpu: &Gpu) -> bool {
            gpu.vp9_ten_bit.is_ok()
        }

        fn parameters() -> CodecParameters {
            CodecParameters {
                codec: Vp9::ID,
                framing: FRAMES,
                init_data: Bytes::new(),
            }
        }

        fn open(device: Device, config: DecoderConfig) -> Result<Vp9Decoder> {
            Ok(Vp9Decoder::new(device, config)?)
        }

        fn packets(path: &Path) -> io::Result<Ivf> {
            Ivf::open(path)
        }
    }
}

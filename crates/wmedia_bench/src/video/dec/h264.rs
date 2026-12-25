//! Drives the H.264 decoders with raw Annex B streams.
use super::{Backend, Codec, Command, Feature};
use crate::Result;
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Write},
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
        Backend::D3d12 => super::run(gpu::Hardware::new(Interface::D3d12)?, command),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::D3d11 => super::run(gpu::Hardware::new(Interface::D3d11)?, command),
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
pub(in crate::video) mod gpu {
    use super::{Codec, CodecParameters, Feature, Path, Result, Units, Write, annex_b, io};
    use crate::video::dec::Picture;
    use wmedia_core::Timestamp;
    use wmedia_hw::{
        d3d::{Device, Download, Frame, Interface},
        dxva::{self, Error, H264Decoder, H264DecoderConfig},
    };

    pub(in crate::video) struct Hardware {
        device: Device,
        /// Pictures that the caller can hold at once.
        pub(in crate::video) frames: u8,
        download: Download,
        chroma: Vec<u8>,
    }

    impl Hardware {
        pub(super) fn new(interface: Interface) -> Result<Self> {
            let gpus = dxva::probe()?;
            let gpu = gpus
                .iter()
                .find(|gpu| gpu.interface == interface && gpu.h264.is_ok())
                .ok_or("no GPU decodes H.264 through this interface")?;
            Self::on(Device::on_adapter(gpu.adapter.luid, interface)?)
        }

        pub(in crate::video) fn on(device: Device) -> Result<Self> {
            Ok(Self {
                download: Download::new(&device)?,
                device,
                frames: H264DecoderConfig::default().frames,
                chroma: Vec::new(),
            })
        }
    }

    impl Picture for Frame {
        fn pts(&self) -> Option<Timestamp> {
            self.pts
        }

        fn damaged(&self) -> bool {
            self.damaged
        }

        fn size(&self) -> [usize; 2] {
            let size = Frame::size(self);
            [size.width, size.height].map(|v| v.get() as usize)
        }
    }

    impl Codec for Hardware {
        type Error = Error;
        type Decoder = H264Decoder;
        type Packets = Units;

        fn parameters() -> CodecParameters {
            annex_b()
        }

        fn open(&self, threads: usize) -> Result<H264Decoder> {
            if threads > 0 {
                return Err("a GPU decodes without threads".into());
            }
            let mut config = H264DecoderConfig::default();
            config.frames = self.frames;
            Ok(H264Decoder::new(self.device.clone(), config)?)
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

        fn download(&mut self, frame: &Frame) -> Result<()> {
            self.download.frame(frame)?;
            Ok(())
        }

        fn write(&mut self, frame: &Frame, output: &mut impl Write) -> Result<()> {
            let frame = self.download.frame(frame)?;
            let plane = |i| frame.plane(i).ok_or("not NV12");
            // The copy has no padding.
            output.write_all(plane(0)?.data)?;
            let chroma = plane(1)?.data;
            for first in 0..2 {
                self.chroma.clear();
                self.chroma.extend(chroma.iter().skip(first).step_by(2));
                output.write_all(&self.chroma)?;
            }
            Ok(())
        }
    }
}

/// Access units, read as they are needed. The file never is in memory as a
/// whole, which would hide what the decoder uses.
pub(crate) struct Units {
    input: Option<File>,
    splitter: AccessUnits,
    ready: VecDeque<Bytes>,
    buffer: Vec<u8>,
}

impl Units {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            input: Some(File::open(path)?),
            splitter: AccessUnits::default(),
            ready: VecDeque::new(),
            buffer: vec![0; 64 << 10],
        })
    }
}

impl Iterator for Units {
    type Item = io::Result<Bytes>;

    fn next(&mut self) -> Option<Self::Item> {
        while self.ready.is_empty() {
            let input = self.input.as_mut()?;
            let ready = &mut self.ready;
            match input.read(&mut self.buffer) {
                Ok(0) => {
                    self.splitter.finish(|unit| ready.push_back(unit));
                    self.input = None;
                }
                Ok(n) => self
                    .splitter
                    .push(&self.buffer[..n], |unit| ready.push_back(unit)),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Some(Err(e)),
            }
        }
        self.ready.pop_front().map(Ok)
    }
}

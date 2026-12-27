//! Drives the VP8 decoder with IVF files.
use super::{Backend, Codec, Command, Feature, ivf::Ivf};
use crate::Result;
use std::{
    io::{self, Write},
    path::Path,
};
use wmedia_core::{Bytes, Codec as _, CodecParameters, Frame, Yuv420p};
use wmedia_vpx_dec::{Error, VP8_FRAME, Vp8, Vp8Decoder, Vp8DecoderConfig};

/// Run a command.
pub fn run(command: Command) -> Result<()> {
    match command.backend() {
        Backend::Software => super::run(Software, command),
        #[cfg(all(windows, target_pointer_width = "64"))]
        _ => Err("only the software decoder decodes VP8".into()),
    }
}

struct Software;

impl Codec for Software {
    type Error = Error;
    type Decoder = Vp8Decoder;
    type Packets = Ivf;

    fn parameters() -> CodecParameters {
        CodecParameters {
            codec: Vp8::ID,
            framing: VP8_FRAME,
            init_data: Bytes::new(),
        }
    }

    fn open(&self, threads: usize) -> Result<Vp8Decoder> {
        let mut config = Vp8DecoderConfig::default();
        config.threads = super::threads(threads)?;
        Ok(Vp8Decoder::new(config))
    }

    fn packets(path: &Path) -> io::Result<Ivf> {
        Ivf::open(path)
    }

    fn unsupported(_: &Error) -> Option<Feature> {
        None
    }

    fn write(&mut self, frame: &Frame<Yuv420p>, output: &mut impl Write) -> Result<()> {
        Ok(super::write(frame, output)?)
    }
}

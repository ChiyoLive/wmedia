//! Drives the H.264 decoder with raw Annex B streams.
use super::{Codec, Feature};
use crate::Result;
use std::{
    collections::VecDeque,
    ffi::OsString,
    fs::File,
    io::{self, Read},
    path::Path,
};
use wmedia_core::{Bytes, Codec as _, CodecParameters};
use wmedia_h264::{ANNEX_B, AccessUnits, H264};
use wmedia_h264_dec::{Error, H264Decoder, H264DecoderConfig};

/// Run a command of the [parent module](super) with the arguments after it.
pub fn run(args: impl IntoIterator<Item = OsString>) -> Result<()> {
    super::run::<Software>(args)
}

struct Software;

impl Codec for Software {
    type Error = Error;
    type Decoder = H264Decoder;
    type Packets = Units;

    fn parameters() -> CodecParameters {
        CodecParameters {
            codec: H264::ID,
            framing: ANNEX_B,
            init_data: Bytes::new(),
        }
    }

    fn open(threads: usize) -> Result<H264Decoder> {
        let mut config = H264DecoderConfig::default();
        config.threads = super::threads(threads)?;
        Ok(H264Decoder::new(config))
    }

    fn packets(path: &Path) -> io::Result<Units> {
        Ok(Units {
            input: Some(File::open(path)?),
            splitter: AccessUnits::default(),
            ready: VecDeque::new(),
            buffer: vec![0; 64 << 10],
        })
    }

    fn unsupported(error: &Error) -> Option<Feature> {
        match error {
            Error::Unsupported(feature) => Some(feature.to_string()),
            _ => None,
        }
    }
}

/// Access units, read as they are needed. The file never is in memory as a
/// whole, which would hide what the decoder uses.
struct Units {
    input: Option<File>,
    splitter: AccessUnits,
    ready: VecDeque<Bytes>,
    buffer: Vec<u8>,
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

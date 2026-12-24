#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]

mod cabac;
mod cavlc;
mod deblock;
mod decoder;
mod growing;
mod job;
mod macroblock;
mod motion;
mod picture;
mod reconstruct;
mod slice;

use decoder::{Pipeline, Unit};
use job::Runner;
use std::{fmt, sync::Arc};
use wmedia_core::{
    Codec, Decoder, Frame, Output, Packet, Session, StreamDesc, SubmitError, Threads, Timestamp,
    Video, Yuv420p,
};
use wmedia_h264::{ANNEX_B, H264, LENGTH_PREFIXED, avc::AvcRecord, nal};

pub use wmedia_h264::Feature;

/// Why the decoder cannot do what was asked.
///
/// Lost and damaged data is not an error. It leaves frames with
/// [damaged](Frame::damaged) set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The stream uses a part of the standard that this decoder lacks.
    Unsupported(Feature),
    /// The stream should start here, but its parameter sets are not known.
    MissingParameterSet,
    /// The initialization data or a parameter set is not valid.
    InvalidConfiguration,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(feature) => write!(f, "cannot decode {feature}"),
            Self::MissingParameterSet => f.write_str("parameter sets of the stream are missing"),
            Self::InvalidConfiguration => f.write_str("invalid parameter sets"),
        }
    }
}

impl std::error::Error for Error {}

impl From<wmedia_h264::Error> for Error {
    fn from(error: wmedia_h264::Error) -> Self {
        match error {
            wmedia_h264::Error::Unsupported(feature) => Self::Unsupported(feature),
            wmedia_h264::Error::MissingParameterSet => Self::MissingParameterSet,
            _ => Self::InvalidConfiguration,
        }
    }
}

/// Settings of an [H264Decoder].
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct H264DecoderConfig {
    /// Without a pool every picture is decoded on the calling thread. With
    /// one, up to `pictures` are decoded at once, by default one for each
    /// thread and at most 16. Zero decodes them one after the other on the
    /// calling thread.
    pub threads: Threads,
}

/// Software decoder for progressive H.264 with 8 bits per sample and 4:2:0
/// chroma.
///
/// Each packet holds one access unit, in the framing that its stream
/// description names. A picture is available as soon as no later one can come
/// before it in display order. With a thread pool it can come up to
/// `threads.pictures` packets later.
pub struct H264Decoder {
    stream: Option<Arc<StreamDesc<Video>>>,
    // Bytes per length field, or none for start codes.
    length_size: Option<usize>,
    pipeline: Pipeline,
    finished: bool,
}

impl Default for H264Decoder {
    fn default() -> Self {
        Self::new(H264DecoderConfig::default())
    }
}

impl H264Decoder {
    /// Create a decoder. It learns everything else from the packets.
    pub fn new(config: H264DecoderConfig) -> Self {
        let workers = config.threads.workers();
        let depth = match config.threads.pictures {
            _ if workers == 0 => 0,
            Some(pictures) => pictures.into(),
            None => workers.min(16),
        };
        let runner = Runner {
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            pool: config.threads.pool.filter(|_| depth > 0),
        };
        Self {
            stream: None,
            length_size: None,
            pipeline: Pipeline::new(runner, depth),
            finished: false,
        }
    }

    fn configure(&mut self, stream: &Arc<StreamDesc<Video>>) -> Result<(), Error> {
        let same = |old: &Arc<_>| Arc::ptr_eq(old, stream) || old == stream;
        if self.stream.as_ref().is_some_and(same) {
            return Ok(());
        }
        let data = &stream.codec.init_data;
        if stream.codec.framing == LENGTH_PREFIXED {
            let record = AvcRecord::read(data)?;
            for unit in &record.units {
                self.pipeline.insert_set(unit)?;
            }
            self.length_size = Some(record.length_size);
        } else {
            for unit in nal::annex_b_units(data) {
                self.pipeline.insert_set(unit)?;
            }
            self.length_size = None;
        }
        self.stream = Some(stream.clone());
        Ok(())
    }

    fn decode(&mut self, packet: &Packet<Video>) -> Result<(), Error> {
        self.configure(&packet.stream)?;
        let mut unit = Unit {
            pts: packet.timing.pts.map(|ticks| Timestamp {
                ticks,
                time_base: packet.stream.time_base,
            }),
            random_access: packet.flags.random_access,
        };
        let pipeline = &mut self.pipeline;
        let mut decode = |data: &[u8]| pipeline.unit(data, &mut unit);
        match self.length_size {
            Some(size) => nal::length_prefixed_units(&packet.data, size).try_for_each(&mut decode),
            None => nal::annex_b_units(&packet.data).try_for_each(&mut decode),
        }?;
        // Nothing else belongs to this picture, so it need not wait.
        pipeline.end_picture();
        Ok(())
    }
}

impl Session for H264Decoder {
    type Error = Error;
    fn finish(&mut self) -> Result<(), Error> {
        if !self.finished {
            self.pipeline.flush();
            self.finished = true;
        }
        Ok(())
    }
    fn reset(&mut self) -> Result<(), Error> {
        self.pipeline.reset();
        self.finished = false;
        Ok(())
    }
}

impl Decoder for H264Decoder {
    type Media = Video;
    type Frame = Frame<Yuv420p>;
    /// Decode one access unit. Returns [Full](SubmitError::Full) while more
    /// frames wait to be received than pictures are decoded at once.
    fn send(&mut self, packet: Packet<Video>) -> Result<(), SubmitError<Packet<Video>, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(packet));
        }
        if self.pipeline.full() {
            return Err(SubmitError::Full(packet));
        }
        let codec = &packet.stream.codec;
        if codec.codec != H264::ID || ![ANNEX_B, LENGTH_PREFIXED].contains(&codec.framing) {
            return Err(SubmitError::Unsupported(packet));
        }
        match self.decode(&packet) {
            Ok(()) => Ok(()),
            Err(error) => Err(SubmitError::Failed(packet, error)),
        }
    }
    fn receive(&mut self) -> Result<Output<Frame<Yuv420p>>, Error> {
        while let Some(picture) = self.pipeline.receive(self.finished) {
            if let Some(frame) = picture.frame() {
                return Ok(Output::Ready(frame));
            }
        }
        Ok(if self.finished {
            Output::End
        } else {
            Output::NeedInput
        })
    }
}

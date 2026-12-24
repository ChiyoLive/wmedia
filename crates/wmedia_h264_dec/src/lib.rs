#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod cabac;
mod cavlc;
mod deblock;
mod decoder;
mod macroblock;
mod motion;
mod picture;
mod reconstruct;
mod slice;

use decoder::{Pipeline, Unit};
use picture::Picture;
use std::{collections::VecDeque, fmt, sync::Arc};
use wmedia_core::{
    Codec, Decoder, Frame, Output, Packet, Session, StreamDesc, SubmitError, Timestamp, Video,
    Yuv420p,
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

/// Software decoder for progressive H.264 with 8 bits per sample and 4:2:0
/// chroma.
///
/// Each packet holds one access unit, in the framing that its stream
/// description names. A picture is available as soon as no later one can come
/// before it in display order.
pub struct H264Decoder {
    stream: Option<Arc<StreamDesc<Video>>>,
    // Bytes per length field, or none for start codes.
    length_size: Option<usize>,
    pipeline: Pipeline,
    ready: VecDeque<Arc<Picture>>,
    finished: bool,
}

impl Default for H264Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl H264Decoder {
    /// Create a decoder. It learns everything else from the packets.
    pub fn new() -> Self {
        Self {
            stream: None,
            length_size: None,
            pipeline: Pipeline::new(),
            ready: VecDeque::new(),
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
        let Self {
            pipeline, ready, ..
        } = self;
        let mut output = |picture| ready.push_back(picture);
        let mut decode = |data: &[u8]| pipeline.unit(data, &mut unit, &mut output);
        match self.length_size {
            Some(size) => nal::length_prefixed_units(&packet.data, size).try_for_each(&mut decode),
            None => nal::annex_b_units(&packet.data).try_for_each(&mut decode),
        }?;
        // Nothing else belongs to this picture, so it need not wait.
        pipeline.end_picture(&mut output);
        Ok(())
    }
}

impl Session for H264Decoder {
    type Error = Error;
    fn finish(&mut self) -> Result<(), Error> {
        if !self.finished {
            let ready = &mut self.ready;
            self.pipeline.flush(&mut |picture| ready.push_back(picture));
            self.finished = true;
        }
        Ok(())
    }
    fn reset(&mut self) -> Result<(), Error> {
        self.pipeline.reset();
        self.ready.clear();
        self.finished = false;
        Ok(())
    }
}

impl Decoder for H264Decoder {
    type Media = Video;
    type Frame = Frame<Yuv420p>;
    /// Decode one access unit. Returns [Full](SubmitError::Full) while frames
    /// wait to be received.
    fn send(&mut self, packet: Packet<Video>) -> Result<(), SubmitError<Packet<Video>, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(packet));
        }
        if !self.ready.is_empty() {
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
        while let Some(picture) = self.ready.pop_front() {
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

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

use decoder::Software;
use job::Runner;
use picture::Picture;
use std::{fmt, sync::Arc, task::Waker, time::Duration};
use wmedia_core::{Decoder, Frame, Output, Packet, Session, SubmitError, Threads, Video, Yuv420p};
use wmedia_h264::decode::Pipeline;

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
    /// one, `pictures` limits the number of pictures in progress. The default
    /// is one per worker and one extra per four workers, up to 16 pictures.
    /// Zero decodes them one after the other on the calling thread.
    pub threads: Threads,
}

/// Software decoder for progressive H.264 with 8 bits per sample and 4:2:0
/// chroma.
///
/// Each packet holds one access unit, in the framing that its stream
/// description names. A picture is available as soon as it is decoded and no
/// later one can come before it in display order. With a thread pool no call
/// blocks. [receive](Decoder::receive) returns [Pending](Output::Pending)
/// while threads work on the next picture. Then send more packets, call
/// [wait](Session::wait) or let the waker tell about progress.
pub struct H264Decoder {
    pipeline: Pipeline<Software>,
}

impl Default for H264Decoder {
    fn default() -> Self {
        Self::new(H264DecoderConfig::default())
    }
}

// Some pictures wait for rows of a reference. Let one more job per
// four workers make progress then, within the usual memory bound.
fn picture_depth(workers: usize, limit: Option<u8>) -> usize {
    match limit {
        _ if workers == 0 => 0,
        Some(n) => usize::from(n),
        None => (workers + workers / 4).min(16),
    }
}

#[test]
fn only_the_automatic_picture_limit_adds_spare_work() {
    assert_eq!(picture_depth(0, Some(3)), 0);
    assert_eq!(picture_depth(8, Some(0)), 0);
    assert_eq!(picture_depth(8, Some(8)), 8);
    assert_eq!(picture_depth(8, Some(17)), 17);
    assert_eq!(
        [1, 3, 4, 8, 12, 16, 64].map(|n| picture_depth(n, None)),
        [1, 3, 5, 10, 15, 16, 16]
    );
}

impl H264Decoder {
    /// Create a decoder. It learns everything else from the packets.
    pub fn new(config: H264DecoderConfig) -> Self {
        let workers = config.threads.workers();
        let depth = picture_depth(workers, config.threads.pictures);
        let runner = Runner {
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            pool: config.threads.pool.filter(|_| depth > 0),
            listener: Arc::default(),
        };
        Self {
            pipeline: Pipeline::new(Software::new(runner), depth),
        }
    }
}

impl Session for H264Decoder {
    type Error = Error;
    fn finish(&mut self) -> Result<(), Error> {
        self.pipeline.finish()
    }
    fn reset(&mut self) -> Result<(), Error> {
        self.pipeline.reset();
        Ok(())
    }
    fn set_waker(&mut self, waker: &Waker) {
        self.pipeline.backend().runner.listener.set(waker);
    }
    /// A thread of the decoder's own pool has to use this instead of a waker,
    /// because it helps with the work meanwhile.
    fn wait(&self, limit: Duration) -> bool {
        self.pipeline.wait(limit)
    }
}

impl Decoder for H264Decoder {
    type Media = Video;
    type Frame = Frame<Yuv420p>;
    /// Decode one access unit. Returns [Full](SubmitError::Full) while
    /// threads work on as many pictures as allowed, or more frames than that
    /// wait to be received.
    fn send(&mut self, packet: Packet<Video>) -> Result<(), SubmitError<Packet<Video>, Error>> {
        self.pipeline.send(packet)
    }
    fn receive(&mut self) -> Result<Output<Frame<Yuv420p>>, Error> {
        loop {
            return Ok(match self.pipeline.receive()? {
                Output::Ready(decoded) => match Picture::frame(decoded) {
                    Some(frame) => Output::Ready(frame),
                    None => continue,
                },
                Output::NeedInput => Output::NeedInput,
                Output::Pending => Output::Pending,
                Output::End => Output::End,
            });
        }
    }
}

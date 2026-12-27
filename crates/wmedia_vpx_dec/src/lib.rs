#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]

mod alpha;
mod bits;
mod growing;
mod job;
mod picture;
mod vp8;
mod vp9;

use job::Runner;
use std::{fmt, sync::Arc, task::Waker, time::Duration};
use wmedia_core::{
    AnyFrame, Decoder, Frame, Output, Packet, Session, SubmitError, Threads, Video, Yuv420p,
};

pub use alpha::AlphaDecoder;
pub use vp8::{VP8_FRAME, Vp8};

/// Why the decoder cannot do what was asked.
///
/// Lost and damaged data is not an error. It leaves frames with
/// [damaged](Frame::damaged) set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The data is not a picture.
    InvalidData,
    /// Transparent pictures are only supported with 8 bits.
    AlphaDepth,
    /// The VP9 stream uses something that is not supported.
    Vp9(wmedia_vp9::Error),
}

impl From<wmedia_vp9::Error> for Error {
    fn from(error: wmedia_vp9::Error) -> Self {
        Self::Vp9(error)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidData => f.write_str("the data is not a picture"),
            Self::AlphaDepth => f.write_str("unsupported: transparency with 10 bits"),
            Self::Vp9(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

/// Settings of a [Vp8Decoder].
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Vp8DecoderConfig {
    /// Without a pool every picture is decoded on the calling thread. With
    /// one, `pictures` limits the number of pictures in progress. The default
    /// is one per worker and one extra per four workers, up to 16 pictures.
    /// Zero decodes them one after the other on the calling thread.
    pub threads: Threads,
}

// Some pictures wait for rows of a reference. Let one more job per four
// workers make progress then, within the usual memory bound.
fn picture_depth(workers: usize, limit: Option<u8>) -> usize {
    match limit {
        _ if workers == 0 => 0,
        Some(n) => usize::from(n),
        None => (workers + workers / 4).min(16),
    }
}

fn runner(threads: Threads) -> (Runner, usize) {
    let depth = picture_depth(threads.workers(), threads.pictures);
    let runner = Runner {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        pool: threads.pool.filter(|_| depth > 0),
        listener: Arc::default(),
    };
    (runner, depth)
}

/// Software decoder for VP8.
///
/// Each packet holds one picture. With a thread pool no call blocks.
/// [receive](Decoder::receive) returns [Pending](Output::Pending) while
/// threads work on the next picture. Then send more packets, call
/// [wait](Session::wait) or let the waker tell about progress.
pub struct Vp8Decoder {
    pipeline: vp8::Pipeline,
}

impl Default for Vp8Decoder {
    fn default() -> Self {
        Self::new(Vp8DecoderConfig::default())
    }
}

impl Vp8Decoder {
    /// Create a decoder. It learns everything else from the packets.
    pub fn new(config: Vp8DecoderConfig) -> Self {
        let (runner, depth) = runner(config.threads);
        Self {
            pipeline: vp8::Pipeline::new(runner, depth),
        }
    }
}

impl Session for Vp8Decoder {
    type Error = Error;
    fn finish(&mut self) -> Result<(), Error> {
        self.pipeline.finish();
        Ok(())
    }
    fn reset(&mut self) -> Result<(), Error> {
        self.pipeline.reset();
        Ok(())
    }
    fn set_waker(&mut self, waker: &Waker) {
        self.pipeline.runner().listener.set(waker);
    }
    /// A thread of the decoder's own pool has to use this instead of a waker,
    /// because it helps with the work meanwhile.
    fn wait(&self, limit: Duration) -> bool {
        self.pipeline.wait(limit)
    }
}

impl Decoder for Vp8Decoder {
    type Media = Video;
    type Frame = Frame<Yuv420p>;
    /// Decode one picture. Returns [Full](SubmitError::Full) while threads
    /// work on as many pictures as allowed, or more frames than that wait to
    /// be received.
    fn send(&mut self, packet: Packet<Video>) -> Result<(), SubmitError<Packet<Video>, Error>> {
        self.pipeline.send(packet)
    }
    fn receive(&mut self) -> Result<Output<Frame<Yuv420p>>, Error> {
        Ok(self.pipeline.receive())
    }
}

/// Settings of a [Vp9Decoder].
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Vp9DecoderConfig {
    /// As in [Vp8DecoderConfig::threads].
    pub threads: Threads,
}

/// Software decoder for VP9 with 4:2:0 chroma and 8 or 10 bits.
///
/// Its input is that of [wmedia_vp9::Vp9]. Frames with 8 bits are
/// [Yuv420p] without a copy, and those with 10 bits are
/// [P010](wmedia_core::PixelFormat::P010). The size can change between frames.
/// The calls behave as those of [Vp8Decoder].
pub struct Vp9Decoder {
    pipeline: vp9::Pipeline,
}

impl Default for Vp9Decoder {
    fn default() -> Self {
        Self::new(Vp9DecoderConfig::default())
    }
}

impl Vp9Decoder {
    /// Create a decoder. It learns everything else from the packets.
    pub fn new(config: Vp9DecoderConfig) -> Self {
        let (runner, depth) = runner(config.threads);
        Self {
            pipeline: vp9::Pipeline::new(vp9::Software::new(runner), depth),
        }
    }
}

impl Session for Vp9Decoder {
    type Error = Error;
    fn finish(&mut self) -> Result<(), Error> {
        self.pipeline.finish()
    }
    fn reset(&mut self) -> Result<(), Error> {
        self.pipeline.reset();
        Ok(())
    }
    fn set_waker(&mut self, waker: &Waker) {
        self.pipeline.backend().runner().listener.set(waker);
    }
    /// A thread of the decoder's own pool has to use this instead of a waker,
    /// because it helps with the work meanwhile.
    fn wait(&self, limit: Duration) -> bool {
        self.pipeline.wait(limit)
    }
}

impl Decoder for Vp9Decoder {
    type Media = Video;
    type Frame = AnyFrame;
    /// Decode one packet. Returns [Full](SubmitError::Full) while threads work
    /// on as many pictures as allowed, or more frames than that wait to be
    /// received.
    fn send(&mut self, packet: Packet<Video>) -> Result<(), SubmitError<Packet<Video>, Error>> {
        self.pipeline.send(packet)
    }
    fn receive(&mut self) -> Result<Output<AnyFrame>, Error> {
        loop {
            return Ok(match self.pipeline.receive()? {
                Output::Ready(decoded) => match vp9::frame(decoded) {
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

//! The public decoder for VP9.
use super::{Pipeline, Software, frame};
use crate::{Error, job::runner};
use std::{task::Waker, time::Duration};
use wmedia_core::{AnyFrame, Decoder, Output, Packet, Session, SubmitError, Threads, Video};

/// Settings of a [Vp9Decoder].
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Vp9DecoderConfig {
    /// Without a pool every picture is decoded on the calling thread. With
    /// one, `pictures` limits the number of pictures in progress. The default
    /// is one per worker and one extra per four workers, up to 16 pictures.
    /// Zero decodes them one after the other on the calling thread.
    pub threads: Threads,
}

/// Software decoder for VP9 with 4:2:0 chroma and 8 or 10 bits.
///
/// Its input is that of [wmedia_vp9::Vp9]. Frames with 8 bits are
/// [Yuv420p](wmedia_core::Yuv420p) without a copy, and those with 10 bits are
/// [P010](wmedia_core::PixelFormat::P010). The size can change between frames.
///
/// With a thread pool no call blocks.
/// [receive](Decoder::receive) returns [Pending](Output::Pending) while
/// threads work on the next picture. Then send more packets, call
/// [wait](Session::wait) or let the waker tell about progress.
pub struct Vp9Decoder {
    pipeline: Pipeline,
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
            pipeline: Pipeline::new(Software::new(runner), depth),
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
                Output::Ready(decoded) => match frame(decoded) {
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

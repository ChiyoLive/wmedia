//! The public decoder for VP8.
use super::Pipeline;
use crate::{Error, job::runner};
use std::{task::Waker, time::Duration};
use wmedia_core::{Decoder, Frame, Output, Packet, Session, SubmitError, Threads, Video, Yuv420p};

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

/// Software decoder for VP8.
///
/// Each packet holds one picture. With a thread pool no call blocks.
/// [receive](Decoder::receive) returns [Pending](Output::Pending) while
/// threads work on the next picture. Then send more packets, call
/// [wait](Session::wait) or let the waker tell about progress.
pub struct Vp8Decoder {
    pipeline: Pipeline,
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
            pipeline: Pipeline::new(runner, depth),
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

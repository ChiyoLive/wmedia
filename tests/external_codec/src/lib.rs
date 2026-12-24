//! Independent downstream fixture. Uses synthetic packets, no real compression.
use std::{convert::Infallible, sync::Arc};
use wmedia_core::{
    Bytes, Codec, CodecId, Encoder, Frame, FramingId, Output, Packet, PacketFlags, PacketTiming,
    Rounding, Session, StreamDesc, SubmitError, TimeBase, Video, Yuv420p,
};

/// Example of a format unknown to wmedia_core.
pub struct Demo;

/// In this test format, initialization data is a single revision byte.
pub struct Config {
    /// Visible dimensions.
    pub size: Video,
    /// Configuration revision.
    pub revision: u8,
}

impl Codec for Demo {
    type Media = Video;
    type Config = Config;
    const ID: CodecId = CodecId("example.org/demo");
    fn describe(config: &Config) -> (Video, FramingId, Bytes) {
        (
            config.size,
            FramingId("example.org/demo/frame-v1"),
            Bytes::from(vec![config.revision]),
        )
    }
}

/// Single-slot test encoder.
pub struct DemoEncoder {
    stream: Arc<StreamDesc<Video>>,
    ready: Option<Packet<Video>>,
    finished: bool,
}

impl DemoEncoder {
    /// Create a new session.
    pub fn new(config: &Config, base: TimeBase) -> Self {
        Self {
            stream: StreamDesc::for_codec::<Demo>(config, base),
            ready: None,
            finished: false,
        }
    }

    /// Applies to future submissions only.
    pub fn configure(&mut self, config: &Config) {
        self.stream = StreamDesc::for_codec::<Demo>(config, self.stream.time_base);
    }
}

impl Session for DemoEncoder {
    type Error = Infallible;
    fn finish(&mut self) -> Result<(), Self::Error> {
        self.finished = true;
        Ok(())
    }
    fn reset(&mut self) -> Result<(), Self::Error> {
        self.ready = None;
        self.finished = false;
        Ok(())
    }
}

impl Encoder for DemoEncoder {
    type Input = Frame<Yuv420p>;
    type Media = Video;

    fn stream(&self) -> &Arc<StreamDesc<Video>> {
        &self.stream
    }

    fn send(&mut self, input: Self::Input) -> Result<(), SubmitError<Self::Input, Self::Error>> {
        if self.finished {
            return Err(SubmitError::Finished(input));
        }
        if self.ready.is_some() {
            return Err(SubmitError::Full(input));
        }
        if self.stream.media != input.view().size() {
            return Err(SubmitError::Unsupported(input));
        }
        let pts = match input.pts {
            Some(t) => match t.rescale(self.stream.time_base, Rounding::Nearest) {
                Some(t) => Some(t.ticks),
                None => return Err(SubmitError::Unsupported(input)),
            },
            None => None,
        };
        self.ready = Some(Packet {
            stream: self.stream.clone(),
            data: Bytes::from_static(b"sample"),
            timing: PacketTiming {
                pts,
                ..Default::default()
            },
            flags: PacketFlags {
                random_access: true,
            },
        });
        Ok(())
    }

    fn receive(&mut self) -> Result<Output<Packet<Video>>, Self::Error> {
        Ok(match self.ready.take() {
            Some(packet) => Output::Ready(packet),
            None if self.finished => Output::End,
            None => Output::NeedInput,
        })
    }
}

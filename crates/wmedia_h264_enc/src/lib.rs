#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod picture;
mod quant;

use picture::Picture;
use std::sync::Arc;
use wmedia_core::{
    Encoder, Frame, Output, Packet, PacketFlags, PacketTiming, Plane, Rounding, Session,
    StreamDesc, SubmitError, TimeBase, Video, Yuv420p,
};
pub use wmedia_h264::Error;
use wmedia_h264::{H264, ParameterSets, bits::BitWriter, idr_header, nal};

/// One constant-QP IDR picture per YUV420P input, with a single output slot.
pub struct IntraEncoder {
    stream: Arc<StreamDesc<Video>>,
    picture: Picture,
    qp: u8,
    id: u16,
    ready: Option<Packet<Video>>,
    reconstructed: bool,
    finished: bool,
}

impl IntraEncoder {
    /// Build a Constrained Baseline encoder. Supply nominal seconds per frame
    /// and packet seconds per tick separately. QP must be in 0..=51.
    pub fn new(
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
        qp: u8,
    ) -> Result<Self, Error> {
        if qp > 51 {
            return Err(Error::Range);
        }
        let sets = ParameterSets::baseline(size, interval)?;
        Ok(Self {
            stream: StreamDesc::for_codec::<H264>(&sets, time_base),
            picture: Picture::new(size, qp),
            qp,
            id: 0,
            ready: None,
            reconstructed: false,
            finished: false,
        })
    }

    /// Visible rows of the last successfully encoded frame, with padded strides.
    /// Valid until the next accepted submission or reset.
    pub fn reconstruction(&self) -> Option<[Plane<'_>; 3]> {
        self.reconstructed.then(|| self.picture.planes())
    }

    /// Effective stream configuration including SPS and PPS.
    pub fn stream(&self) -> &Arc<StreamDesc<Video>> {
        &self.stream
    }

    fn encode(&mut self, input: &Frame<Yuv420p>) -> Result<Packet<Video>, Error> {
        let pts = input
            .pts
            .map(|t| {
                t.rescale(self.stream.time_base, Rounding::Nearest)
                    .map(|t| t.ticks)
                    .ok_or(Error::Range)
            })
            .transpose()?;
        let mut slice = BitWriter::with_capacity(self.stream.media.width.get() as usize);
        idr_header(&mut slice, self.id, self.qp)?;
        self.reconstructed = false;
        self.picture.encode(&mut slice, input.view())?;
        let payload = slice.finish_rbsp();
        let init = &self.stream.codec.init_data;
        let mut data = Vec::with_capacity(init.len() + 5 + payload.len());
        data.extend_from_slice(init);
        nal::append_annex_b(&mut data, 0x65, &payload)?;
        self.reconstructed = true;
        self.id = self.id.wrapping_add(1);
        Ok(Packet {
            stream: self.stream.clone(),
            data: data.into(),
            timing: PacketTiming {
                pts,
                dts: pts,
                duration: None,
            },
            flags: PacketFlags {
                random_access: true,
            },
        })
    }
}

impl Session for IntraEncoder {
    type Error = Error;
    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        Ok(())
    }
    fn reset(&mut self) -> Result<(), Error> {
        self.ready = None;
        self.finished = false;
        self.id = 0;
        self.reconstructed = false;
        Ok(())
    }
}

impl Encoder for IntraEncoder {
    type Input = Frame<Yuv420p>;
    type Media = Video;
    fn send(&mut self, frame: Self::Input) -> Result<(), SubmitError<Self::Input, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(frame));
        }
        if self.ready.is_some() {
            return Err(SubmitError::Full(frame));
        }
        if frame.view().size() != self.stream.media {
            return Err(SubmitError::Unsupported(frame));
        }
        match self.encode(&frame) {
            Ok(packet) => {
                self.ready = Some(packet);
                Ok(())
            }
            Err(error) => Err(SubmitError::Failed(frame, error)),
        }
    }
    fn receive(&mut self) -> Result<Output<Packet<Video>>, Error> {
        Ok(match self.ready.take() {
            Some(packet) => Output::Ready(packet),
            None if self.finished => Output::End,
            None => Output::NeedInput,
        })
    }
}

#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod picture;
mod quant;
mod rate;
pub use rate::RateControl;

use picture::{Picture, Trial};
use std::sync::Arc;
use wmedia_core::{
    Encoder, Frame, Output, Packet, PacketFlags, PacketTiming, Plane, Rounding, Session,
    StreamDesc, SubmitError, TimeBase, Video, Yuv420p,
};
pub use wmedia_h264::Error;
use wmedia_h264::{H264, ParameterSets, Slice, bits::BitWriter, nal, progressive_header};

/// Backwards-compatible name for the P0 intra-only constructor.
pub type IntraEncoder = H264Encoder;

/// Entropy coding and corresponding profile.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entropy {
    /// Constrained Baseline.
    #[default]
    Cavlc,
    /// Main profile, P slices use cabac_init_idc zero.
    Cabac,
}

/// Optional coding tools. Defaults preserve the original live configuration.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodingTools {
    /// Slice entropy coding.
    pub entropy: Entropy,
    /// Refine the integer search at half- and quarter-luma resolution.
    pub subpixel: bool,
    /// Compare inter partitions and Intra4x4 with a rate-weighted SATD cost.
    pub mode_decision: bool,
    /// Redistribute slice QP by local luma variance (up to three QP steps).
    pub variance_aq: bool,
}

/// Zero-delay encoder with a single output slot and one short-term reference.
pub struct H264Encoder {
    stream: Arc<StreamDesc<Video>>,
    tools: CodingTools,
    picture: Picture,
    slice_buffer: Vec<u8>,
    reference: Picture,
    rate: rate::Controller,
    filter: bool,
    interval: u32,
    position: u32,
    force: bool,
    last_qp: Option<u8>,
    id: u16,
    ready: Option<Packet<Video>>,
    finished: bool,
}

impl H264Encoder {
    /// P0 constant-QP, all-IDR path with deblocking disabled.
    pub fn new(
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
        qp: u8,
    ) -> Result<Self, Error> {
        let mut enc = Self::live(size, interval, time_base, 1, RateControl::Cqp(qp))?;
        enc.filter = false;
        Ok(enc)
    }

    /// Create a filtered IDR/P sequence. Supply seconds per frame and seconds
    /// per packet tick separately. GOP length includes the initial IDR.
    pub fn live(
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
        keyframe_interval: u32,
        mode: RateControl,
    ) -> Result<Self, Error> {
        Self::with_tools(
            size,
            interval,
            time_base,
            keyframe_interval,
            mode,
            CodingTools::default(),
        )
    }

    /// Configure the live encoder before creating the stream description.
    pub fn with_tools(
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
        keyframe_interval: u32,
        mode: RateControl,
        tools: CodingTools,
    ) -> Result<Self, Error> {
        if keyframe_interval == 0 {
            return Err(Error::Range);
        }
        let sets = match tools.entropy {
            Entropy::Cavlc => ParameterSets::baseline(size, interval)?,
            Entropy::Cabac => ParameterSets::main(size, interval)?,
        };
        let dsp = wmedia_dsp::h264::DspFns::detect();
        Ok(Self {
            tools,
            rate: rate::Controller::new(mode, interval)?,
            stream: StreamDesc::for_codec::<H264>(&sets, time_base),
            picture: Picture::new(size, dsp),
            slice_buffer: Vec::with_capacity(size.width.get() as usize),
            reference: Picture::new(size, dsp),
            filter: true,
            interval: keyframe_interval,
            position: 0,
            force: false,
            last_qp: None,
            id: 0,
            ready: None,
            finished: false,
        })
    }

    /// Start a fresh GOP on the next accepted input. Rejected sends preserve the request.
    pub fn request_idr(&mut self) {
        self.force = true;
    }

    /// Change the CBR target for the next accepted frame, preserving buffer credit.
    pub fn set_bitrate(&mut self, bits_per_second: u32) -> Result<(), Error> {
        self.rate.set_bitrate(bits_per_second)
    }

    /// Slice quantizer of the most recently accepted frame.
    pub fn last_qp(&self) -> Option<u8> {
        self.last_qp
    }

    /// Visible rows of the last successfully encoded frame, with padded strides.
    /// Valid until the next accepted submission or reset.
    pub fn reconstruction(&self) -> Option<[Plane<'_>; 3]> {
        self.last_qp.map(|_| self.reference.planes())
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
        let idr = self.force || self.position == 0;
        let kind = if idr {
            Slice::Idr(self.id)
        } else {
            Slice::Predicted((self.position % 16) as u8)
        };
        let frame = input.view();
        let reference = (!idr).then_some(&self.reference);
        if let Some(r) = reference {
            // These samples and the previous filtered picture are independent of QP.
            self.picture
                .prepare_motion(frame.plane(0).ok_or(Error::Range)?, r);
        }
        if self.tools.variance_aq {
            self.picture.prepare_aq(frame.plane(0).ok_or(Error::Range)?);
        }
        let mut qp = self.rate.start(&frame, idr);
        let mut data = Vec::new();
        let prefix: &[u8] = if idr {
            &self.stream.codec.init_data
        } else {
            &[]
        };
        let overhead = prefix.len() + 5;
        let limit = self.rate.payload_limit(overhead);
        loop {
            let mut slice = BitWriter::with_buffer(std::mem::take(&mut self.slice_buffer));
            progressive_header(
                &mut slice,
                kind,
                qp,
                self.filter,
                self.tools.entropy == Entropy::Cabac,
            )?;
            let trial = self
                .picture
                .encode(&mut slice, &frame, reference, qp, limit, self.tools)?;
            self.slice_buffer = slice.finish_rbsp();
            if let Trial::Complete { all_skip } = trial {
                // Reserve the known size once. Escapes and CBR filler can grow
                // the packet further. Reuse its capacity if VBV forces a retry.
                data.clear();
                data.reserve_exact(overhead + self.slice_buffer.len());
                data.extend_from_slice(prefix);
                nal::append_annex_b(&mut data, if idr { 0x65 } else { 0x41 }, &self.slice_buffer)?;
                if self.rate.accept(&mut data, qp, all_skip) {
                    // A rejected trial never becomes a reference. In an all-skip
                    // slice all inferred vectors and boundary strengths are zero.
                    if self.filter && !all_skip {
                        self.picture.filter();
                    }
                    break;
                }
            }
            if qp == 51 {
                return Err(Error::BufferExceeded);
            }
            // Spending the whole budget in half a picture warrants a larger
            // step. Keep the last few steps small and always try QP 51.
            let step = if qp < 36 && matches!(trial, Trial::OverBudget { early: true }) {
                8
            } else {
                4
            };
            qp = (qp + step).min(51);
        }
        std::mem::swap(&mut self.picture, &mut self.reference);
        self.last_qp = Some(qp);
        if idr {
            self.id = self.id.wrapping_add(1);
            self.position = 0;
        }
        self.position = (self.position + 1) % self.interval;
        self.force = false;
        Ok(Packet {
            stream: self.stream.clone(),
            data: data.into(),
            timing: PacketTiming {
                pts,
                dts: pts,
                duration: None,
            },
            flags: PacketFlags { random_access: idr },
        })
    }
}

impl Session for H264Encoder {
    type Error = Error;
    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        Ok(())
    }
    fn reset(&mut self) -> Result<(), Error> {
        self.ready = None;
        self.finished = false;
        self.id = 0;
        self.position = 0;
        self.force = false;
        self.rate.reset();
        self.last_qp = None;
        Ok(())
    }
}

impl Encoder for H264Encoder {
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

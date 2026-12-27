use crate::{Error, FRAMING, MAX_SAMPLES, Opus, OpusHead, OpusPacket, RATE, stereo};
use std::sync::Arc;
use wmedia_core::{
    Audio, Codec, Decoder, Output, Packet, PcmBlock, Rounding, Session, StreamDesc, SubmitError,
    TimeBase, Timestamp,
};

/// How the decoder produced a block of samples.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum DecodeSource {
    /// A received packet, including short packets during DTX.
    Packet,
    /// Attempted in-band recovery using the next packet. Its redundant
    /// data may cover only some channels or subframes.
    Fec,
    /// Packet loss concealment without redundant data.
    Plc,
}

/// Opus decoder for all modes, frame lengths and bandwidths of RFC 6716.
///
/// Each packet becomes one block at 48 kHz with the position of the packet,
/// including the samples before the pre-skip of the stream. The decoder
/// limits decoded samples to ±8.0 before applying the stream gain. Playback
/// code must still handle peaks above full scale.
///
/// [`lost`](Self::lost) fills in for missing packets.
pub struct OpusDecoder {
    media: Audio,
    codec: crate::codec::Decoder,
    // Cached description and gain of the most recently inspected packet.
    stream: Option<(Arc<StreamDesc<Audio>>, f32)>,
    // Gaps use the gain of the preceding packet, even if a new description
    // is queued. Before the first packet only the incoming gain is known.
    playout_gain: Option<f32>,
    last_source: Option<DecodeSource>,
    // Interleaved samples of the longest packet.
    pcm: Vec<f32>,
    front: Option<Front>,
    // Samples of lost packets that nothing replaces yet.
    gap: u32,
    // Position after the last block.
    next: Option<i64>,
    finished: bool,
}

// A packet separates two independent gaps. A later lost() must never
// move that second gap ahead of a packet already accepted by send().
enum Front {
    Ready(PcmBlock),
    Waiting {
        packet: Packet<Audio>,
        reserve: u32,
        start: Option<i64>,
        before: u32,
    },
}

/// Which data replaces a lost packet.
enum Source<'a> {
    Packet(&'a OpusPacket<'a>),
    /// The packet after the lost one can have a copy at a lower bitrate.
    Following(&'a OpusPacket<'a>),
    Nothing,
}

impl OpusDecoder {
    /// Create a decoder that returns 48 kHz with one or two channels. The
    /// streams can have either, also changing from packet to packet. Mono has
    /// the sound of both sides. It is not always their average, because sides
    /// with inverted phases do not cancel out.
    pub fn new(media: Audio) -> Result<Self, Error> {
        if media.sample_rate != RATE {
            return Err(Error::Unsupported {
                setting: "this sample rate",
            });
        }
        stereo(media.channels.get())?;
        Ok(Self {
            media,
            codec: open(media)?,
            stream: None,
            playout_gain: None,
            last_source: None,
            pcm: vec![0.; media.channels.get() as usize * MAX_SAMPLES],
            front: None,
            gap: 0,
            next: None,
            finished: false,
        })
    }

    /// Final entropy range after the last decoded frame. Zero after reset
    /// or packet loss concealment. Compare with the range in an Opus test vector.
    pub fn final_range(&self) -> u32 {
        self.codec.final_range()
    }

    /// Source of the last decoded block, or `None` after construction or reset.
    /// Read this after each [Output::Ready] to distinguish FEC attempts from PLC.
    pub fn last_source(&self) -> Option<DecodeSource> {
        self.last_source
    }

    /// Allow phase inversion for stereo intensity bands in subsequently
    /// decoded frames. Disable this before mixing a stereo stream to mono.
    /// Stereo defaults to enabled and mono always has it disabled. A reset
    /// keeps this setting.
    pub fn set_phase_inversion(&mut self, enabled: bool) -> Result<(), Error> {
        if self.finished {
            return Err(Error::Finished);
        }
        if enabled && self.media.channels.get() == 1 {
            return Err(Error::Unsupported {
                setting: "phase inversion for mono output",
            });
        }
        self.codec.set_phase_inversion(enabled);
        Ok(())
    }

    /// Format of the blocks.
    pub fn media(&self) -> Audio {
        self.media
    }

    /// Report that packets are missing, with their samples per channel at
    /// 48 kHz. Call it before sending the packet that follows them.
    ///
    /// [`receive`](Decoder::receive) then returns blocks of the same length
    /// that continue the sound and fade to a soft noise. If the next packet is already
    /// there, send it first, because it can have a copy of the lost one.
    /// With no preceding audio and no copy the result is silence. If
    /// playback has no timestamp yet, the next queued packet can locate
    /// the start of the remaining loss on the 48 kHz clock.
    ///
    /// The samples must be a multiple of 120, the shortest frame. Each
    /// receive produces at most 120 ms. After finish, returns [Error::Finished].
    pub fn lost(&mut self, samples: u32) -> Result<(), Error> {
        if self.finished {
            return Err(Error::Finished);
        }
        if !samples.is_multiple_of(120) {
            return Err(Error::Invalid {
                setting: "the length of a loss",
                reason: "must be a multiple of 120 samples",
            });
        }
        self.gap = self.gap.checked_add(samples).ok_or(Error::Range)?;
        Ok(())
    }

    /// Learn about the stream if it is a new one.
    fn describe(&mut self, stream: &Arc<StreamDesc<Audio>>) -> Result<(), Error> {
        if let Some((known, _)) = &self.stream
            && (Arc::ptr_eq(known, stream) || known == stream)
        {
            return Ok(());
        }
        let head = OpusHead::read(&stream.codec.init_data)?;
        let gain = 10f32.powf(f32::from(head.output_gain) / (20. * 256.));
        self.stream = Some((stream.clone(), gain));
        Ok(())
    }

    fn inspect<'a>(
        &mut self,
        packet: &'a Packet<Audio>,
    ) -> Result<(OpusPacket<'a>, Option<i64>), Error> {
        let start = match packet.timing.pts {
            Some(ticks) => {
                let time_base = packet.stream.time_base;
                let at = time_base
                    .rescale(ticks, TimeBase::from_sample_rate(RATE), Rounding::Nearest)
                    .filter(|at| at.unsigned_abs() <= 1 << 62)
                    .ok_or(Error::Timestamp)?;
                Some(at)
            }
            None => None,
        };
        let parsed = OpusPacket::parse(&packet.data).map_err(|_| Error::Damaged)?;
        self.describe(&packet.stream)?;
        Ok((parsed, start))
    }

    fn packet(&mut self, packet: &OpusPacket<'_>, start: Option<i64>) -> Result<PcmBlock, Error> {
        self.run(Source::Packet(packet), packet.info().samples(), start)
    }

    fn receive_front(&mut self, front: Front) -> Result<PcmBlock, Error> {
        let (packet, reserve, start, before) = match front {
            Front::Ready(block) => return Ok(block),
            Front::Waiting {
                packet,
                reserve,
                start,
                before,
            } => (packet, reserve, start, before),
        };
        if before == 0 {
            let parsed = OpusPacket::parse(&packet.data).map_err(|_| Error::Damaged)?;
            return self.packet(&parsed, start);
        }

        let parsed;
        let (source, n) = if before == reserve {
            parsed = OpusPacket::parse(&packet.data).map_err(|_| Error::Damaged)?;
            (Source::Following(&parsed), reserve)
        } else {
            (Source::Nothing, (before - reserve).min(MAX_SAMPLES as u32))
        };
        let block = self.run(source, n, None)?;
        self.front = Some(Front::Waiting {
            packet,
            reserve,
            start,
            before: before - n,
        });
        Ok(block)
    }

    fn run(
        &mut self,
        source: Source<'_>,
        samples: u32,
        start: Option<i64>,
    ) -> Result<PcmBlock, Error> {
        let n = samples as usize;
        let pcm = &mut self.pcm[..self.media.channels.get() as usize * n];
        let result = match source {
            Source::Packet(data) => self.codec.decode(data, pcm, false),
            Source::Following(data) => self.codec.decode(data, pcm, true),
            Source::Nothing => self.codec.conceal(pcm),
        };
        result.map_err(|_| Error::Damaged)?;
        let incoming = self.stream.as_ref().map_or(1., |(_, gain)| *gain);
        let source = match source {
            Source::Packet(_) => {
                self.playout_gain = Some(incoming);
                DecodeSource::Packet
            }
            Source::Following(_) => DecodeSource::Fec,
            Source::Nothing => DecodeSource::Plc,
        };
        let gain = self.playout_gain.unwrap_or(incoming);
        pcm.iter_mut()
            .for_each(|v| *v = crate::bounded_sample(*v) * gain);
        let mut block =
            PcmBlock::from_interleaved(self.media, pcm).ok_or(Error::Codec("unexpected length"))?;
        self.next = start.or(self.next);
        if let Some(next) = &mut self.next {
            block.pts = Some(Timestamp {
                ticks: *next,
                time_base: TimeBase::from_sample_rate(RATE),
            });
            *next = next
                .checked_add(i64::from(samples))
                .ok_or(Error::Timestamp)?;
        }
        self.last_source = Some(source);
        Ok(block)
    }
}

fn open(media: Audio) -> Result<crate::codec::Decoder, Error> {
    crate::codec::Decoder::new(media.channels.get() as usize)
        .map_err(|_| Error::Codec("cannot open the decoder"))
}

impl Session for OpusDecoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.codec.reset();
        self.stream = None;
        self.playout_gain = None;
        self.last_source = None;
        self.front = None;
        self.gap = 0;
        self.next = None;
        self.finished = false;
        Ok(())
    }
}

impl Decoder for OpusDecoder {
    type Media = Audio;
    type Frame = PcmBlock;

    /// Decode one packet. A packet that cannot be decoded comes back with
    /// [`Error::Damaged`]. Report it with [`lost`](OpusDecoder::lost) and go
    /// on.
    fn send(&mut self, packet: Packet<Audio>) -> Result<(), SubmitError<Packet<Audio>, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(packet));
        }
        let codec = &packet.stream.codec;
        if codec.codec != Opus::ID || codec.framing != FRAMING {
            return Err(SubmitError::Unsupported(packet));
        }
        if self.front.is_some() {
            return Err(SubmitError::Full(packet));
        }
        let (parsed, start) = match self.inspect(&packet) {
            Ok(value) => value,
            Err(e) => return Err(SubmitError::Failed(packet, e)),
        };
        self.front = Some(if self.gap == 0 {
            match self.packet(&parsed, start) {
                Ok(block) => Front::Ready(block),
                Err(e) => return Err(SubmitError::Failed(packet, e)),
            }
        } else {
            if self.next.is_none() {
                // inspect limits the magnitude of start to 2^62 ticks.
                self.next = start.map(|at| at - i64::from(self.gap));
            }
            Front::Waiting {
                reserve: self.codec.recoverable_samples(&parsed, self.gap),
                packet,
                start,
                before: std::mem::take(&mut self.gap),
            }
        });
        Ok(())
    }

    fn receive(&mut self) -> Result<Output<PcmBlock>, Error> {
        if let Some(front) = self.front.take() {
            return self.receive_front(front).map(Output::Ready);
        }
        if self.gap != 0 {
            let n = self.gap.min(MAX_SAMPLES as u32);
            let block = self.run(Source::Nothing, n, None)?;
            self.gap -= n;
            return Ok(Output::Ready(block));
        }
        Ok(if self.finished {
            Output::End
        } else {
            Output::NeedInput
        })
    }
}

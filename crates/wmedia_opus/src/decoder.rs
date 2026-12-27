use crate::{
    Error, FRAMING, MAX_SAMPLES, Mode, Opus, OpusHead, OpusPacket, PacketInfo, RATE, stereo,
};
use std::sync::Arc;
use wmedia_core::{
    Audio, Codec, Decoder, Output, Packet, PcmBlock, Rounding, Session, StreamDesc, SubmitError,
    TimeBase, Timestamp,
};

/// Opus decoder for all modes, frame lengths and bandwidths of RFC 6716.
///
/// Each packet becomes one block at 48 kHz with the position of the packet,
/// including the samples before the pre-skip of the stream. The decoder
/// applies the gain of the stream.
///
/// [`lost`](Self::lost) fills in for missing packets.
pub struct OpusDecoder {
    media: Audio,
    codec: rusty_opus::OpusDecoder,
    // The description of the last packet and its gain as a factor.
    stream: Option<(Arc<StreamDesc<Audio>>, f32)>,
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
        info: PacketInfo,
        start: Option<i64>,
        before: u32,
    },
}

/// Which data replaces a lost packet.
enum Source<'a> {
    Packet(&'a [u8]),
    /// The packet after the lost one can have a copy at a lower bitrate.
    Following(&'a [u8]),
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
            pcm: vec![0.; media.channels.get() as usize * MAX_SAMPLES],
            front: None,
            gap: 0,
            next: None,
            finished: false,
        })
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
    /// Before the first packet the result is silence.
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

    fn inspect(&mut self, packet: &Packet<Audio>) -> Result<(PacketInfo, Option<i64>), Error> {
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
        let info = OpusPacket::parse(&packet.data)
            .map_err(|_| Error::Damaged)?
            .info();
        self.describe(&packet.stream)?;
        Ok((info, start))
    }

    fn packet(
        &mut self,
        packet: &Packet<Audio>,
        info: PacketInfo,
        start: Option<i64>,
    ) -> Result<PcmBlock, Error> {
        if start.is_some() {
            self.next = start;
        }
        self.run(Source::Packet(&packet.data), info.samples())
    }

    fn receive_front(&mut self, front: Front) -> Result<PcmBlock, Error> {
        let (packet, info, start, before) = match front {
            Front::Ready(block) => return Ok(block),
            Front::Waiting {
                packet,
                info,
                start,
                before,
            } => (packet, info, start, before),
        };
        if before == 0 {
            return self.packet(&packet, info, start);
        }

        // Only the final missing frame can have a copy in this packet.
        let frame = u32::from(info.frame_samples);
        let reserve = if info.mode != Mode::Celt && before >= frame {
            frame
        } else {
            0
        };
        let (source, n) = if before == reserve {
            (Source::Following(&packet.data), frame)
        } else {
            (Source::Nothing, (before - reserve).min(MAX_SAMPLES as u32))
        };
        let block = self.run(source, n)?;
        self.front = Some(Front::Waiting {
            packet,
            info,
            start,
            before: before - n,
        });
        Ok(block)
    }

    fn run(&mut self, source: Source<'_>, samples: u32) -> Result<PcmBlock, Error> {
        let n = samples as usize;
        let pcm = &mut self.pcm[..self.media.channels.get() as usize * n];
        let done = match source {
            Source::Packet(data) => self.codec.decode(data, n, pcm),
            Source::Following(data) => self.codec.decode_fec(data, n, pcm),
            Source::Nothing => self.codec.decode(&[], n, pcm),
        };
        if done.ok() != Some(n) {
            return Err(Error::Damaged);
        }
        let gain = self.stream.as_ref().map_or(1., |(_, gain)| *gain);
        pcm.iter_mut().for_each(|v| *v *= gain);
        let mut block =
            PcmBlock::from_interleaved(self.media, pcm).ok_or(Error::Codec("unexpected length"))?;
        if let Some(next) = &mut self.next {
            block.pts = Some(Timestamp {
                ticks: *next,
                time_base: TimeBase::from_sample_rate(RATE),
            });
            *next = next
                .checked_add(i64::from(samples))
                .ok_or(Error::Timestamp)?;
        }
        Ok(block)
    }
}

fn open(media: Audio) -> Result<rusty_opus::OpusDecoder, Error> {
    rusty_opus::OpusDecoder::new(RATE.get() as i32, media.channels.get() as usize)
        .map_err(|_| Error::Codec("cannot open the decoder"))
}

impl Session for OpusDecoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.codec = open(self.media)?;
        self.stream = None;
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
        let (info, start) = match self.inspect(&packet) {
            Ok(value) => value,
            Err(e) => return Err(SubmitError::Failed(packet, e)),
        };
        self.front = Some(if self.gap == 0 {
            match self.packet(&packet, info, start) {
                Ok(block) => Front::Ready(block),
                Err(e) => return Err(SubmitError::Failed(packet, e)),
            }
        } else {
            Front::Waiting {
                packet,
                info,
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
            let block = self.run(Source::Nothing, n)?;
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

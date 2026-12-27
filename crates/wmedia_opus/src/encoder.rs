use crate::{Error, Opus, OpusEncoderConfig, OpusHead, RATE, codec};
use std::sync::Arc;
use wmedia_core::{
    Audio, Encoder, Output, Packet, PacketFlags, PacketTiming, PcmBlock, Rounding, Session,
    StreamDesc, SubmitError, TimeBase,
};

/// Delay in 48 kHz samples of [OpusEncoder::new] and low-delay sessions.
/// For other configurations use [OpusEncoder::lookahead].
pub const PRIMING: u32 = 120;

/// Opus encoder for music and speech at 48 kHz.
///
/// Accepts arbitrary blocks. The first packet starts [Self::lookahead]
/// samples before the first input. After [Session::finish] the last packet
/// covers the input, with less than one packet of trailing silence.
///
/// Samples beyond ±8.0 are limited and NaN becomes silence.
pub struct OpusEncoder {
    stream: Arc<StreamDesc<Audio>>,
    codec: codec::Encoder,
    // One interleaved frame and a cursor into the caller’s remaining samples.
    pcm: Vec<f32>,
    remainder: Option<(PcmBlock, usize)>,
    // Position of the first input sample and the samples accepted since.
    origin: Option<i64>,
    accepted: u64,
    coded: u64,
    finished: bool,
}

impl OpusEncoder {
    /// Open a session for 48 kHz with one or two channels. `bitrate` is the
    /// total from 64 to 510 kbit/s. 96 kbit/s is a good default for stereo.
    pub fn new(media: Audio, bitrate: u32) -> Result<Self, Error> {
        if !(64_000..=510_000).contains(&bitrate) {
            return Err(Error::Invalid {
                setting: "bitrate",
                reason: "must be from 64 to 510 kbit/s",
            });
        }
        Self::with_config(media, OpusEncoderConfig::low_delay(bitrate))
    }

    /// Open an encoder with an explicit application, bitrate and packet duration.
    pub fn with_config(media: Audio, config: OpusEncoderConfig) -> Result<Self, Error> {
        if media.sample_rate != RATE {
            return Err(Error::Unsupported {
                setting: "this sample rate",
            });
        }
        let channels = media.channels.get();
        let head = OpusHead {
            pre_skip: config.lookahead() as u16,
            ..OpusHead::new(media.channels.get())?
        };
        config.validate(channels)?;
        Ok(Self {
            stream: StreamDesc::for_codec::<Opus>(&head, TimeBase::from_sample_rate(RATE)),
            codec: codec::Encoder::new(channels as usize, config)
                .map_err(|_| Error::Codec("cannot open the encoder"))?,
            pcm: Vec::with_capacity(config.frame_duration.samples() as usize * channels as usize),
            remainder: None,
            origin: None,
            accepted: 0,
            coded: 0,
            finished: false,
        })
    }

    /// Target in bits per second.
    pub fn bitrate(&self) -> u32 {
        self.config().bitrate
    }

    /// Current packet settings.
    pub fn config(&self) -> OpusEncoderConfig {
        self.codec.config
    }

    /// Algorithmic delay in samples per channel on the 48 kHz clock.
    pub fn lookahead(&self) -> u32 {
        self.config().lookahead()
    }

    /// Entropy range of the last packet, zero after reset or during DTX.
    pub fn final_range(&self) -> u32 {
        self.codec.final_range()
    }

    /// Whether activity detection has entered discontinuous transmission.
    /// Continue to receive packets to advance the clock and send refreshes.
    pub fn in_dtx(&self) -> bool {
        self.codec.in_dtx()
    }

    /// Apply settings atomically to the next packet encoded, keeping prediction
    /// history. The application fixes the stream delay. Change packet duration
    /// only between complete packets with no buffered input.
    pub fn reconfigure(&mut self, config: OpusEncoderConfig) -> Result<(), Error> {
        if self.finished {
            return Err(Error::Finished);
        }
        if config == self.config() {
            // Unchanged feedback must not reset the short-term bit budget.
            return Ok(());
        }
        if config.application != self.config().application {
            return Err(Error::Invalid {
                setting: "application",
                reason: "is fixed for this stream",
            });
        }
        if config.frame_duration != self.config().frame_duration && !self.pcm.is_empty() {
            return Err(Error::Invalid {
                setting: "frame_duration",
                reason: "requires an empty input buffer",
            });
        }
        config.validate(self.stream.media.channels.get())?;
        self.codec.configure(config);
        Ok(())
    }

    /// Adapt the bitrate without resetting history or changing the timestamps.
    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error> {
        self.reconfigure(OpusEncoderConfig {
            bitrate,
            ..self.config()
        })
    }

    /// Set the estimated loss percentage, from 0 to 100. This affects
    /// resilience and the bit budget for in-band FEC.
    pub fn set_packet_loss_percent(&mut self, packet_loss_percent: u8) -> Result<(), Error> {
        self.reconfigure(OpusEncoderConfig {
            packet_loss_percent,
            ..self.config()
        })
    }

    fn need(&self) -> usize {
        self.config().frame_duration.samples() as usize * self.stream.media.channels.get() as usize
    }

    fn fill(&mut self, block: PcmBlock, start: usize) {
        let channels = block.media().channels.get() as usize;
        let end = block
            .frames()
            .min(start + (self.need() - self.pcm.len()) / channels);
        let limit = |&x: &f32| crate::bounded_sample(x);
        let left = &block.channel(0).unwrap_or_default()[start..end];
        match block.channel(1) {
            Some(right) => self.pcm.extend(
                left.iter()
                    .zip(&right[start..end])
                    .flat_map(|(l, r)| [limit(l), limit(r)]),
            ),
            None => self.pcm.extend(left.iter().map(limit)),
        }
        if end < block.frames() {
            self.remainder = Some((block, end));
        }
    }

    /// The position of the first sample ever, or that of this block.
    fn check(&self, block: &PcmBlock) -> Result<i64, Error> {
        let tb = self.stream.time_base;
        let expected = match self.origin {
            Some(origin) => Some(
                origin
                    .checked_add_unsigned(self.accepted)
                    .ok_or(Error::Timestamp)?,
            ),
            None => None,
        };
        let Some(pts) = block.pts else {
            return Ok(expected.unwrap_or(0));
        };
        let at = pts.rescale(tb, Rounding::Nearest).ok_or(Error::Timestamp)?;
        // Leave room for the priming and any realistic length.
        if at.ticks.unsigned_abs() > 1 << 62 {
            return Err(Error::Timestamp);
        }
        let Some(expected) = expected else {
            return Ok(at.ticks);
        };
        // A coarser clock can only place a block to within one tick.
        let slack = match pts.time_base == tb {
            true => 0,
            false => pts.time_base.rescale(1, tb, Rounding::Ceil).unwrap_or(0),
        };
        if at.ticks.abs_diff(expected) > slack.unsigned_abs() {
            return Err(Error::Discontinuity);
        }
        Ok(expected)
    }
}

impl Session for OpusEncoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.codec.reset();
        self.pcm.clear();
        self.remainder = None;
        self.origin = None;
        self.accepted = 0;
        self.coded = 0;
        self.finished = false;
        Ok(())
    }
}

impl Encoder for OpusEncoder {
    type Input = PcmBlock;
    type Media = Audio;

    /// Opus packets with an [OpusHead].
    fn stream(&self) -> &Arc<StreamDesc<Audio>> {
        &self.stream
    }

    fn send(&mut self, block: PcmBlock) -> Result<(), SubmitError<PcmBlock, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(block));
        }
        if block.media() != self.stream.media {
            return Err(SubmitError::Unsupported(block));
        }
        if self.pcm.len() >= self.need() {
            return Err(SubmitError::Full(block));
        }
        let start = match self.check(&block) {
            Ok(start) => start,
            Err(e) => return Err(SubmitError::Failed(block, e)),
        };
        if block.frames() == 0 {
            return Ok(());
        }
        let Some(accepted) = self
            .accepted
            .checked_add(block.frames() as u64)
            .filter(|&n| n < 1 << 62)
        else {
            return Err(SubmitError::Failed(block, Error::Timestamp));
        };
        self.origin.get_or_insert(start);
        self.accepted = accepted;
        self.fill(block, 0);
        Ok(())
    }

    fn receive(&mut self) -> Result<Output<Packet<Audio>>, Error> {
        let need = self.need();
        if self.pcm.len() < need {
            if !self.finished {
                return Ok(Output::NeedInput);
            }
            // The decoder is late by the priming, so the input ends later too.
            if self.accepted == 0 || self.coded >= self.accepted + u64::from(self.lookahead()) {
                return Ok(Output::End);
            }
            self.pcm.resize(need, 0.);
        }
        let mut data = vec![0; self.config().packet_capacity()];
        let written = self.codec.encode(&self.pcm[..need], &mut data);
        let length = written.map_err(|_| Error::Codec("cannot encode a packet"))?;
        self.pcm.clear();
        if let Some((block, at)) = self.remainder.take() {
            self.fill(block, at);
        }
        data.truncate(length);
        let duration = u64::from(self.config().frame_duration.samples());
        let pts = self
            .origin
            .unwrap_or(0)
            .checked_sub(i64::from(self.lookahead()))
            .and_then(|start| start.checked_add_unsigned(self.coded))
            .ok_or(Error::Timestamp)?;
        let pts = Some(pts);
        self.coded += duration;
        Ok(Output::Ready(Packet {
            stream: self.stream.clone(),
            data: data.into(),
            timing: PacketTiming {
                pts,
                dts: pts,
                duration: Some(duration),
            },
            flags: PacketFlags {
                random_access: true,
            },
        }))
    }
}

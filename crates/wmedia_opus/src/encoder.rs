use crate::{Error, Opus, OpusHead, RATE, stereo};
use std::sync::Arc;
use wmedia_core::{
    Audio, Encoder, Output, Packet, PacketFlags, PacketTiming, PcmBlock, Rounding, Session,
    StreamDesc, SubmitError, TimeBase,
};

/// Samples that a decoder returns before the first input sample, 2.5 ms.
/// The stream description has them as pre-skip.
pub const PRIMING: u32 = 120;
/// 20 ms.
const FRAME: usize = 960;
/// The largest frame of the standard and the byte before it.
const MAX_BYTES: usize = 1276;

/// Opus encoder for music and speech at 48 kHz.
///
/// Blocks of any length go in, and each packet holds 960 samples. Packet
/// positions count samples in the clock of the first block. The first packet
/// starts [`PRIMING`] samples before it. After [`finish`](Session::finish),
/// the last packets cover all input and end with up to 959 samples of
/// silence.
///
/// Samples beyond ±8.0 are limited and NaN becomes silence.
pub struct OpusEncoder {
    stream: Arc<StreamDesc<Audio>>,
    bitrate: u32,
    codec: rusty_opus::OpusEncoder,
    // One interleaved frame and a cursor into the caller’s remaining samples.
    pcm: Vec<f32>,
    remainder: Option<(PcmBlock, usize)>,
    // Position of the first input sample and the samples accepted since.
    origin: Option<i64>,
    accepted: u64,
    packets: u64,
    finished: bool,
}

impl OpusEncoder {
    /// Open a session for 48 kHz with one or two channels. `bitrate` is the
    /// total from 64 to 510 kbit/s. 96 kbit/s is a good default for stereo.
    pub fn new(media: Audio, bitrate: u32) -> Result<Self, Error> {
        if media.sample_rate != RATE {
            return Err(Error::Unsupported {
                setting: "this sample rate",
            });
        }
        let stereo = stereo(media.channels.get())?;
        // Below, speech switches to SILK, which has another delay.
        if !(64_000..=510_000).contains(&bitrate) {
            return Err(Error::Invalid {
                setting: "bitrate",
                reason: "must be from 64 to 510 kbit/s",
            });
        }
        let head = OpusHead {
            pre_skip: PRIMING as u16,
            ..OpusHead::new(media.channels.get())?
        };
        Ok(Self {
            stream: StreamDesc::for_codec::<Opus>(&head, TimeBase::from_sample_rate(RATE)),
            bitrate,
            codec: open(stereo, bitrate)?,
            pcm: Vec::with_capacity(FRAME * media.channels.get() as usize),
            remainder: None,
            origin: None,
            accepted: 0,
            packets: 0,
            finished: false,
        })
    }

    /// Target in bits per second.
    pub fn bitrate(&self) -> u32 {
        self.bitrate
    }

    /// Values in the input of one packet.
    fn need(&self) -> usize {
        FRAME * self.stream.media.channels.get() as usize
    }

    fn fill(&mut self, block: PcmBlock, start: usize) {
        let channels = block.media().channels.get() as usize;
        let end = block
            .frames()
            .min(start + (self.need() - self.pcm.len()) / channels);
        let limit = |x: &f32| if x.is_nan() { 0. } else { x.clamp(-8., 8.) };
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

fn open(stereo: bool, bitrate: u32) -> Result<rusty_opus::OpusEncoder, Error> {
    let mut codec = rusty_opus::OpusEncoder::new(
        RATE.get() as i32,
        1 + usize::from(stereo),
        rusty_opus::Application::Audio,
    )
    .map_err(|_| Error::Codec("cannot open the encoder"))?;
    codec.bitrate_bps = bitrate as i32;
    codec.complexity = 10;
    Ok(codec)
}

impl Session for OpusEncoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.codec = open(self.stream.media.channels.get() == 2, self.bitrate)?;
        self.pcm.clear();
        self.remainder = None;
        self.origin = None;
        self.accepted = 0;
        self.packets = 0;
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
            let total = match self.accepted {
                0 => 0,
                n => (n + u64::from(PRIMING)).div_ceil(FRAME as u64),
            };
            if self.packets == total {
                return Ok(Output::End);
            }
            self.pcm.resize(need, 0.);
        }
        let mut data = vec![0; MAX_BYTES];
        let written = self.codec.encode(&self.pcm[..need], FRAME, &mut data);
        let length = written.map_err(|_| Error::Codec("cannot encode a packet"))?;
        self.pcm.clear();
        if let Some((block, at)) = self.remainder.take() {
            self.fill(block, at);
        }
        data.truncate(length);
        let pts = self.origin.unwrap_or(0) + self.packets as i64 * FRAME as i64;
        let pts = Some(pts - i64::from(PRIMING));
        self.packets += 1;
        Ok(Output::Ready(Packet {
            stream: self.stream.clone(),
            data: data.into(),
            timing: PacketTiming {
                pts,
                dts: pts,
                duration: Some(FRAME as u64),
            },
            flags: PacketFlags {
                random_access: true,
            },
        }))
    }
}

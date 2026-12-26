use crate::{Error, FRAMING, MAX_SAMPLES, Mode, Opus, OpusHead, PacketInfo, RATE, stereo};
use std::{collections::VecDeque, sync::Arc};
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
    // Interleaved stereo of the longest packet.
    pcm: Vec<f32>,
    output: VecDeque<PcmBlock>,
    // Samples of lost packets that nothing replaces yet.
    gap: u32,
    // Position after the last block.
    next: Option<i64>,
    finished: bool,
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
    /// streams can have either, also changing from packet to packet. Mono is
    /// the average of both sides.
    pub fn new(media: Audio) -> Result<Self, Error> {
        if media.sample_rate != RATE {
            return Err(Error::Unsupported {
                setting: "this sample rate",
            });
        }
        stereo(media.channels.get())?;
        Ok(Self {
            media,
            codec: open()?,
            stream: None,
            pcm: vec![0.; 2 * MAX_SAMPLES],
            output: VecDeque::new(),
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
    /// The samples must be a multiple of 120, the shortest frame.
    pub fn lost(&mut self, samples: u32) -> Result<(), Error> {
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

    fn decode(&mut self, packet: &Packet<Audio>) -> Result<(), Error> {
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
        let info = PacketInfo::read(&packet.data).map_err(|_| Error::Damaged)?;
        self.describe(&packet.stream)?;
        // The library finds the copy only in short mono packets of speech.
        let copy = !info.stereo && info.mode != Mode::Celt && info.samples() <= 960;
        if copy && info.frames == 1 && self.gap >= info.samples() {
            while self.gap > info.samples() {
                self.conceal(self.gap - info.samples())?;
            }
            self.gap = 0;
            self.run(Source::Following(&packet.data), info.samples())?;
        }
        while self.gap > 0 {
            self.conceal(self.gap)?;
        }
        if start.is_some() {
            self.next = start;
        }
        self.run(Source::Packet(&packet.data), info.samples())
    }

    /// Replace up to `limit` samples of the gap by one block.
    fn conceal(&mut self, limit: u32) -> Result<(), Error> {
        let samples = limit.min(MAX_SAMPLES as u32);
        self.gap -= samples;
        self.run(Source::Nothing, samples)
    }

    /// Append one block.
    fn run(&mut self, source: Source, samples: u32) -> Result<(), Error> {
        let n = samples as usize;
        let pcm = &mut self.pcm[..2 * n];
        let done = match source {
            Source::Packet(data) => self.codec.decode(data, n, pcm),
            Source::Following(data) => self.codec.decode_fec(data, n, pcm),
            Source::Nothing => self.codec.decode(&[], n, pcm),
        };
        if done.ok() != Some(n) {
            return Err(Error::Damaged);
        }
        let gain = self.stream.as_ref().map_or(1., |(_, gain)| *gain);
        let mut block = if self.media.channels.get() == 2 {
            pcm.iter_mut().for_each(|v| *v *= gain);
            PcmBlock::from_interleaved(self.media, pcm)
        } else {
            // The library loses its state when a mono decoder gets both mono
            // and stereo packets, so it always decodes to stereo.
            for i in 0..n {
                pcm[i] = (pcm[2 * i] + pcm[2 * i + 1]) * 0.5 * gain;
            }
            PcmBlock::from_interleaved(self.media, &pcm[..n])
        }
        .ok_or(Error::Codec("unexpected length"))?;
        if let Some(next) = &mut self.next {
            block.pts = Some(Timestamp {
                ticks: *next,
                time_base: TimeBase::from_sample_rate(RATE),
            });
            *next += i64::from(samples);
        }
        self.output.push_back(block);
        Ok(())
    }
}

fn open() -> Result<rusty_opus::OpusDecoder, Error> {
    rusty_opus::OpusDecoder::new(RATE.get() as i32, 2)
        .map_err(|_| Error::Codec("cannot open the decoder"))
}

impl Session for OpusDecoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.codec = open()?;
        self.stream = None;
        self.output.clear();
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
        if !self.output.is_empty() {
            return Err(SubmitError::Full(packet));
        }
        match self.decode(&packet) {
            Ok(()) => Ok(()),
            Err(e) => Err(SubmitError::Failed(packet, e)),
        }
    }

    fn receive(&mut self) -> Result<Output<PcmBlock>, Error> {
        if self.output.is_empty() && self.gap > 0 {
            self.conceal(self.gap)?;
        }
        Ok(match self.output.pop_front() {
            Some(block) => Output::Ready(block),
            None if self.finished => Output::End,
            None => Output::NeedInput,
        })
    }
}

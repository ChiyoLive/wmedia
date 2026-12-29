use super::{
    CodecInfo, CodecKind, Error,
    transform::{Locked, Step, Transform, media_type, sample},
};
use std::{collections::VecDeque, sync::Arc};
use windows::Win32::Media::MediaFoundation::{
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_CHANNEL_MASK, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MFAudioFormat_AAC, MFAudioFormat_PCM, MFMediaType_Audio,
};
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_core::{
    Audio, Bytes, Encoder, Output, Packet, PacketFlags, PacketTiming, PcmBlock, Rounding, Session,
    StreamDesc, SubmitError, TimeBase,
};

const FRAME: usize = 1024;

/// Samples the decoder produces ahead of the first input sample. The first
/// packet carries this much negative time.
pub const PRIMING: u32 = FRAME as u32;

/// AAC-LC encoder of Windows.
///
/// Its interface is that of the encoder in `wmedia_audio`. Send [PcmBlock]s of
/// any length and receive raw access units of 1024 samples. Packet positions
/// count samples in the clock of the first block. The first packet starts
/// [PRIMING] samples before it. After [finish](Session::finish), the last
/// packets cover all input and end with up to 1023 samples of silence.
///
/// The codec takes 16-bit samples. Samples beyond ±1.0 are limited and NaN
/// becomes silence.
pub struct AacEncoder {
    transform: Transform,
    stream: Arc<StreamDesc<Audio>>,
    bitrate: u32,
    // Position of the first input sample.
    origin: Option<i64>,
    // Samples accepted since and packets received.
    accepted: u64,
    packets: u64,
    output: VecDeque<Bytes>,
    finished: bool,
}

impl AacEncoder {
    /// Open an encoder from [probe](super::probe) for 44.1 or 48 kHz with one,
    /// two or six channels. `bitrate` is the total: 96, 128, 160 or
    /// 192 kbit/s, and six times as much for six channels.
    pub fn new(codec: &CodecInfo, media: Audio, bitrate: u32) -> Result<Self, Error> {
        let (rate, channels) = (media.sample_rate.get(), media.channels.get());
        for (supported, setting) in [
            (matches!(rate, 44_100 | 48_000), "this sample rate"),
            (matches!(channels, 1 | 2 | 6), "this number of channels"),
        ] {
            if !supported {
                return Err(Error::Unsupported { setting });
            }
        }
        let factor = if channels == 6 { 6 } else { 1 };
        if ![96_000, 128_000, 160_000, 192_000]
            .map(|rate| rate * factor)
            .contains(&bitrate)
        {
            return Err(Error::Invalid {
                setting: "bitrate",
                reason: "must be 96, 128, 160 or 192 kbit/s, and six times as much for six channels",
            });
        }
        let config = AudioSpecificConfig::lc(media).map_err(|_| Error::Unsupported {
            setting: "this audio format",
        })?;
        let mut transform = Transform::open(codec, CodecKind::AacEncoder)?;
        let mut common = vec![
            (MF_MT_AUDIO_BITS_PER_SAMPLE, 16),
            (MF_MT_AUDIO_SAMPLES_PER_SECOND, rate),
            (MF_MT_AUDIO_NUM_CHANNELS, channels),
        ];
        if channels == 6 {
            // Left, right, center, low frequencies, back left and right.
            common.push((MF_MT_AUDIO_CHANNEL_MASK, 0x3f));
        }
        let mut coded = common.clone();
        coded.push((MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bitrate / 8));
        let mut samples = common;
        samples.push((MF_MT_AUDIO_BLOCK_ALIGNMENT, 2 * channels));
        samples.push((MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 2 * channels * rate));
        let unsupported = |_| Error::Unsupported {
            setting: "this audio format or bitrate",
        };
        let coded = media_type([MFMediaType_Audio, MFAudioFormat_AAC], &coded)?;
        transform.set_output(&coded).map_err(unsupported)?;
        let samples = media_type([MFMediaType_Audio, MFAudioFormat_PCM], &samples)?;
        transform.set_input(&samples).map_err(unsupported)?;
        transform.start()?;
        let mut encoder = Self {
            transform,
            stream: StreamDesc::for_codec::<Aac>(
                &config,
                TimeBase::from_sample_rate(media.sample_rate),
            ),
            bitrate,
            origin: None,
            accepted: 0,
            packets: 0,
            output: VecDeque::new(),
            finished: false,
        };
        encoder.prime()?;
        Ok(encoder)
    }

    /// Target in bits per second.
    pub fn bitrate(&self) -> u32 {
        self.bitrate
    }

    /// The codec starts without the overlap that the first samples need, and
    /// they would fade in. So silence goes first.
    fn prime(&mut self) -> Result<(), Error> {
        self.submit(0, FRAME, &|_, _| 0)
    }

    /// Give the codec `length` samples per channel that start `at` samples
    /// after the beginning of the priming.
    fn submit(
        &mut self,
        at: u64,
        length: usize,
        value: &dyn Fn(usize, usize) -> i16,
    ) -> Result<(), Error> {
        let media = self.stream.media;
        let channels = media.channels.get() as usize;
        let time = |samples: u64| {
            (u128::from(samples) * 10_000_000 / u128::from(media.sample_rate.get())) as i64
        };
        // Short enough for any buffer in the codec.
        for start in (0..length).step_by(FRAME) {
            let count = FRAME.min(length - start);
            let from = at + start as u64;
            let (begin, end) = (time(from), time(from + count as u64));
            let input = sample(2 * channels * count, begin, end - begin, |to| {
                for (i, to) in to.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let value = value(i % channels, start + i / channels);
                    *to = value.to_le_bytes();
                }
            })?;
            while !self.transform.input(&input)? {
                let before = self.output.len();
                self.collect()?;
                if self.output.len() == before {
                    return Err(Error::Invalid {
                        setting: "input",
                        reason: "was refused by the codec",
                    });
                }
            }
            self.collect()?;
        }
        Ok(())
    }

    fn collect(&mut self) -> Result<(), Error> {
        while let Step::Ready(sample) = self.transform.output()? {
            self.output
                .push_back(Bytes::copy_from_slice(Locked::new(&sample)?.as_ref()));
        }
        Ok(())
    }

    /// The position of the first block, after a check of this one.
    fn check(&self, block: &PcmBlock) -> Result<i64, Error> {
        let clock = self.stream.time_base;
        let expected = match self.origin {
            Some(origin) => Some(
                i64::try_from(self.accepted)
                    .ok()
                    .and_then(|n| origin.checked_add(n))
                    .ok_or(Error::Timestamp)?,
            ),
            None => None,
        };
        let Some(pts) = block.pts else {
            return Ok(self.origin.unwrap_or(0));
        };
        let at = pts
            .rescale(clock, Rounding::Nearest)
            .ok_or(Error::Timestamp)?
            .ticks;
        // Leave room for the priming and any realistic length.
        if at.unsigned_abs() > 1 << 62 {
            return Err(Error::Timestamp);
        }
        let (Some(origin), Some(expected)) = (self.origin, expected) else {
            return Ok(at);
        };
        // A coarser clock can only place a block to within one tick.
        let slack = match pts.time_base == clock {
            true => 0,
            false => pts.time_base.rescale(1, clock, Rounding::Ceil).unwrap_or(0),
        };
        if at.abs_diff(expected) > slack.unsigned_abs() {
            return Err(Error::Discontinuity);
        }
        Ok(origin)
    }

    fn encode(&mut self, block: &PcmBlock) -> Result<(), Error> {
        let origin = self.check(block)?;
        let channels: Vec<&[f32]> = (0..block.media().channels.get() as usize)
            .filter_map(|c| block.channel(c))
            .collect();
        // The conversion limits the value and turns NaN into zero.
        let value = |c: usize, i: usize| (channels[c][i] * 32768.).round() as i16;
        self.submit(self.accepted + u64::from(PRIMING), block.frames(), &value)?;
        self.origin = Some(origin);
        self.accepted += block.frames() as u64;
        Ok(())
    }
}

impl Session for AacEncoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        if self.accepted == 0 {
            self.output.clear();
            return Ok(());
        }
        self.transform.drain()?;
        self.collect()
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.transform.flush()?;
        self.origin = None;
        self.accepted = 0;
        self.packets = 0;
        self.output.clear();
        self.finished = false;
        self.prime()
    }
}

impl Encoder for AacEncoder {
    type Input = PcmBlock;
    type Media = Audio;

    fn stream(&self) -> &Arc<StreamDesc<Audio>> {
        &self.stream
    }

    fn send(&mut self, block: PcmBlock) -> Result<(), SubmitError<PcmBlock, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(block));
        }
        if !self.output.is_empty() {
            return Err(SubmitError::Full(block));
        }
        if block.media() != self.stream.media {
            return Err(SubmitError::Unsupported(block));
        }
        match self.encode(&block) {
            Ok(()) => Ok(()),
            Err(error) => Err(SubmitError::Failed(block, error)),
        }
    }

    fn receive(&mut self) -> Result<Output<Packet<Audio>>, Error> {
        let Some(data) = self.output.pop_front() else {
            return Ok(if self.finished {
                Output::End
            } else {
                Output::NeedInput
            });
        };
        let at = (self.packets * FRAME as u64) as i64 - i64::from(PRIMING);
        let pts = Some(self.origin.unwrap_or(0).saturating_add(at));
        self.packets += 1;
        Ok(Output::Ready(Packet {
            stream: self.stream.clone(),
            data,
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

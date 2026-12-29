use super::{
    CodecInfo, CodecKind, Error, failed,
    transform::{Locked, Step, Transform, media_type, sample},
};
use std::{collections::VecDeque, num::NonZeroU32, sync::Arc};
use windows::Win32::Media::MediaFoundation::{
    MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_USER_DATA, MFAudioFormat_AAC, MFAudioFormat_Float, MFMediaType_Audio,
};
use wmedia_aac::{Aac, AudioSpecificConfig, Profile};
use wmedia_core::{
    Audio, Codec, Decoder, FramingId, Output, Packet, PcmBlock, Rounding, Session, StreamDesc,
    SubmitError, TimeBase, Timestamp,
};

const FRAME: usize = 1024;
/// Samples at the core rate by which bandwidth extension delays the sound.
const EXTENSION_DELAY: u32 = 481;

struct State {
    stream: Arc<StreamDesc<Audio>>,
    core_rate: NonZeroU32,
    extended: bool,
    channels: NonZeroU32,
}

/// AAC decoder of Windows for AAC-LC and HE-AAC with one to six channels.
///
/// Packets are raw access units, as for the decoder of `wmedia_audio`, and
/// each one gives one block at its position. But a block only comes after the
/// next packet or [finish](Session::finish).
///
/// The format of the blocks can differ from the description of the stream, so
/// look at [PcmBlock::media]. If the core of a mono stream has 24 kHz or less,
/// the blocks are stereo, because the stream could have parametric stereo.
/// More than two channels follow the order of [Speaker](wmedia_core::Speaker).
///
/// Blocks keep the timestamps of their packets even with bandwidth extension,
/// which delays the sound by [extension_delay](Self::extension_delay).
pub struct AacDecoder {
    transform: Transform,
    state: Option<State>,
    // Positions of the packets inside of the codec.
    times: VecDeque<Option<Timestamp>>,
    output: VecDeque<PcmBlock>,
    // Position after the last block.
    next: Option<Timestamp>,
    finished: bool,
}

impl AacDecoder {
    /// Open a decoder from [probe](super::probe). The packets bring the
    /// description of the stream.
    pub fn new(codec: &CodecInfo) -> Result<Self, Error> {
        Ok(Self {
            transform: Transform::open(codec, CodecKind::AacDecoder)?,
            state: None,
            times: VecDeque::new(),
            output: VecDeque::new(),
            next: None,
            finished: false,
        })
    }

    /// Samples at the output rate by which bandwidth extension delays the
    /// sound. Zero before the first block and without the extension.
    pub fn extension_delay(&self) -> usize {
        let (Some(state), Some(next)) = (&self.state, &self.next) else {
            return 0;
        };
        let rate = next.time_base.ratio().1;
        let factor = rate / state.core_rate;
        if state.extended || factor > 1 {
            (EXTENSION_DELAY * factor) as usize
        } else {
            0
        }
    }

    fn configure(&mut self, stream: &Arc<StreamDesc<Audio>>) -> Result<(), Error> {
        let data = &stream.codec.init_data;
        let config = AudioSpecificConfig::read(data).map_err(|e| match e {
            wmedia_aac::Error::Unsupported => Error::Unsupported {
                setting: "this AAC object type or channel layout",
            },
            _ => Error::InvalidConfiguration,
        })?;
        // Five bits for the object type, then indices of the sample rate and
        // of the channel layout with four bits each.
        let (rate, layout) = match config.write()[..] {
            [a, b, ..] => ((a & 7) << 1 | b >> 7, b >> 3 & 15),
            _ => return Err(Error::InvalidConfiguration),
        };
        for (supported, setting) in [
            (config.profile() == Profile::Lc, "this AAC object type"),
            (config.frame_samples() == 1024, "frames of 960 samples"),
            (rate != 15, "this sample rate"),
            // With such layouts the decoder of Windows gives wrong volumes,
            // rates or channels for some of the official streams.
            (layout != 0, "a channel layout from a program description"),
            (config.speakers().len() <= 6, "more than six channels"),
        ] {
            if !supported {
                return Err(Error::Unsupported { setting });
            }
        }
        if self.state.is_some() {
            self.end_stream()?;
        }
        let core_rate = config.core_rate();
        // An announced second channel comes from parametric stereo.
        let input = media_type(
            [MFMediaType_Audio, MFAudioFormat_AAC],
            &[
                (MF_MT_AUDIO_SAMPLES_PER_SECOND, core_rate.get()),
                (MF_MT_AUDIO_NUM_CHANNELS, config.media().channels.get()),
                (MF_MT_AAC_PAYLOAD_TYPE, 0),
            ],
        )?;
        // The end of HEAACWAVEINFO behind its WAVEFORMATEX: raw packets, no
        // statement about profile and level, and reserved fields.
        let mut user = vec![0; 12];
        user[2] = 0xfe;
        user.extend_from_slice(data);
        // SAFETY: the object is live.
        unsafe { input.SetBlob(&MF_MT_USER_DATA, &user) }?;
        self.transform
            .set_input(&input)
            .map_err(|_| Error::Unsupported {
                setting: "this sample rate or channel layout",
            })?;
        self.state = Some(State {
            stream: stream.clone(),
            core_rate,
            extended: config.sbr().is_some(),
            channels: NonZeroU32::MIN,
        });
        self.choose()?;
        self.transform.start()
    }

    /// Take the output as float samples.
    fn choose(&mut self) -> Result<(), Error> {
        let output = self.transform.offered(&MFAudioFormat_Float)?;
        self.transform
            .set_output(&output)
            .map_err(failed("choosing the output format"))?;
        // SAFETY: the object is live.
        let channels = unsafe { output.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }?;
        if let Some(state) = &mut self.state {
            state.channels = NonZeroU32::new(channels).unwrap_or(NonZeroU32::MIN);
        }
        self.transform.measure()
    }

    /// Collect what is left before the input changes.
    fn end_stream(&mut self) -> Result<(), Error> {
        self.transform.drain()?;
        let result = self.collect();
        self.times.clear();
        self.transform.flush()?;
        result
    }

    fn collect(&mut self) -> Result<(), Error> {
        loop {
            let step = match self.transform.output() {
                Ok(step) => step,
                // Without a new start it would refuse everything else.
                Err(_) => {
                    self.times.clear();
                    self.transform.flush()?;
                    return Err(Error::Damaged);
                }
            };
            match step {
                Step::Ready(sample) => self.keep(Locked::new(&sample)?.as_ref())?,
                Step::Changed => self.choose()?,
                Step::Empty | Step::Pending => return Ok(()),
            }
        }
    }

    fn keep(&mut self, data: &[u8]) -> Result<(), Error> {
        let Some(state) = &self.state else {
            return Ok(());
        };
        let samples: Vec<f32> = data
            .as_chunks()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        let frames = samples.len() / state.channels.get() as usize;
        if frames == 0 {
            return Ok(());
        }
        // The announced rate can be twice the real one.
        let factor = (frames / FRAME).clamp(1, 2) as u32;
        let media = Audio {
            sample_rate: state
                .core_rate
                .saturating_mul(NonZeroU32::MIN.saturating_add(factor - 1)),
            channels: state.channels,
        };
        let clock = TimeBase::from_sample_rate(media.sample_rate);
        let mut block = PcmBlock::from_interleaved(media, &samples).ok_or(Error::Damaged)?;
        let known = self.times.pop_front().flatten().or(self.next);
        block.pts = known.and_then(|at| at.rescale(clock, Rounding::Nearest));
        let start = block.pts.unwrap_or(Timestamp {
            ticks: 0,
            time_base: clock,
        });
        self.next = Some(Timestamp {
            ticks: start.ticks.saturating_add(frames as i64),
            time_base: clock,
        });
        self.output.push_back(block);
        Ok(())
    }

    fn decode(&mut self, packet: &Packet<Audio>) -> Result<(), Error> {
        let known = matches!(&self.state, Some(state)
            if Arc::ptr_eq(&state.stream, &packet.stream) || state.stream == packet.stream);
        if !known {
            self.configure(&packet.stream)?;
        }
        let time_base = packet.stream.time_base;
        let at = packet
            .timing
            .pts
            .map(|ticks| Timestamp { ticks, time_base });
        // The output clock depends on the packet, so check with the finest.
        let finest = TimeBase::from_sample_rate(NonZeroU32::MIN.saturating_add(95_999));
        if let Some(at) = at {
            at.rescale(finest, Rounding::Nearest)
                .filter(|at| at.ticks.unsigned_abs() <= 1 << 62)
                .ok_or(Error::Timestamp)?;
        }
        // The codec would stop working.
        if packet.data.is_empty() {
            return Err(Error::Damaged);
        }
        let input = sample(packet.data.len(), 0, 0, |to| {
            to.copy_from_slice(&packet.data)
        })?;
        if !self.transform.input(&input)? {
            // It never happened, because the output is always collected.
            return Err(Error::Damaged);
        }
        self.times.push_back(at);
        self.collect()
    }
}

impl Session for AacDecoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        if self.state.is_some() {
            self.transform.drain()?;
            self.collect()?;
        }
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.output.clear();
        self.times.clear();
        self.next = None;
        self.finished = false;
        if self.state.is_some() {
            self.transform.flush()?;
        }
        Ok(())
    }
}

impl Decoder for AacDecoder {
    type Media = Audio;
    type Frame = PcmBlock;

    /// Submit one access unit. The decoder of Windows hides most damage and
    /// returns some sound for the packet. After [Damaged](Error::Damaged) the
    /// next packets can still be decoded.
    fn send(&mut self, packet: Packet<Audio>) -> Result<(), SubmitError<Packet<Audio>, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(packet));
        }
        if !self.output.is_empty() {
            return Err(SubmitError::Full(packet));
        }
        let codec = &packet.stream.codec;
        if codec.codec != Aac::ID || codec.framing != FramingId("aac/raw") {
            return Err(SubmitError::Unsupported(packet));
        }
        match self.decode(&packet) {
            Ok(()) => Ok(()),
            Err(error) => Err(SubmitError::Failed(packet, error)),
        }
    }

    fn receive(&mut self) -> Result<Output<PcmBlock>, Error> {
        Ok(match self.output.pop_front() {
            Some(block) => Output::Ready(block),
            None if self.finished => Output::End,
            None => Output::NeedInput,
        })
    }
}

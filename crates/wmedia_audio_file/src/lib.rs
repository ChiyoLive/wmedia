#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod external;
#[cfg(feature = "flac_dec")]
mod flac;
#[cfg(feature = "mp3_dec")]
mod mp3;
mod pcm;

use external::External;
use std::{ops::Range, sync::Arc, task::Waker, time::Duration};
#[cfg(feature = "aac_dec")]
use wmedia_aac::{AudioSpecificConfig, Profile};
#[cfg(feature = "aac_dec")]
use wmedia_audio::aac::AacDecoder;
use wmedia_core::{
    AnyPacket, AnyStream, Audio, CodecId, Decoder, Output, Packet, PcmBlock, Rounding, Session,
    Speaker, StreamDesc, SubmitError, TimeBase, Timestamp,
};
use wmedia_format::demux::{Sample, Track};
#[cfg(feature = "opus_dec")]
use wmedia_opus::OpusDecoder;

/// Failure of one selected audio track. Other tracks and the reader are independent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// Only sound tracks can be selected.
    NotAudio,
    /// No decoder for this codec.
    Codec(CodecId),
    /// Recognized, but the implementation or build lacks the indicated capability.
    Unsupported(&'static str),
    /// Corrupt configuration or compressed packet.
    Damaged(&'static str),
    /// Missing time anchor or unrepresentable timestamp.
    Timestamp,
    /// Refused an excessive size before allocating.
    Limit(&'static str),
    /// The decoder from [FileDecoder::with_decoder] failed.
    /// [FileDecoder::decoder_error] tells why.
    Decoder,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAudio => f.write_str("expected an audio track"),
            Self::Codec(c) => write!(f, "unsupported audio codec {}", c.0),
            Self::Unsupported(s) => write!(f, "unsupported {s}"),
            Self::Damaged(s) => write!(f, "damaged {s}"),
            Self::Timestamp => f.write_str("missing or out-of-range audio timestamp"),
            Self::Limit(s) => write!(f, "audio limit exceeded ({s})"),
            Self::Decoder => f.write_str("the supplied audio decoder failed"),
        }
    }
}
impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

/// What the session kept from one decoded block, in output sample frames.
/// A block can lie wholly in preroll, producing no output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trim {
    /// Seconds per output sample frame.
    pub clock: TimeBase,
    /// Delay already subtracted from the packet position.
    pub delay: usize,
    /// Original length at its compensated position.
    pub decoded: Range<i64>,
    /// Intersection with the file and seek limits. No further trimming is needed.
    pub kept: Range<i64>,
}

enum Engine {
    #[cfg(feature = "flac_dec")]
    Flac,
    #[cfg(feature = "vorbis_dec")]
    Vorbis(Box<wmedia_vorbis::Decoder>),
    #[cfg(feature = "mp3_dec")]
    Mp3(Box<mp3::Decoder>),
    Pcm(pcm::Pcm),
    #[cfg(feature = "aac_dec")]
    Aac(Box<AacDecoder>, Vec<Speaker>),
    #[cfg(feature = "opus_dec")]
    Opus(Box<OpusDecoder>),
    External(Box<External>),
}

#[cfg(feature = "vorbis_dec")]
fn vorbis_error(e: wmedia_vorbis::Error) -> Error {
    match e {
        wmedia_vorbis::Error::Limit(s) => Error::Limit(s),
        wmedia_vorbis::Error::Unsupported(s) => Error::Unsupported(s),
        _ => Error::Damaged("Vorbis packet or header"),
    }
}

impl Engine {
    #[cfg_attr(not(feature = "aac_dec"), allow(unused_variables))]
    fn new(stream: &StreamDesc<Audio>, presentation: Option<&Range<i64>>) -> Result<Self> {
        let c = &stream.codec;
        match (c.codec.0, c.framing.0) {
            #[cfg(feature = "vorbis_dec")]
            ("vorbis", "vorbis/packet") => Ok(Self::Vorbis(Box::new(
                wmedia_vorbis::Decoder::new(&c.init_data).map_err(vorbis_error)?,
            ))),
            #[cfg(feature = "mp3_dec")]
            ("mp3", "mp3/frame") => Ok(Self::Mp3(Box::default())),
            #[cfg(feature = "flac_dec")]
            ("flac", "flac/frame") if c.init_data.len() == 34 => Ok(Self::Flac),
            ("pcm", _) => Ok(Self::Pcm(pcm::Pcm::new(stream)?)),
            #[cfg(feature = "aac_dec")]
            ("aac", "aac/raw") => {
                let config = AudioSpecificConfig::read(&c.init_data)
                    .map_err(|_| Error::Damaged("AAC configuration"))?;
                if config.profile() != Profile::Lc || config.frame_samples() != 1024 {
                    return Err(Error::Unsupported("AAC profile or frame size"));
                }
                if config.sbr().is_some() && !cfg!(feature = "he_aac_dec") {
                    return Err(Error::Unsupported("HE-AAC (enable the he_aac_dec feature)"));
                }
                let start = presentation.map_or(0, |range| range.start);
                let decoder = AacDecoder::new().with_noise_origin(start);
                Ok(Self::Aac(Box::new(decoder), config.speakers()))
            }
            #[cfg(feature = "opus_dec")]
            ("opus", "opus/packet") => {
                let decoder = OpusDecoder::new(stream.media)
                    .map_err(|_| Error::Unsupported("Opus layout"))?;
                Ok(Self::Opus(Box::new(decoder)))
            }
            (codec, _) => Err(match disabled(codec) {
                Some(reason) => Error::Unsupported(reason),
                None => Error::Codec(c.codec),
            }),
        }
    }

    fn is_mp3(&self) -> bool {
        match self {
            #[cfg(feature = "mp3_dec")]
            Self::Mp3(_) => true,
            _ => false,
        }
    }

    fn is_aac(&self) -> bool {
        match self {
            #[cfg(feature = "aac_dec")]
            Self::Aac(..) => true,
            Self::External(d) => d.is_aac(),
            _ => false,
        }
    }

    #[cfg_attr(not(feature = "mp3_dec"), allow(unused_variables))]
    fn decode(&mut self, packet: &Packet<Audio>, preroll: bool) -> Result<Option<PcmBlock>> {
        match self {
            #[cfg(feature = "vorbis_dec")]
            Self::Vorbis(decoder) => decoder.decode(&packet.data).map_err(vorbis_error),
            #[cfg(feature = "mp3_dec")]
            Self::Mp3(decoder) => decoder.decode(packet, preroll),
            #[cfg(feature = "flac_dec")]
            Self::Flac => flac::decode(packet).map(Some),
            Self::Pcm(pcm) => pcm.decode(packet).map(Some),
            #[cfg(feature = "aac_dec")]
            Self::Aac(d, _) => one(d.as_mut(), packet, "AAC access unit").map(Some),
            #[cfg(feature = "opus_dec")]
            Self::Opus(d) => one(d.as_mut(), packet, "Opus packet").map(Some),
            // Its sound comes later.
            Self::External(_) => Ok(None),
        }
    }

    fn delay(&self, output: Audio) -> usize {
        match self {
            #[cfg(feature = "aac_dec")]
            Self::Aac(d, _) => d.extension_delay(),
            Self::External(d) => d.delay(output),
            _ => 0,
        }
    }
}

/// What to enable for a codec whose decoder was left out.
fn disabled(codec: &str) -> Option<&'static str> {
    Some(match codec {
        "aac" if !cfg!(feature = "aac_dec") => "AAC (enable the aac_dec feature)",
        "flac" if !cfg!(feature = "flac_dec") => "FLAC (enable the flac_dec feature)",
        "mp3" if !cfg!(feature = "mp3_dec") => "MP3 (enable the mp3_dec feature)",
        "opus" if !cfg!(feature = "opus_dec") => "Opus (enable the opus_dec feature)",
        "vorbis" if !cfg!(feature = "vorbis_dec") => "Vorbis (enable the vorbis_dec feature)",
        _ => return None,
    })
}

#[cfg(any(feature = "aac_dec", feature = "opus_dec"))]
fn one<D: Decoder<Media = Audio, Frame = PcmBlock>>(
    d: &mut D,
    packet: &Packet<Audio>,
    what: &'static str,
) -> Result<PcmBlock> {
    d.send(packet.clone()).map_err(|e| match e {
        SubmitError::Unsupported(_) => Error::Unsupported(what),
        _ => Error::Damaged(what),
    })?;
    match d.receive() {
        Ok(Output::Ready(block)) => Ok(block),
        _ => Err(Error::Damaged(what)),
    }
}

const MONO: &[Speaker] = &[Speaker::FrontCenter];
const STEREO: &[Speaker] = &[Speaker::FrontLeft, Speaker::FrontRight];

/// A synchronous, one-slot file decoder. Feed all packets of the selected
/// track including preroll. Drain before retrying a rejected input.
pub struct FileDecoder {
    id: u32,
    stream: Arc<StreamDesc<Audio>>,
    engine: Engine,
    presentation: Option<Range<i64>>,
    target: Option<Timestamp>,
    extension_start: Option<Timestamp>,
    next: Option<Timestamp>,
    end: Option<Timestamp>,
    output: Option<PcmBlock>,
    trim: Option<Trim>,
    finished: bool,
    compensate: bool,
}

impl FileDecoder {
    /// Open the announced track, optionally discarding samples before a seek
    /// target on the packet timeline. Feed a fresh announcement after seeking.
    pub fn new(track: &Track, target: Option<Timestamp>) -> Result<Self> {
        let AnyStream::Audio(stream) = &track.stream else {
            return Err(Error::NotAudio);
        };
        let engine = Engine::new(stream, track.presentation.as_ref())?;
        Ok(Self::open(track, stream, target, engine))
    }

    /// Like [new](Self::new) with a decoder from elsewhere, for example of the
    /// operating system. It needs no decoder feature of this crate.
    ///
    /// The decoder returns at most one block for each packet, in the same
    /// order and with the timestamp of the packet, but possibly later. The
    /// sound of HE-AAC lags behind by the filter delay of the standard. This
    /// type then does the same as with its own decoders. Two things differ:
    /// - [last_trim](Self::last_trim) changes in [receive](Self::receive)
    ///   instead of [send](Self::send).
    /// - [receive](Self::receive) can return [Pending](Output::Pending) if the
    ///   decoder does.
    pub fn with_decoder<D>(track: &Track, target: Option<Timestamp>, decoder: D) -> Result<Self>
    where
        D: Decoder<Media = Audio, Frame = PcmBlock> + Send + 'static,
        D::Error: std::error::Error + Send + Sync + 'static,
    {
        let AnyStream::Audio(stream) = &track.stream else {
            return Err(Error::NotAudio);
        };
        let engine = Engine::External(Box::new(External::new(stream, decoder)?));
        Ok(Self::open(track, stream, target, engine))
    }

    fn open(
        track: &Track,
        stream: &Arc<StreamDesc<Audio>>,
        target: Option<Timestamp>,
        engine: Engine,
    ) -> Self {
        Self {
            id: track.id,
            stream: stream.clone(),
            engine,
            presentation: track.presentation.clone(),
            target,
            extension_start: None,
            next: None,
            end: None,
            output: None,
            trim: None,
            finished: false,
            compensate: true,
        }
    }

    /// The last failure of the decoder from [with_decoder](Self::with_decoder).
    pub fn decoder_error(&self) -> Option<&(dyn std::error::Error + Send + Sync + 'static)> {
        match &self.engine {
            Engine::External(d) => d.error.as_deref(),
            _ => None,
        }
    }

    /// Use this only when the file's edit already accounts for the decoder's
    /// extra SBR delay. No automatic inference from the size of an edit.
    pub fn with_sbr_delay_in_edit(mut self) -> Self {
        self.compensate = false;
        self
    }

    /// Speakers for the actual output, or None for an unknown channel layout.
    pub fn speakers(&self, media: Audio) -> Option<&[Speaker]> {
        match &self.engine {
            Engine::Pcm(p) if p.speakers.is_some() => p.speakers.as_deref(),
            #[cfg(feature = "aac_dec")]
            Engine::Aac(_, s) if s.len() == media.channels.get() as usize => Some(s),
            Engine::External(d) if d.speakers.len() == media.channels.get() as usize => {
                Some(&d.speakers)
            }
            _ => match media.channels.get() {
                1 => Some(MONO),
                2 => Some(STEREO),
                _ => None,
            },
        }
    }

    /// Sample coordinates of the last decoded block, including empty intersections.
    pub fn last_trim(&self) -> Option<&Trim> {
        self.trim.as_ref()
    }

    /// Reset the decoder for a new position without changing track configuration.
    pub fn restart(&mut self, target: Option<Timestamp>) -> Result<()> {
        self.reset()?;
        self.target = target;
        Ok(())
    }

    /// Submit just this track. Wrong IDs and configurations return the original sample.
    #[expect(
        clippy::result_large_err,
        reason = "return the original sample for retry without allocation"
    )]
    pub fn send(&mut self, sample: Sample) -> std::result::Result<(), SubmitError<Sample, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(sample));
        }
        if self.output.is_some() {
            return Err(SubmitError::Full(sample));
        }
        let AnyPacket::Audio(ref packet) = sample.packet else {
            return Err(SubmitError::Unsupported(sample));
        };
        if sample.track != self.id || (packet.stream != self.stream) {
            return Err(SubmitError::Unsupported(sample));
        }
        match self.submit(packet, sample.discard_padding_ns) {
            Ok(true) => Ok(()),
            Ok(false) => Err(SubmitError::Full(sample)),
            Err(e) => Err(SubmitError::Failed(sample, e)),
        }
    }

    /// Where the file ends the sound of a packet.
    fn end_of(&self, packet: &Packet<Audio>, at: Timestamp) -> Result<Option<Timestamp>> {
        // An MP4 sample table can shorten the last AAC access unit even without an edit.
        let Some(duration) = packet.timing.duration.filter(|_| self.engine.is_aac()) else {
            return Ok(None);
        };
        let time_base = self.stream.time_base;
        let ticks = at
            .rescale(time_base, Rounding::Nearest)
            .ok_or(Error::Timestamp)?
            .ticks
            .checked_add(i64::try_from(duration).map_err(|_| Error::Timestamp)?)
            .ok_or(Error::Timestamp)?;
        Ok(Some(Timestamp { ticks, time_base }))
    }

    /// Returns false if the decoder has no room.
    fn submit(&mut self, packet: &Packet<Audio>, padding: i64) -> Result<bool> {
        let time_base = self.stream.time_base;
        let at = packet
            .timing
            .pts
            .map(|ticks| Timestamp { ticks, time_base })
            .or(match &self.engine {
                Engine::External(d) => d.next,
                _ => self.next,
            })
            .ok_or(Error::Timestamp)?;
        let end = self.end_of(packet, at)?;
        if let Engine::External(d) = &mut self.engine {
            return d.send(packet, at, end, padding);
        }
        let preroll = self.engine.is_mp3()
            && at.ticks > 0
            && self
                .target
                .and_then(|t| t.rescale(time_base, Rounding::Floor))
                .is_some_and(|t| {
                    packet
                        .timing
                        .duration
                        .is_some_and(|n| t.ticks >= at.ticks && t.ticks.abs_diff(at.ticks) >= n)
                });
        let block = self.engine.decode(packet, preroll)?;
        self.trim = None;
        if let Some(block) = block {
            self.end = end;
            self.keep(block, at, padding)?;
        }
        Ok(true)
    }

    fn keep(&mut self, mut block: PcmBlock, at: Timestamp, padding: i64) -> Result<()> {
        let clock = TimeBase::from_sample_rate(block.media().sample_rate);
        let convert = |t: Timestamp| {
            t.rescale(clock, Rounding::Nearest)
                .map(|t| t.ticks)
                .ok_or(Error::Timestamp)
        };
        let delay = if self.compensate {
            self.engine.delay(block.media())
        } else {
            0
        };
        let raw = convert(at)?;
        let frames = block.frames() as i64;
        let next = raw.checked_add(frames).ok_or(Error::Timestamp)?;
        let b = raw.checked_sub(delay as i64).ok_or(Error::Timestamp)?;
        let e = next - delay as i64;
        let mut start = b;
        let mut end = e;
        if let Some(allowed) = &self.presentation {
            let tick = |ticks| {
                convert(Timestamp {
                    ticks,
                    time_base: self.stream.time_base,
                })
            };
            start = start.max(tick(allowed.start)?);
            end = end.min(tick(allowed.end)?);
        }
        if delay != 0 {
            // An implicit extension can first appear after ordinary LC blocks
            // have already been delivered. Do not re-emit their final samples.
            let origin = *self.extension_start.get_or_insert(at);
            start = start.max(convert(origin)?);
        }
        if let Some(t) = self.target {
            start = start.max(convert(t)?);
        }
        if let Some(t) = self.end {
            end = end.min(convert(t)?);
        }
        if padding != 0 {
            let pad = convert(Timestamp {
                ticks: padding,
                time_base: TimeBase::new(1, 1_000_000_000).unwrap(),
            })?;
            if pad > 0 {
                end = end.min(e.checked_sub(pad).ok_or(Error::Timestamp)?);
            } else {
                start = start.max(b.checked_sub(pad).ok_or(Error::Timestamp)?);
            }
        }
        start = start.min(e);
        end = end.max(start);
        self.next = Some(Timestamp {
            ticks: next,
            time_base: clock,
        });
        self.trim = Some(Trim {
            clock,
            delay,
            decoded: b..e,
            kept: start..end,
        });
        if start < end {
            if start != b || end != e {
                let range = (start - b) as usize..(end - b) as usize;
                let channels: Vec<_> = (0..block.media().channels.get() as usize)
                    .map(|c| &block.channel(c).unwrap()[range.clone()])
                    .collect();
                block = PcmBlock::from_planar(block.media(), &channels)
                    .ok_or(Error::Damaged("PCM layout"))?;
            }
            block.pts = Some(Timestamp {
                ticks: start,
                time_base: clock,
            });
            self.output = Some(block);
        }
        Ok(())
    }

    /// Return only valid PCM in its actual clock. After finish, keep calling until End.
    pub fn receive(&mut self) -> Result<Output<PcmBlock>> {
        if let Some(block) = self.output.take() {
            return Ok(Output::Ready(block));
        }
        while let Engine::External(d) = &mut self.engine {
            let decoded = match d.receive(self.compensate)? {
                Output::Ready(decoded) => decoded,
                Output::Pending => return Ok(Output::Pending),
                Output::NeedInput => return Ok(Output::NeedInput),
                Output::End => return Ok(Output::End),
            };
            self.end = decoded.end;
            self.keep(decoded.block, decoded.at, decoded.padding)?;
            if let Some(block) = self.output.take() {
                return Ok(Output::Ready(block));
            }
        }
        if !self.finished {
            return Ok(Output::NeedInput);
        }
        #[cfg(feature = "aac_dec")]
        if let Engine::Aac(d, _) = &mut self.engine
            && let Output::Ready(block) = d.receive().map_err(|_| Error::Damaged("AAC drain"))?
        {
            let at = block.pts.or(self.next).ok_or(Error::Timestamp)?;
            self.keep(block, at, 0)?;
            if let Some(block) = self.output.take() {
                return Ok(Output::Ready(block));
            }
        }
        Ok(Output::End)
    }
}

impl Session for FileDecoder {
    type Error = Error;

    fn finish(&mut self) -> Result<()> {
        match &mut self.engine {
            #[cfg(feature = "aac_dec")]
            Engine::Aac(d, _) => {
                let done = if self.compensate {
                    d.finish_with_tail()
                } else {
                    d.finish()
                };
                done.map_err(|_| Error::Damaged("AAC drain"))?;
            }
            #[cfg(feature = "opus_dec")]
            Engine::Opus(d) => d.finish().map_err(|_| Error::Damaged("Opus drain"))?,
            Engine::External(d) if !self.finished => d.finish(self.compensate)?,
            _ => {}
        }
        self.finished = true;
        Ok(())
    }

    fn reset(&mut self) -> Result<()> {
        match &mut self.engine {
            Engine::External(d) => d.reset()?,
            engine => *engine = Engine::new(&self.stream, self.presentation.as_ref())?,
        }
        self.finished = false;
        self.next = None;
        self.end = None;
        self.extension_start = None;
        self.target = None;
        self.output = None;
        self.trim = None;
        Ok(())
    }

    fn set_waker(&mut self, waker: &Waker) {
        if let Engine::External(d) = &mut self.engine {
            d.set_waker(waker);
        }
    }

    fn wait(&self, limit: Duration) -> bool {
        match &self.engine {
            Engine::External(d) => d.wait(limit),
            _ => false,
        }
    }
}

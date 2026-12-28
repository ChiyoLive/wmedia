//! Flash Video input. The file framing follows the Adobe FLV specification.
//! Enhanced audio and video tags use Veovera Enhanced RTMP v2.
mod config;
mod media;
mod reader;
mod script;
mod tag;

use super::{Error, Event, MAX_CONFIG, Result, TIME, Track, mapping, media::nanoseconds};
pub(super) use media::FlvFile;
use reader::{Reader, Tag};
use std::{collections::BTreeMap, sync::Arc};
use tag::{Header, Kind};
use wmedia_core::{AnyStream, Audio, Bytes, PacketTiming, TimeBase, Video};

fn base() -> TimeBase {
    TimeBase::new(1, 1000).unwrap()
}

/// Codec selector in either the original or the enhanced FLV tag header.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum FlvCodec {
    /// The four-bit video CodecID or audio SoundFormat.
    Legacy(u8),
    /// A four-character code in an enhanced tag header.
    FourCc([u8; 4]),
}

impl From<u8> for FlvCodec {
    fn from(value: u8) -> Self {
        Self::Legacy(value)
    }
}

impl From<[u8; 4]> for FlvCodec {
    fn from(value: [u8; 4]) -> Self {
        Self::FourCc(value)
    }
}

/// A mapping from an FLV sequence header to the representation of one packet.
pub trait FlvCodecMapping {
    /// Either [wmedia_core::Video] or [wmedia_core::Audio].
    type Media;
    /// A failure to interpret a configuration.
    type Error;

    /// Inspect the complete sequence-start tag body, including the codec
    /// selector. Legacy formats without a sequence header receive the first
    /// coded tag body. Use the supplied millisecond time base. Returning
    /// an error rejects this track without affecting the other one.
    /// Coded packets exclude FLV headers and composition offsets.
    fn stream_desc(
        &self,
        entry: Bytes,
        time_base: wmedia_core::TimeBase,
    ) -> std::result::Result<wmedia_core::StreamDesc<Self::Media>, Self::Error>;
}

type Mappings = BTreeMap<FlvCodec, Box<dyn Fn(Bytes) -> Result<AnyStream> + Send + Sync>>;

#[derive(Default)]
struct Channel {
    mappings: Mappings,
    state: State,
    /// Why the track cannot be read.
    reason: Option<&'static str>,
    /// Give the times of codecs without a mapping in nanoseconds. A file
    /// reader puts them on the codec clock.
    fine: bool,
    /// Only for a file that can be seeked in. It survives a reset.
    index: Option<Box<Index>>,
}

/// What a seek needs to know of a track.
#[derive(Default)]
struct Index {
    /// At the first packet. The state after a whole part of the file can
    /// already be a later one, or none after the end of the track.
    first: State,
    /// Places of the sequence headers that were seen, in order.
    starts: Vec<u64>,
}

impl Index {
    fn add(&mut self, place: u64) {
        if let Err(i) = self.starts.binary_search(&place) {
            self.starts.insert(i, place);
        }
    }
}

#[derive(Clone, Default)]
enum State {
    #[default]
    Empty,
    Unsupported,
    Waiting(FlvCodec),
    Active(FlvCodec, Track),
}

impl State {
    /// Whether nothing of the track can be delivered so far.
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty | Self::Unsupported)
    }
}

/// Reads one FLV file from successive chunks.
///
/// Video is track 1, audio is track 2. Packet times use milliseconds, as in
/// the file. [MediaReader](super::MediaReader) puts sound on its sample clock.
/// FLV does not supply sample durations. Audio and video share the same
/// unwrapped timestamp clock. A tag body is at most 16 MiB minus one byte.
#[derive(Default)]
pub struct FlvDemuxer {
    reader: Reader,
    video: Channel,
    audio: Channel,
    clock: Option<i64>,
    finished: bool,
}

impl FlvDemuxer {
    /// Start at the FLV file header.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register or replace a video mapping by legacy CodecID or FourCC.
    pub fn with_video_mapping(
        mut self,
        codec: impl Into<FlvCodec>,
        mapping: impl FlvCodecMapping<Media = Video> + Send + Sync + 'static,
    ) -> Self {
        self.video.mappings.insert(
            codec.into(),
            Box::new(move |entry| {
                let desc = mapping
                    .stream_desc(entry, base())
                    .map_err(|_| Error::Unsupported("FLV video mapping"))?;
                if desc.time_base != base() {
                    return Err(Error::Invalid("FLV mapping time base"));
                }
                Ok(AnyStream::Video(Arc::new(desc)))
            }),
        );
        self
    }

    /// Register or replace an audio mapping by legacy SoundFormat or FourCC.
    pub fn with_audio_mapping(
        mut self,
        codec: impl Into<FlvCodec>,
        mapping: impl FlvCodecMapping<Media = Audio> + Send + Sync + 'static,
    ) -> Self {
        self.audio.mappings.insert(
            codec.into(),
            Box::new(move |entry| {
                let desc = mapping
                    .stream_desc(entry, base())
                    .map_err(|_| Error::Unsupported("FLV audio mapping"))?;
                if desc.time_base != base() {
                    return Err(Error::Invalid("FLV mapping time base"));
                }
                Ok(AnyStream::Audio(Arc::new(desc)))
            }),
        );
        self
    }

    /// Consume a chunk. A tag becomes visible once its trailing size matches.
    pub fn push(&mut self, mut data: Bytes, mut emit: impl FnMut(Event)) -> Result<()> {
        if self.finished {
            return Err(Error::Finished);
        }
        while let Some(tag) = self.reader.next(&mut data)? {
            self.tag(&tag, &mut emit)?;
        }
        Ok(())
    }

    fn tag(&mut self, tag: &Tag, emit: &mut impl FnMut(Event)) -> Result<()> {
        let channel = if tag.video {
            &mut self.video
        } else {
            &mut self.audio
        };
        match channel.handle(tag, &mut self.clock, emit) {
            Err(Error::Unsupported(reason)) => {
                if !matches!(channel.state, State::Unsupported) {
                    emit(Event::Unsupported {
                        track: tag.track(),
                        reason,
                    });
                }
                channel.state = State::Unsupported;
                channel.reason = Some(reason);
                Ok(())
            }
            other => other,
        }
    }

    /// Check that the file ends on a complete tag boundary. Idempotent.
    pub fn finish(&mut self, _emit: impl FnMut(Event)) -> Result<()> {
        self.reader.finish()?;
        self.finished = true;
        Ok(())
    }

    /// Drop partial tags, clocks and descriptions. Keep registered mappings.
    pub fn reset(&mut self) {
        self.reader = Reader::default();
        self.audio.state = State::Empty;
        self.video.state = State::Empty;
        self.clock = None;
        self.finished = false;
    }
}

impl Tag {
    fn track(&self) -> u32 {
        if self.video { 1 } else { 2 }
    }
}

impl Channel {
    fn handle(
        &mut self,
        tag: &Tag,
        clock: &mut Option<i64>,
        emit: &mut impl FnMut(Event),
    ) -> Result<()> {
        let Some(header) = Header::read(tag)? else {
            return Ok(());
        };
        let codec = header.codec;
        match header.kind {
            Kind::End => {
                self.state = State::Empty;
                return Ok(());
            }
            Kind::Channels => {
                // Enhanced RTMP sends a separate channel layout. AAC and
                // OpusHead already describe their channel count. An empty
                // Opus sequence start may rely on this tag alone.
                if let State::Waiting(c) = self.state
                    && c == codec
                    && c == config::OPUS
                {
                    let count = *tag
                        .body
                        .get(header.offset + 1)
                        .ok_or(Error::Invalid("FLV channel count"))?;
                    let stream = config::opus_channels(count)?;
                    self.announce(tag, codec, stream, emit)?;
                }
                return Ok(());
            }
            Kind::Start => {
                let init = &tag.body[header.offset..];
                if self.is_blank(codec, init.len() as u64) {
                    return Ok(());
                }
                if let Some(index) = &mut self.index {
                    index.add(tag.place);
                }
                if init.len() > MAX_CONFIG {
                    return Err(Error::Limit("FLV configuration"));
                }
                let stream = if let Some(map) = self.mappings.get(&codec) {
                    // A sequence header can be a tiny slice of an entire file.
                    Some(map(Bytes::copy_from_slice(&tag.body))?)
                } else {
                    config::sequence(tag.video, codec, init)?
                };
                if let Some(stream) = stream {
                    self.announce(tag, codec, stream, emit)?;
                } else {
                    self.state = State::Waiting(codec);
                }
                return Ok(());
            }
            Kind::Unframed if !matches!(self.state, State::Active(c, _) if c == codec) => {
                let map = self
                    .mappings
                    .get(&codec)
                    .ok_or(Error::Unsupported("legacy FLV codec"))?;
                self.announce(tag, codec, map(tag.body.clone())?, emit)?;
            }
            Kind::Frame if matches!(self.state, State::Unsupported) => return Ok(()),
            Kind::Unframed | Kind::Frame => {}
        }
        let data = tag.body.slice(header.offset..);
        if data.is_empty() {
            return Err(Error::Invalid("empty FLV coded frame"));
        }
        if let State::Waiting(c) = self.state
            && c == codec
        {
            if !header.key {
                return Ok(());
            }
            let stream = config::first_frame(codec, &data)?;
            self.announce(tag, codec, stream, emit)?;
        }
        let track = match &self.state {
            State::Active(c, track) if *c == codec => track,
            _ if matches!(codec, FlvCodec::FourCc(_)) => {
                return Err(Error::Unsupported("missing enhanced FLV sequence header"));
            }
            _ => return Err(Error::Invalid("missing FLV sequence header")),
        };
        // A single clock handles interleaving at the 32-bit wrap boundary.
        // Metadata and sequence headers often use zero and must not move it.
        let dts = match *clock {
            None => i64::from(tag.timestamp),
            Some(last) => {
                let delta = tag.timestamp.wrapping_sub(last as u32) as i32;
                last.checked_add(i64::from(delta)).ok_or(TIME)?
            }
        };
        *clock = Some(dts);
        let unit = if self.is_fine(codec) { 1_000_000 } else { 1 };
        let time = |ms: i64| ms.checked_mul(unit).ok_or(TIME);
        let timing = PacketTiming {
            dts: Some(time(dts)?),
            pts: Some(time(dts.checked_add(header.cts).ok_or(TIME)?)?),
            duration: None,
        };
        emit(Event::Packet(track.sample(data, timing, header.key)));
        if let Some(index) = &mut self.index
            && matches!(index.first, State::Empty)
        {
            index.first = self.state.clone();
        }
        Ok(())
    }

    /// Whether a sequence header says nothing. FFmpeg writes such a one if it
    /// learns the configuration of AAC only from the first packet, and then
    /// the real one before that packet.
    fn is_blank(&self, codec: FlvCodec, len: u64) -> bool {
        len == 0 && config::is_aac(codec) && !self.mappings.contains_key(&codec)
    }

    fn is_fine(&self, codec: FlvCodec) -> bool {
        self.fine && !self.mappings.contains_key(&codec)
    }

    fn announce(
        &mut self,
        tag: &Tag,
        codec: FlvCodec,
        mut stream: AnyStream,
        emit: &mut impl FnMut(Event),
    ) -> Result<()> {
        if let AnyStream::Audio(stream) = &mut stream
            && self.is_fine(codec)
        {
            Arc::make_mut(stream).time_base = nanoseconds();
        }
        if let State::Active(c, track) = &self.state
            && *c == codec
        {
            let same = match (&track.stream, &stream) {
                (AnyStream::Video(a), AnyStream::Video(b)) => a == b,
                (AnyStream::Audio(a), AnyStream::Audio(b)) => a == b,
                _ => false,
            };
            if same {
                return Ok(());
            }
        }
        let track = Track::from_entry(tag.track(), stream)?;
        emit(Event::Track(track.clone()));
        self.state = State::Active(codec, track);
        Ok(())
    }
}

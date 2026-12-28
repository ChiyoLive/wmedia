//! One reader for all file formats. It finds out what a file contains and
//! where to continue after a seek. The demuxers do the actual reading.
#[cfg(feature = "mp4_demux")]
use super::Mp4Demuxer;
use super::{Error, Event, Result, Track};
#[cfg(feature = "flv_demux")]
use super::{FlvDemuxer, flv::FlvFile};
#[cfg(feature = "mkv_demux")]
use super::{MatroskaDemuxer, matroska::MatroskaFile};
#[cfg(feature = "mpeg_ts_demux")]
use super::{
    MpegTsDemuxer,
    mpeg_ts::{self, MpegTsFile},
};
use std::ops::Range;
use wmedia_core::{AnyStream, Bytes, Rounding, TimeBase, Timestamp};

/// Bytes to ask for while looking through a file.
pub(super) const CHUNK: u64 = 64 << 10;

/// The format of a file, recognized by its content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Format {
    /// Ogg with a single logical stream.
    Ogg,
    /// MPEG Audio Layer III.
    Mp3,
    /// Native FLAC.
    Flac,
    /// RIFF/WAVE.
    Wave,
    /// MP4 or QuickTime MOV with one index for the whole file.
    Mp4,
    /// MP4 in fragments that have an index each.
    FragmentedMp4,
    /// Matroska or WebM.
    Matroska,
    /// Flash Video.
    Flv,
    /// MPEG transport stream, also with 192 or 204 bytes per packet.
    MpegTs,
}

/// Next action of a reader.
#[derive(Debug)]
pub enum Step {
    /// Supply a window containing this half-open absolute byte range.
    Read(Range<u64>),
    /// One complete track or packet notification.
    Event(Event),
    /// All available samples have been returned.
    End,
}

/// Where a length comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Precision {
    /// The times of the samples.
    Exact,
    /// A field of the file. It has not been compared with the samples.
    Declared,
    /// Calculated from times at the start and the end. A gap or a jump of the
    /// clock between them makes it wrong.
    Estimated,
}

/// How long something plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Length {
    /// Number of ticks.
    pub ticks: u64,
    /// Seconds per tick.
    pub time_base: TimeBase,
    /// How far to trust it.
    pub precision: Precision,
}

impl Length {
    /// Rounded to the nearest nanosecond.
    pub fn duration(self) -> std::time::Duration {
        let ticks = i64::try_from(self.ticks).unwrap_or(i64::MAX);
        let ns = (self.time_base).rescale(ticks, nanoseconds(), Rounding::Nearest);
        std::time::Duration::from_nanos(ns.unwrap_or(i64::MAX) as u64)
    }
}

/// Whether [MediaReader::seek] works. Going back to the start always does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekState {
    /// To any time.
    Ready,
    /// The file has no index that can be used. [MediaReader::scan] makes one.
    NeedsScan,
    /// Only to the start.
    Unsupported,
}

/// What a file contains.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct MediaInfo {
    /// The format.
    pub format: Format,
    /// The earliest time at which something is shown or heard, on the clock
    /// of the packets. Samples before it only prepare a decoder.
    pub start: Option<Timestamp>,
    /// Playing time from `start` on. None is unknown.
    pub duration: Option<Length>,
    /// Whether seeking works now.
    pub seek: SeekState,
    /// All tracks, also those that cannot be read.
    pub tracks: Vec<TrackInfo>,
}

/// A container's codec identifier, including those without a decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CodecTag {
    /// First MP4 sample entry type.
    Mp4([u8; 4]),
    /// WAVE format tag or the tag inside an extensible format.
    Wave(u16),
}

impl std::fmt::Display for CodecTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mp4(bytes) => write!(f, "{}", bytes.escape_ascii()),
            Self::Wave(tag) => write!(f, "0x{tag:04x}"),
        }
    }
}

/// What a track carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    /// Pictures.
    Video,
    /// Sound.
    Audio,
    /// Something else, or not known.
    Other,
}

/// The stream of a track as far as it is known.
#[derive(Clone, Debug)]
pub enum Description {
    /// As in the latest [Event::Track].
    Known(Track),
    /// The track cannot be read, with the reason.
    Unsupported(&'static str),
    /// Nothing of it has been found yet. An [Event::Track] or
    /// [Event::Unsupported] can follow.
    Pending,
}

/// What the file says about a track. None is unknown.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct TrackInfo {
    /// As in [Track::id].
    pub id: u32,
    /// Pictures or sound.
    pub kind: TrackKind,
    /// Codec, size, sample rate, channels, time base and valid range.
    pub description: Description,
    /// Original file identifier, when available, even for unsupported codecs.
    pub codec_tag: Option<CodecTag>,
    /// Name as it is in the file. FFmpeg writes names such as `SoundHandler`
    /// if there is none.
    pub name: Option<String>,
    /// Language code as it is in the file.
    pub language: Option<String>,
    /// The file wants the track to be used. In MP4 several tracks can be
    /// enabled. Recordings of this crate enable the picture and the default
    /// sound track.
    pub enabled: Option<bool>,
    /// The file prefers the track. MP4 only has `enabled`.
    pub default: Option<bool>,
    /// Tracks of the same group replace each other. Only MP4 has groups.
    pub group: Option<u16>,
    /// The first valid time.
    pub start: Option<Timestamp>,
    /// Playing time from `start` on.
    pub duration: Option<Length>,
    /// Clockwise rotation for display in degrees: 0, 90, 180 or 270. None if
    /// the file asks for another transformation, too.
    pub rotation: Option<u16>,
    /// Average pictures per second as a fraction.
    pub frame_rate: Option<(u32, u32)>,
}

impl TrackInfo {
    pub(super) fn new(id: u32, kind: TrackKind, description: Description) -> Self {
        Self {
            id,
            kind,
            description,
            codec_tag: None,
            name: None,
            language: None,
            enabled: None,
            default: None,
            group: None,
            start: None,
            duration: None,
            rotation: None,
            frame_rate: None,
        }
    }

    /// The stream, if the track can be read.
    pub fn track(&self) -> Option<&Track> {
        match &self.description {
            Description::Known(track) => Some(track),
            _ => None,
        }
    }

    /// Set start and duration from valid times in ticks.
    pub(super) fn set_span(&mut self, span: Option<Span>, base: TimeBase, precision: Precision) {
        let Some(span) = span else { return };
        self.start = Some(Timestamp {
            ticks: span.start,
            time_base: base,
        });
        self.duration = span.end.and_then(|end| {
            Some(Length {
                ticks: u64::try_from(end.checked_sub(span.start)?).ok()?,
                time_base: base,
                precision,
            })
        });
    }
}

/// First valid time and end.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Span {
    pub start: i64,
    pub end: Option<i64>,
}

impl MediaInfo {
    /// Start and duration follow from the tracks.
    pub(super) fn new(format: Format, seek: SeekState, tracks: Vec<TrackInfo>) -> Self {
        let mut info = Self {
            format,
            start: None,
            duration: None,
            seek,
            tracks,
        };
        let starts = info.tracks.iter().filter_map(|t| t.start.and_then(ns_of));
        let Some(start) = starts.min() else {
            return info;
        };
        info.start = Some(Timestamp {
            ticks: start,
            time_base: nanoseconds(),
        });
        let last = info.tracks.iter().filter_map(|t| {
            let (from, length) = (t.start?, t.duration?);
            let ticks = from.ticks.checked_add(i64::try_from(length.ticks).ok()?)?;
            Some((ns_of(Timestamp { ticks, ..from })?, length.precision))
        });
        if let Some((end, precision)) = last.max_by_key(|&(end, _)| end) {
            info.set_end(end, precision);
        }
        info
    }

    /// End of the file in nanoseconds.
    pub(super) fn set_end(&mut self, end: i64, precision: Precision) {
        let start = self.start.map_or(0, |t| t.ticks);
        self.duration = (end.checked_sub(start))
            .and_then(|n| u64::try_from(n).ok())
            .map(|ticks| Length {
                ticks,
                time_base: nanoseconds(),
                precision,
            });
    }
}

pub(super) fn nanoseconds() -> TimeBase {
    TimeBase::new(1, 1_000_000_000).unwrap()
}

pub(super) fn ns_of(time: Timestamp) -> Option<i64> {
    Some(time.rescale(nanoseconds(), Rounding::Nearest)?.ticks)
}

/// The bytes at hand.
#[derive(Clone, Copy)]
pub(super) struct Input<'a> {
    pub offset: u64,
    pub data: &'a Bytes,
    pub size: u64,
    /// Windows from before in the same step.
    pub recent: &'a [Window],
    /// How much to ask for where the needed length is not known yet.
    pub chunk: u64,
}

/// Bytes of the file and their position.
pub(super) type Window = (u64, Bytes);

/// A step starts again after each read. If it needs places that are far apart,
/// it has to see all of them at once, or it asks for them in turn forever. The
/// longest one looks at a picture and at the configurations of two tracks.
const RECENT: usize = 4;

/// Why a step did not finish. After a read it starts again and goes on.
pub(super) enum Stop {
    Read(Range<u64>),
    Fail(Error),
}

impl From<Error> for Stop {
    fn from(e: Error) -> Self {
        Self::Fail(e)
    }
}

pub(super) type Reads<T> = std::result::Result<T, Stop>;

fn window(offset: u64, data: &Bytes, range: &Range<u64>) -> Option<Bytes> {
    if range.is_empty() {
        return Some(Bytes::new());
    }
    let start = usize::try_from(range.start.checked_sub(offset)?).ok()?;
    let end = usize::try_from(range.end.checked_sub(offset)?).ok()?;
    (end <= data.len()).then(|| data.slice(start..end))
}

impl Input<'_> {
    /// All bytes from the start of this range on, if the range is at hand.
    fn find(&self, range: &Range<u64>) -> Option<Bytes> {
        let recent = self.recent.iter().rev().map(|(at, data)| (*at, data));
        let mut windows = [(self.offset, self.data)].into_iter().chain(recent);
        windows.find_map(|(offset, data)| {
            window(offset, data, range)?;
            Some(data.slice((range.start - offset) as usize..))
        })
    }

    /// These bytes and no others.
    pub fn get(&self, range: Range<u64>) -> Reads<Bytes> {
        if range.end > self.size {
            return Err(Error::Truncated.into());
        }
        if range.is_empty() {
            return Ok(Bytes::new());
        }
        match self.find(&range) {
            Some(data) => Ok(data.slice(..(range.end - range.start) as usize)),
            None => Err(Stop::Read(range)),
        }
    }

    /// All bytes at hand from `at` on, but at least `least` of them.
    pub fn ahead(&self, at: u64, least: u64) -> Reads<Bytes> {
        let needed = at..at.checked_add(least).ok_or(Error::Truncated)?;
        if needed.end > self.size {
            return Err(Error::Truncated.into());
        }
        if needed.is_empty() {
            return Ok(Bytes::new());
        }
        self.find(&needed).ok_or_else(|| {
            let end = needed.end.max(at.saturating_add(self.chunk)).min(self.size);
            Stop::Read(at..end)
        })
    }
}

/// How [MediaReader] uses a demuxer. Each call that needs bytes returns
/// [Stop::Read] and is repeated with them.
pub(super) trait Container {
    /// Read what [Self::info] tells.
    fn open(&mut self, input: Input<'_>) -> Reads<()>;
    fn info(&self) -> MediaInfo;
    /// The next event, or none at the end.
    fn next(&mut self, input: Input<'_>) -> Reads<Option<Event>>;
    /// Go to the start.
    fn rewind(&mut self) -> Result<()>;
    /// Go to a time after the start. The index is there.
    fn seek(&mut self, time: Timestamp) -> Result<()>;
    /// Make an index.
    fn scan(&mut self, input: Input<'_>) -> Reads<()>;
}

/// Samples of sound that a decoder needs before a time, in nanoseconds. All
/// packets that start later than that before the time are delivered.
pub(super) fn sound_before(track: &Track) -> i64 {
    let AnyStream::Audio(stream) = &track.stream else {
        return 0;
    };
    const MS: i64 = 1_000_000;
    let packets = match stream.codec.codec.0 {
        "aac" => wmedia_aac::AudioSpecificConfig::read(&stream.codec.init_data).map(|c| {
            // The packet at that time and the one before. With SBR its delay
            // reaches into one more.
            let count = if c.sbr().is_some() || c.core_rate().get() <= 24_000 {
                3
            } else {
                2
            };
            let samples = i64::from(c.frame_samples()) * count;
            samples * 1000 * MS / i64::from(c.core_rate().get())
        }),
        // RFC 7845 asks for 80 ms. A packet has up to 120.
        "opus" => Ok(200 * MS),
        _ => Ok(100 * MS),
    };
    // Times in milliseconds are rounded.
    packets.unwrap_or(100 * MS) + MS
}

/// Reads any supported file.
///
/// It needs the size of the file and asks for ranges of it, like
/// [Mp4Demuxer]. The first event is [Event::Info]. From then on [Self::info]
/// tells what the file contains, and packets follow.
///
/// For live input without a size use the demuxer of the format.
pub struct MediaReader {
    size: u64,
    phase: Phase,
    info: Option<MediaInfo>,
    /// What the unfinished step has read.
    recent: Vec<Window>,
    demuxer: Option<Demuxer>,
    #[cfg(feature = "mp4_demux")]
    mp4: Mp4Demuxer,
    #[cfg(feature = "mkv_demux")]
    matroska: MatroskaFile,
    #[cfg(feature = "flv_demux")]
    flv: FlvFile,
    #[cfg(feature = "mpeg_ts_demux")]
    ts: MpegTsFile,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Open,
    Play,
    Scan,
}

enum Demuxer {
    Audio(Box<dyn Container + Send + Sync>),
    #[cfg(feature = "mp4_demux")]
    Mp4,
    #[cfg(feature = "mkv_demux")]
    Matroska,
    #[cfg(feature = "flv_demux")]
    Flv,
    #[cfg(feature = "mpeg_ts_demux")]
    MpegTs,
}

impl MediaReader {
    /// Start with a file of this size.
    pub fn new(size: u64) -> Self {
        Self {
            size,
            phase: Phase::Open,
            info: None,
            recent: Vec::new(),
            demuxer: None,
            #[cfg(feature = "mp4_demux")]
            mp4: Mp4Demuxer::new(size),
            #[cfg(feature = "mkv_demux")]
            matroska: MatroskaFile::default(),
            #[cfg(feature = "flv_demux")]
            flv: FlvFile::default(),
            #[cfg(feature = "mpeg_ts_demux")]
            ts: MpegTsFile::default(),
        }
    }

    /// Change the settings for MP4, for example its mappings.
    #[cfg(feature = "mp4_demux")]
    pub fn with_mp4(mut self, set: impl FnOnce(Mp4Demuxer) -> Mp4Demuxer) -> Self {
        self.mp4 = set(self.mp4);
        self
    }

    /// Change the settings for Matroska and WebM.
    #[cfg(feature = "mkv_demux")]
    pub fn with_matroska(mut self, set: impl FnOnce(MatroskaDemuxer) -> MatroskaDemuxer) -> Self {
        self.matroska.demuxer = set(self.matroska.demuxer);
        self
    }

    /// Change the settings for FLV.
    #[cfg(feature = "flv_demux")]
    pub fn with_flv(mut self, set: impl FnOnce(FlvDemuxer) -> FlvDemuxer) -> Self {
        self.flv.demuxer = set(self.flv.demuxer);
        self
    }

    /// Change the settings for MPEG-TS, for example the program.
    #[cfg(feature = "mpeg_ts_demux")]
    pub fn with_mpeg_ts(mut self, set: impl FnOnce(MpegTsDemuxer) -> MpegTsDemuxer) -> Self {
        self.ts.demuxer = set(std::mem::take(&mut self.ts.demuxer));
        self
    }

    fn container(&mut self, input: Input<'_>) -> Reads<&mut dyn Container> {
        let demuxer = match self.demuxer.take() {
            Some(demuxer) => demuxer,
            None => recognize(input)?,
        };
        Ok(match self.demuxer.insert(demuxer) {
            Demuxer::Audio(reader) => reader.as_mut(),
            #[cfg(feature = "mp4_demux")]
            Demuxer::Mp4 => &mut self.mp4,
            #[cfg(feature = "mkv_demux")]
            Demuxer::Matroska => &mut self.matroska,
            #[cfg(feature = "flv_demux")]
            Demuxer::Flv => &mut self.flv,
            #[cfg(feature = "mpeg_ts_demux")]
            Demuxer::MpegTs => &mut self.ts,
        })
    }

    /// Go on until an event, a request for bytes or the end. Begin with an
    /// empty window or the whole file. On [Step::Read] call again with at
    /// least the requested bytes, on [Step::Event] with the same window.
    pub fn poll(&mut self, offset: u64, data: &Bytes) -> Result<Step> {
        let mut recent = std::mem::take(&mut self.recent);
        let input = Input {
            offset,
            data,
            size: self.size,
            recent: &recent,
            chunk: CHUNK,
        };
        match self.step(input) {
            Ok(Some(event)) => Ok(Step::Event(event)),
            Ok(None) => Ok(Step::End),
            Err(Stop::Fail(error)) => Err(error),
            Err(Stop::Read(range)) => {
                if recent.len() == RECENT {
                    recent.remove(0);
                }
                recent.push((offset, data.clone()));
                self.recent = recent;
                Ok(Step::Read(range))
            }
        }
    }

    fn step(&mut self, input: Input<'_>) -> Reads<Option<Event>> {
        let phase = self.phase;
        let container = self.container(input)?;
        match phase {
            Phase::Open => container.open(input)?,
            Phase::Scan => container.scan(input)?,
            Phase::Play => {
                let event = container.next(input)?;
                self.update(event.as_ref());
                return Ok(event);
            }
        }
        self.info = Some(container.info());
        self.phase = Phase::Play;
        Ok(Some(Event::Info))
    }

    /// Descriptions can change on the way.
    fn update(&mut self, event: Option<&Event>) {
        let (id, description) = match event {
            Some(Event::Track(track)) => (track.id, Description::Known(track.clone())),
            Some(&Event::Unsupported { track, reason }) => {
                (track, Description::Unsupported(reason))
            }
            _ => return,
        };
        let Some(info) = &mut self.info else { return };
        let kind = match &description {
            Description::Known(track) => match track.stream {
                AnyStream::Video(_) => TrackKind::Video,
                AnyStream::Audio(_) => TrackKind::Audio,
            },
            _ => TrackKind::Other,
        };
        if let Some(known) = info.tracks.iter_mut().find(|t| t.id == id) {
            known.description = description;
            if kind != TrackKind::Other {
                known.kind = kind;
            }
        } else {
            info.tracks.push(TrackInfo::new(id, kind, description));
        }
    }

    /// What the file contains, from [Event::Info] on. To learn only this,
    /// stop there. Later [Event::Track] and [Event::Unsupported] change the
    /// descriptions.
    pub fn info(&self) -> Option<&MediaInfo> {
        self.info.as_ref()
    }

    /// Continue at a time on the clock of the packets. It needs
    /// [Self::info] and, except for the start, [SeekState::Ready].
    ///
    /// Each picture track starts with the last random access picture at or
    /// before the time, or with the first one. Sound starts early enough for
    /// the decoder to be ready at that picture, or at the time itself without
    /// a picture. Reset the decoders, feed them everything and leave out what
    /// comes before the time. All tracks that can be read are announced again.
    ///
    /// The index of the file decides where pictures start. H.264 with open
    /// GOPs can have places in it that are no IDR picture. Such a packet is
    /// delivered without its `random_access` flag.
    pub fn seek(&mut self, time: Timestamp) -> Result<()> {
        let info = (self.info.as_ref()).ok_or(Error::Unsupported("seek before the media info"))?;
        let at = ns_of(time).ok_or(super::TIME)?;
        let first = info.start.is_none_or(|start| at <= start.ticks);
        match info.seek {
            _ if first => {}
            SeekState::Ready => {}
            SeekState::NeedsScan => return Err(Error::NeedsScan),
            SeekState::Unsupported => return Err(Error::Unsupported("seek in this file")),
        }
        self.phase = Phase::Play;
        let nowhere = Input {
            offset: 0,
            data: &Bytes::new(),
            size: self.size,
            recent: &[],
            chunk: CHUNK,
        };
        let Ok(container) = self.container(nowhere) else {
            return Err(Error::Unsupported("seek before the media info"));
        };
        if first {
            container.rewind()
        } else {
            container.seek(time)
        }
    }

    /// Look through the whole file to make an index, if it has none. It can
    /// take long, so the application decides. [Self::poll] then asks for
    /// ranges and returns [Event::Info] when the index is there. The duration
    /// is known then, too. Reading goes on at the start, or after a
    /// [Self::seek], which also ends an unfinished scan.
    ///
    /// Large samples are left out, but formats without an index for each
    /// fragment have to be read almost completely. A recording that was
    /// interrupted is indexed up to its last complete part. Reading it still
    /// ends with [Error::Truncated].
    pub fn scan(&mut self) -> Result<()> {
        match self.info.as_ref().map(|info| info.seek) {
            Some(SeekState::NeedsScan) => self.phase = Phase::Scan,
            Some(_) => {}
            None => return Err(Error::Unsupported("scan before the media info")),
        }
        Ok(())
    }
}

// A reader, or an error that names the feature to enable for it.
macro_rules! compiled {
    ($feature:tt, $name:literal, $reader:expr) => {{
        #[cfg(feature = $feature)]
        let reader: $crate::demux::Result<_> = Ok($reader);
        #[cfg(not(feature = $feature))]
        let reader: $crate::demux::Result<_> = Err($crate::demux::Error::Unsupported(concat!(
            $name,
            " (enable the ",
            $feature,
            " feature)"
        )));
        reader
    }};
}
pub(super) use compiled;

/// Prefer the content to the name of a file.
fn recognize(input: Input<'_>) -> Reads<Demuxer> {
    let data = input.ahead(0, input.size.min(1024))?;
    if let Some(reader) = super::audio::recognize(&data)? {
        return Ok(Demuxer::Audio(reader));
    }
    if matches!(
        data.get(4..8),
        Some(b"ftyp" | b"styp" | b"moov" | b"mdat" | b"wide" | b"free" | b"skip")
    ) {
        return Ok(compiled!("mp4_demux", "MP4", Demuxer::Mp4)?);
    }
    if data.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return Ok(compiled!("mkv_demux", "Matroska", Demuxer::Matroska)?);
    }
    if data.starts_with(b"FLV") {
        return Ok(compiled!("flv_demux", "FLV", Demuxer::Flv)?);
    }
    // It can begin in the middle of a packet.
    #[cfg(feature = "mpeg_ts_demux")]
    if mpeg_ts::find_packet(&data).is_some_and(|(at, size)| at < size) {
        return Ok(Demuxer::MpegTs);
    }
    Err(Error::Unsupported("file format").into())
}

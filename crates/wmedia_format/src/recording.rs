#[cfg(feature = "flv_mux")]
use crate::flv;
use crate::{
    Checkpoint, Journal, TrackId,
    journal::{Event, Log},
    mp4::{self, SOUND_INDEX, UNIT_SAMPLES},
};
use std::{num::NonZeroU32, ops::Range, sync::Arc, time::Duration};
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_core::{
    Audio, Bytes, CodecId, CodecParameters, FramingId, Packet, Rounding, StreamDesc, TimeBase,
    Timestamp, Video,
};
use wmedia_h264::avc::AvcConfig;

const UNIT: i64 = UNIT_SAMPLES as i64;
/// How far a sound unit may be from its place in flat MP4. A clock coarser
/// than the samples rounds the first unit and each later one.
const SLACK: u64 = 1;

/// Output layout for a single recording. Those whose feature is not enabled
/// are missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Container {
    /// One complete fragment per accepted access unit.
    #[cfg(feature = "mp4_mux")]
    FragmentedMp4,
    /// Append sample data immediately and write the sample index on finish.
    #[cfg(feature = "mp4_mux")]
    Mp4,
    /// AVC and AAC sequence headers followed by timestamped tags.
    #[cfg(feature = "flv_mux")]
    Flv,
}

/// What a container can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// Most sound tracks. None leaves it to the size of the index.
    pub audio_tracks: Option<u32>,
    /// [Recording::add_audio] also works after the first picture.
    pub add_while_recording: bool,
    /// Sound starts and ends on the given sample. Other containers keep or
    /// drop whole units.
    pub exact_range: bool,
    /// Tracks have names and one of them is the default.
    pub names: bool,
    /// [Recording::with_journal] makes an interrupted file recoverable.
    pub journal: bool,
}

impl Container {
    /// What this container can do.
    pub fn capabilities(self) -> Capabilities {
        Capabilities {
            audio_tracks: self.is_flv().then_some(1),
            add_while_recording: self.is_flat(),
            exact_range: self.is_flat(),
            names: !self.is_flv(),
            journal: self.is_flat(),
        }
    }

    /// MP4 with one index.
    fn is_flat(self) -> bool {
        match self {
            #[cfg(feature = "mp4_mux")]
            Self::Mp4 => true,
            #[allow(unreachable_patterns)]
            _ => false,
        }
    }

    fn is_flv(self) -> bool {
        match self {
            #[cfg(feature = "flv_mux")]
            Self::Flv => true,
            #[allow(unreachable_patterns)]
            _ => false,
        }
    }
}

/// Rejected input leaves the recording as it was, so later input still works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuxError {
    /// Unsupported codec, sample layout or malformed configuration.
    Unsupported,
    /// The container cannot do this. See [Container::capabilities].
    Container,
    /// A track name contains a zero character.
    Name,
    /// Start a new recording for this stream configuration.
    ConfigurationChanged,
    /// Missing or non-monotonic decode time, negative composition delay or timestamp overflow.
    Timestamp,
    /// Container field or index size limit exceeded. What is there can still
    /// be finished.
    Limit,
    /// No picture has started the recording yet.
    NotStarted,
    /// A journal must begin before the first picture, [Recording::checkpoint]
    /// needs one, and [Recording::finish] needs an index in memory.
    Journal,
    /// Something about one sound track.
    Track {
        /// The track.
        track: TrackId,
        /// What is wrong.
        reason: TrackError,
    },
}

/// Why a sound track rejected something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackError {
    /// No sound track has this number.
    Unknown,
    /// The track has ended.
    Ended,
    /// This earlier track is already the default.
    AlreadyDefault,
    /// Not a raw access unit of 1024 samples.
    Unsupported,
    /// The packet belongs to another stream configuration. End the track and
    /// add a new one.
    ConfigurationChanged,
    /// Missing or non-monotonic time, or overflow.
    Timestamp,
    /// The packet does not follow the one before. Positions count samples in
    /// the clock of the packets. Send the missing units or end the track.
    Discontinuity {
        /// Where the next unit starts.
        expected: i64,
        /// Where the packet starts.
        actual: i64,
    },
    /// The end lies after the last valid sample. Send the missing units first.
    EndNotCovered {
        /// End of the last unit, or start of the valid range if no unit
        /// reaches into it. The track can end here.
        covered: i64,
        /// Requested end.
        end: i64,
    },
    /// Container field or index size limit exceeded.
    Limit,
}

impl std::fmt::Display for MuxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unsupported => "unsupported stream or malformed sample",
            Self::Container => "not possible in this container",
            Self::Name => "track name contains a zero character",
            Self::ConfigurationChanged => "stream configuration changed",
            Self::Timestamp => "invalid recording timestamp",
            Self::Limit => "container field limit exceeded",
            Self::NotStarted => "the recording has no picture yet",
            Self::Journal => "not possible with or without this journal",
            Self::Track { track, reason } => return write!(f, "sound track {}: {reason}", track.0),
        })
    }
}
impl std::error::Error for MuxError {}

impl std::fmt::Display for TrackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unknown => "does not exist",
            Self::Ended => "has ended",
            Self::AlreadyDefault => "is already the default",
            Self::Unsupported => "malformed sample",
            Self::ConfigurationChanged => "stream configuration changed",
            Self::Timestamp => "invalid timestamp",
            Self::Discontinuity { expected, actual } => {
                return write!(f, "expected sample {expected}, not {actual}");
            }
            Self::EndNotCovered { covered, end } => {
                return write!(f, "cannot end at sample {end}, packets end at {covered}");
            }
            Self::Limit => "container field limit exceeded",
        })
    }
}
impl std::error::Error for TrackError {}

/// A sound track to add.
#[derive(Clone, Debug)]
pub struct AudioTrack {
    /// Description from the encoder.
    pub stream: Arc<StreamDesc<Audio>>,
    /// Name that players and editors show. Several tracks may share one.
    pub name: String,
    /// Players choose this track. At most one can have it. If none has it or
    /// it stays empty, the first track with sound becomes the default.
    pub default: bool,
    /// Absolute position of the first valid sample, in samples of this track
    /// on the clock of the packets. Sound before it only prepares the
    /// decoder. For an encoder that starts with this track it is the position
    /// of the first input sample, for one that runs already the sample at
    /// which the track should begin. None sets no limit.
    pub first_valid_sample: Option<i64>,
}

impl AudioTrack {
    /// A track without a name or limit.
    pub fn new(stream: Arc<StreamDesc<Audio>>) -> Self {
        Self {
            stream,
            name: String::new(),
            default: false,
            first_valid_sample: None,
        }
    }
}

/// What became of a sound packet.
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub enum AudioWrite {
    /// Append these bytes.
    Written(Bytes),
    /// The packet ends before the valid range of the track or the first
    /// picture. Flat MP4 keeps the last of them for the decoder and writes
    /// it together with the next packet.
    Trimmed,
    /// No picture has started the recording. Nothing was taken. Keep the
    /// packet and send it again once [Recording::started] returns a value.
    NotStarted,
}

impl AudioWrite {
    /// The bytes to append, which can be none.
    pub fn into_bytes(self) -> Bytes {
        match self {
            Self::Written(bytes) => bytes,
            Self::Trimmed | Self::NotStarted => Bytes::new(),
        }
    }
}

/// How the first picture placed the recording on the clock of the packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Started {
    /// Decode time of the first picture. The file starts here.
    pub origin: Timestamp,
    /// When the first picture is shown. No sound starts earlier.
    pub first_presentation: Timestamp,
}

/// A sound track as it is or would be in the finished file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackReport {
    /// The track.
    pub id: TrackId,
    /// Its name.
    pub name: String,
    /// Whether players choose this track.
    pub default: bool,
    /// What it contains.
    pub content: Content,
}

/// Content of a sound track. Flat MP4 omits tracks without sound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// The track has sound.
    Sound {
        /// Valid samples `[start, end)` on the clock of the packets.
        valid: Range<i64>,
        /// Samples ahead of the start that prepare the decoder. With fewer
        /// than 1024, the first unit lacks its predecessor. The sound in the
        /// first `1024 - preroll` valid samples is then incomplete.
        preroll: u32,
        /// Units in the file.
        packets: u64,
    },
    /// No packet arrived.
    NoPackets,
    /// Packets arrived, but none with a valid sample.
    NoValidSamples,
}

/// Bytes that replace those at a position of the file. Its length stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    /// Position in the file.
    pub offset: u64,
    /// The new bytes.
    pub data: Bytes,
}

/// The end of a recording.
#[derive(Clone, Debug)]
pub struct Finished {
    /// Append these bytes.
    pub data: Bytes,
    /// Then make the file durable and write this. In flat MP4 it puts all
    /// samples into one box, and in fMP4 it sets the duration. Without it the
    /// file is complete too, but players open a flat MP4 more slowly and do
    /// not know the duration of an fMP4. FLV has none.
    pub patch: Option<Patch>,
    /// All sound tracks that were added, also those that are omitted.
    pub tracks: Vec<TrackReport>,
}

// The sample entries and FLV tags are written for these streams only.
fn check_audio(stream: &StreamDesc<Audio>) -> Result<(), MuxError> {
    let media = stream.media;
    let config = AudioSpecificConfig::lc(media).map_err(|_| MuxError::Unsupported)?;
    let time_base = TimeBase::from_sample_rate(media.sample_rate);
    if matches!(media.sample_rate.get(), 44_100 | 48_000)
        && media.channels.get() <= 2
        && *stream == *StreamDesc::for_codec::<Aac>(&config, time_base)
    {
        Ok(())
    } else {
        Err(MuxError::Unsupported)
    }
}

/// The picture track after its first picture.
struct Picture {
    started: Started,
    stream: Arc<StreamDesc<Video>>,
    avc: Option<AvcConfig>,
    track: mp4::Track,
    last: Option<u64>,
}

struct Sound {
    stream: Arc<StreamDesc<Audio>>,
    track: mp4::Track,
    default: bool,
    first_valid: Option<i64>,
    /// Unit that ends where the valid sound starts, or earlier.
    held: Option<(i64, Bytes)>,
    written: Option<Written>,
    /// A packet was dropped.
    trimmed: bool,
    ended: bool,
}

/// Units in the output. In flat MP4 they follow one another without gaps.
#[derive(Clone, Copy)]
struct Written {
    /// Start of the first unit.
    anchor: i64,
    start: i64,
    /// End of the last unit.
    next: i64,
    packets: u64,
    /// Requested end, at most `next`.
    end: Option<i64>,
}

impl Written {
    fn valid(&self) -> Range<i64> {
        self.start..self.end.unwrap_or(self.next)
    }
}

/// Append returned chunks in call order. No files, clocks, threads or shared
/// encoder state are owned by this consumer.
pub struct Recording {
    kind: Container,
    writer: mp4::Writer,
    sounds: Vec<Sound>,
    picture: Option<Picture>,
    mapped: Option<(Arc<StreamDesc<Video>>, Bytes)>,
    log: Option<Log>,
}

fn stamp<M>(pkt: &Packet<M>) -> Option<i64> {
    let pts = pkt.timing.pts?;
    pkt.timing.dts.is_none_or(|d| d == pts).then_some(pts)
}

impl Recording {
    /// Wait for an AVC IDR. Add the sound tracks before or, in flat MP4, at
    /// any time.
    pub fn new(kind: Container) -> Self {
        Self {
            kind,
            writer: mp4::Writer::new(None),
            sounds: Vec::new(),
            picture: None,
            mapped: None,
            log: None,
        }
    }

    /// Prepare a flat MP4 for a crash. Call [Self::checkpoint] regularly from
    /// now on. [Recovery](crate::Recovery) makes a file that can be played
    /// from what is stored.
    pub fn with_journal(mut self, journal: Journal) -> Result<Self, MuxError> {
        if !self.kind.capabilities().journal {
            return Err(MuxError::Container);
        }
        if self.picture.is_some() || self.log.is_some() {
            return Err(MuxError::Journal);
        }
        self.writer.session = Some(journal.session);
        let mut log = Log::new(journal);
        for s in &self.sounds {
            log.event(s.event());
        }
        self.log = Some(log);
        Ok(self)
    }

    /// What must be stored so that everything written until now can be
    /// recovered. The order counts: first the media, then the journal. If
    /// storing fails, stop this recording and recover it, because later
    /// checkpoints build on this one.
    pub fn checkpoint(&mut self) -> Result<Checkpoint, MuxError> {
        let log = self.log.as_mut().ok_or(MuxError::Journal)?;
        let media = self.writer.offset;
        let journal = log.checkpoint(media);
        Ok(Checkpoint { media, journal })
    }

    fn keeps_index(&self) -> bool {
        self.log.as_ref().is_none_or(|log| log.keep_index)
    }

    /// Record an externally mapped MP4 video track. The adapter supplies a
    /// complete sample entry. Input packets must already contain MP4 samples,
    /// carry explicit durations and reference the supplied stream description.
    /// The adapter is responsible for codec-specific validation and conversion.
    pub fn mapped_video(
        kind: Container,
        stream: Arc<StreamDesc<Video>>,
        mapping: &impl crate::Mp4CodecMapping<Media = Video>,
    ) -> Result<Self, MuxError> {
        if kind.is_flv() {
            return Err(MuxError::Unsupported);
        }
        let entry = mapping
            .sample_entry(&stream)
            .map_err(|_| MuxError::Unsupported)?;
        if !(16..=16_777_216).contains(&entry.len())
            || entry[..4] != (entry.len() as u32).to_be_bytes()
        {
            return Err(MuxError::Unsupported);
        }
        let mut mux = Self::new(kind);
        mux.mapped = Some((stream, entry));
        Ok(mux)
    }

    /// Add a raw AAC-LC track. The number stays valid for this recording and
    /// is not used again. Other tracks and the picture go on undisturbed.
    pub fn add_audio(&mut self, track: AudioTrack) -> Result<TrackId, MuxError> {
        check_audio(&track.stream)?;
        if track.name.contains('\0') {
            return Err(MuxError::Name);
        }
        let can = self.kind.capabilities();
        if (can.audio_tracks).is_some_and(|most| self.sounds.len() >= most as usize)
            || (self.picture.is_some() && !can.add_while_recording)
        {
            return Err(MuxError::Container);
        }
        if track.default
            && let Some(i) = self.sounds.iter().position(|s| s.default)
        {
            return Err(MuxError::Track {
                track: track_id(i),
                reason: TrackError::AlreadyDefault,
            });
        }
        let id = track_id(self.sounds.len());
        let entry = mp4::Track::audio(id.0, &track.stream, track.name);
        let mut writer = self.writer;
        writer.reserve_track(&entry).ok_or(MuxError::Limit)?;
        self.writer = writer;
        let sound = Sound {
            stream: track.stream,
            track: entry,
            default: track.default,
            first_valid: track.first_valid_sample,
            held: None,
            written: None,
            trimmed: false,
            ended: false,
        };
        if let Some(log) = &mut self.log {
            log.event(sound.event());
        }
        self.sounds.push(sound);
        Ok(id)
    }

    /// Where the recording started. None before the first picture.
    pub fn started(&self) -> Option<Started> {
        self.picture.as_ref().map(|p| p.started)
    }

    /// Return an empty chunk while waiting for the first random access picture.
    /// The first accepted packet supplies both parameter sets and the epoch.
    pub fn video(&mut self, pkt: &Packet<Video>) -> Result<Bytes, MuxError> {
        let key = pkt.flags.random_access;
        if self.picture.is_none() && !key {
            return Ok(Bytes::new());
        }
        let pts = pkt.timing.pts.ok_or(MuxError::Timestamp)?;
        let dts = pkt.timing.dts.unwrap_or(pts);
        let (n, d) = pkt.stream.time_base.ratio();
        let delay = u32::try_from((i128::from(pts) - i128::from(dts)) * i128::from(n))
            .map_err(|_| MuxError::Timestamp)?;

        let stream = &pkt.stream;
        #[cfg(feature = "mp4_mux")]
        let keep = self.keeps_index();
        let mut writer = self.writer;
        let mut out = Vec::new();
        let mut initial = None;
        let picture = if let Some(p) = &mut self.picture {
            if p.stream != *stream {
                return Err(MuxError::ConfigurationChanged);
            }
            p
        } else {
            let (avc, entry) = if let Some((expected, entry)) = &self.mapped {
                if expected != stream {
                    return Err(MuxError::ConfigurationChanged);
                }
                (None, entry.clone())
            } else {
                if stream.codec.codec != CodecId("h264")
                    || stream.codec.framing != FramingId("h264/annex-b")
                {
                    return Err(MuxError::Unsupported);
                }
                let avc =
                    AvcConfig::new(&stream.codec.init_data).map_err(|_| MuxError::Unsupported)?;
                if avc.sps().size() != Some(stream.media) {
                    return Err(MuxError::Unsupported);
                }
                let config = avc.record();
                #[cfg(feature = "flv_mux")]
                if self.kind.is_flv() {
                    out = flv::header(&config, self.sounds.first().map(|s| &*s.stream))?;
                }
                let entry = mp4::avc_entry(stream.media, &config, avc.sps().color())?;
                (Some(avc), entry)
            };
            let mut track = mp4::Track::video(VIDEO.0, stream.media, d, &entry)?;
            writer.reserve_track(&track).ok_or(MuxError::Limit)?;
            if !self.kind.is_flv() {
                let chosen = chosen(self.kind, &self.sounds);
                let mut tracks = vec![mp4::Entry {
                    track: &mut track,
                    enabled: true,
                    group: 0,
                    edit: None,
                }];
                let group = u16::from(self.sounds.len() > 1);
                for (i, s) in self.sounds.iter_mut().enumerate() {
                    tracks.push(mp4::Entry {
                        track: &mut s.track,
                        enabled: chosen == Some(i),
                        group,
                        edit: None,
                    });
                }
                let fragmented = !self.kind.is_flat();
                out = writer.header(fragmented.then_some(&mut tracks));
            }
            let at = |ticks| Timestamp {
                ticks,
                time_base: stream.time_base,
            };
            initial.insert(Picture {
                started: Started {
                    origin: at(dts),
                    first_presentation: at(pts),
                },
                stream: stream.clone(),
                avc,
                track,
                last: None,
            })
        };
        if pts < picture.started.first_presentation.ticks {
            return Err(MuxError::Timestamp);
        }
        let delta = dts
            .checked_sub(picture.started.origin.ticks)
            .ok_or(MuxError::Timestamp)?;
        let time = u64::try_from(delta)
            .ok()
            .and_then(|t| t.checked_mul(n.into()))
            .filter(|&t| picture.last.is_none_or(|last| t > last))
            .ok_or(MuxError::Timestamp)?;
        let duration = match pkt.timing.duration {
            Some(t) => t.checked_mul(n.into()).and_then(|v| u32::try_from(v).ok()),
            None => picture
                .avc
                .as_ref()
                .and_then(|avc| avc.sps().interval())
                .and_then(|interval| {
                    let unit = TimeBase::new(1, d)?;
                    u32::try_from(interval.rescale(1, unit, Rounding::Nearest)?).ok()
                }),
        }
        .filter(|&v| v > 0)
        .ok_or(MuxError::Timestamp)?;
        time.checked_add(u64::from(duration) + u64::from(delay))
            .ok_or(MuxError::Timestamp)?;
        let bytes = match &picture.avc {
            Some(avc) => avc
                .sample(&pkt.data, key)
                .map_err(|_| MuxError::Unsupported)?,
            None if pkt.data.is_empty() => return Err(MuxError::Unsupported),
            None => pkt.data.clone(),
        };
        let sample = mp4::Sample {
            delay,
            time,
            duration,
            key,
            bytes: &bytes,
        };
        match self.kind {
            #[cfg(feature = "flv_mux")]
            Container::Flv => flv_tag(&sample, false, picture.track.scale(), &mut out)?,
            #[cfg(feature = "mp4_mux")]
            Container::FragmentedMp4 => writer
                .fragment(&mut picture.track, &sample, &mut out)
                .ok_or(MuxError::Limit)?,
            #[cfg(feature = "mp4_mux")]
            Container::Mp4 => {
                writer.reserve(mp4::PICTURE_INDEX).ok_or(MuxError::Limit)?;
                let offset = writer
                    .sample(sample.bytes, &mut out)
                    .ok_or(MuxError::Limit)?;
                let place = mp4::Picture {
                    offset,
                    size: bytes.len() as u32,
                    delay,
                    duration,
                    key,
                };
                picture.track.push_picture(time, place, keep)?;
            }
        }
        let step = time - picture.last.unwrap_or(0);
        picture.last = Some(time);
        self.writer = writer;
        if let Some(log) = &mut self.log {
            if let Some(p) = &initial {
                log.event(Event::Start {
                    time_base: (n, d),
                    size: (stream.media.width.get(), stream.media.height.get()),
                    origin: dts,
                    shown: pts,
                    entry: p.track.description(),
                });
            }
            log.event(Event::Picture {
                key,
                size: bytes.len() as u32,
                step,
                delay,
                duration,
            });
            log.media(&out);
        }
        if let Some(p) = initial {
            self.picture = Some(p);
        }
        Ok(out.into())
    }

    /// Write a raw AAC access unit. Its PTS counts samples of the track on
    /// the same clock as the picture. Sound before the first picture or the
    /// first valid sample is not heard.
    ///
    /// In flat MP4 the units of a track follow one another. Each may be one
    /// sample off its place as counted from the first, which allows for
    /// rounding and never adds up.
    pub fn audio(&mut self, id: TrackId, pkt: &Packet<Audio>) -> Result<AudioWrite, MuxError> {
        let keep = self.keeps_index();
        let sound = track(&mut self.sounds, id)?;
        let fail = |reason| MuxError::Track { track: id, reason };
        if sound.ended {
            return Err(fail(TrackError::Ended));
        }
        if pkt.stream != sound.stream {
            return Err(fail(TrackError::ConfigurationChanged));
        }
        if pkt.data.is_empty() || pkt.timing.duration.is_some_and(|d| d != UNIT as u64) {
            return Err(fail(TrackError::Unsupported));
        }
        let pts = stamp(pkt).ok_or(fail(TrackError::Timestamp))?;
        let after = pts.checked_add(UNIT).ok_or(fail(TrackError::Timestamp))?;
        let Some(picture) = &self.picture else {
            return Ok(AudioWrite::NotStarted);
        };
        let time_base = sound.stream.time_base;
        let started = &picture.started;
        let from = sound
            .valid_from(started)
            .ok_or(fail(TrackError::Timestamp))?;

        let mut writer = self.writer;
        let mut out = Vec::new();
        if !self.kind.is_flat() {
            if pts < from {
                sound.trimmed = true;
                return Ok(AudioWrite::Trimmed);
            }
            // Any later time is fine, because each unit stores its own.
            if sound.written.is_some_and(|w| pts <= w.next - UNIT) {
                return Err(fail(TrackError::Timestamp));
            }
            let time = started
                .origin
                .rescale(time_base, Rounding::Nearest)
                .and_then(|origin| pts.checked_sub(origin.ticks))
                .and_then(|t| u64::try_from(t).ok())
                .ok_or(fail(TrackError::Timestamp))?;
            let sample = mp4::Sample {
                time,
                delay: 0,
                duration: UNIT_SAMPLES,
                key: true,
                bytes: &pkt.data,
            };
            match self.kind {
                #[cfg(feature = "flv_mux")]
                Container::Flv => {
                    flv_tag(&sample, true, sound.track.scale(), &mut out).map_err(|e| {
                        fail(match e {
                            MuxError::Limit => TrackError::Limit,
                            _ => TrackError::Timestamp,
                        })
                    })?;
                }
                #[cfg(feature = "mp4_mux")]
                _ => {
                    writer
                        .fragment(&mut sound.track, &sample, &mut out)
                        .ok_or(fail(TrackError::Limit))?;
                }
            }
            let written = sound.written.get_or_insert(Written {
                anchor: pts,
                start: pts,
                next: after,
                packets: 0,
                end: None,
            });
            written.next = after;
            written.packets += 1;
            self.writer = writer;
            return Ok(AudioWrite::Written(out.into()));
        }

        let mut held = None;
        let mut written = match sound.written {
            Some(w) if pts.abs_diff(w.next) > SLACK => {
                return Err(fail(TrackError::Discontinuity {
                    expected: w.next,
                    actual: pts,
                }));
            }
            Some(w) => w,
            None if after <= from => {
                sound.held = Some((pts, pkt.data.clone()));
                if let Some(log) = self.log.as_mut().filter(|_| !sound.trimmed) {
                    log.event(Event::Trimmed { id: id.0 });
                }
                sound.trimmed = true;
                return Ok(AudioWrite::Trimmed);
            }
            None => {
                // An earlier unit that does not lead up to this one is of no use.
                held = sound
                    .held
                    .as_ref()
                    .filter(|(at, _)| pts.abs_diff(at + UNIT) <= SLACK);
                let anchor = held.map_or(pts, |&(at, _)| at);
                Written {
                    anchor,
                    start: from.max(anchor),
                    next: anchor,
                    packets: 0,
                    end: None,
                }
            }
        };
        let mut index = [0; 2];
        let units = held.map(|(_, data)| data).into_iter().chain([&pkt.data]);
        let mut count = 0;
        for data in units {
            writer
                .reserve(SOUND_INDEX)
                .and_then(|()| writer.sample(data, &mut out))
                .and_then(|offset| mp4::unit(offset, data.len()))
                .map(|unit| index[count] = unit)
                .ok_or(fail(TrackError::Limit))?;
            count += 1;
            written.next = written
                .next
                .checked_add(UNIT)
                .ok_or(fail(TrackError::Timestamp))?;
            written.packets += 1;
        }
        movie_position(&started.origin, time_base, written.next)
            .ok_or(fail(TrackError::Timestamp))?;
        if let Some(log) = &mut self.log {
            if sound.written.is_none() {
                let Written { anchor, start, .. } = written;
                let id = id.0;
                log.event(Event::Sound { id, anchor, start });
            }
            for &unit in &index[..count] {
                let size = mp4::place_of(unit).1 as u16;
                log.event(Event::Unit { id: id.0, size });
            }
            log.media(&out);
        }
        for &unit in index[..count].iter().filter(|_| keep) {
            sound.track.push_unit(unit);
        }
        sound.held = None;
        sound.written = Some(written);
        self.writer = writer;
        Ok(AudioWrite::Written(out.into()))
    }

    /// End a track before the absolute sample position `end`. Other tracks
    /// go on. Send all units up to the end first. The last one can reach
    /// beyond it, and so can further units of an encoder that others share.
    /// To give up a track whose sound never came, pass its first valid sample.
    /// Without this call the track ends with its last unit.
    pub fn end_audio(&mut self, id: TrackId, end: i64) -> Result<(), MuxError> {
        let sound = track(&mut self.sounds, id)?;
        let fail = |reason| MuxError::Track { track: id, reason };
        if sound.ended {
            return Err(fail(TrackError::Ended));
        }
        let Some(picture) = &self.picture else {
            return Err(MuxError::NotStarted);
        };
        let exact = self.kind.is_flat();
        let (covered, slack) = match &sound.written {
            Some(w) => (w.next, SLACK as i64),
            // Its sound is still on the way. Other containers may have
            // dropped the only unit.
            None if exact && (sound.first_valid.is_some() || sound.trimmed) => {
                let from = sound.valid_from(&picture.started);
                (from.ok_or(fail(TrackError::Timestamp))?, 0)
            }
            None => (end, 0),
        };
        if end > covered.saturating_add(slack) {
            return Err(fail(TrackError::EndNotCovered { covered, end }));
        }
        if let Some(w) = &mut sound.written
            && exact
        {
            w.end = Some(end.min(w.next));
        }
        sound.held = None;
        sound.ended = true;
        if let Some(log) = &mut self.log {
            let end = sound.written.and_then(|w| w.end);
            log.event(Event::End { id: id.0, end });
        }
        Ok(())
    }

    /// The sound tracks as [Self::finish] would leave them now.
    pub fn tracks(&self) -> Vec<TrackReport> {
        let chosen = chosen(self.kind, &self.sounds);
        let report = |(i, s): (usize, &Sound)| TrackReport {
            id: track_id(i),
            name: s.track.name().to_owned(),
            default: chosen == Some(i),
            content: match s.sound() {
                Some(w) => Content::Sound {
                    valid: w.valid(),
                    preroll: (w.start - w.anchor) as u32,
                    packets: match self.kind {
                        #[cfg(feature = "mp4_mux")]
                        Container::Mp4 => (w.valid().end.abs_diff(w.anchor)).div_ceil(UNIT as u64),
                        _ => w.packets,
                    },
                },
                None if s.trimmed || s.written.is_some() => Content::NoValidSamples,
                None => Content::NoPackets,
            },
        };
        self.sounds.iter().enumerate().map(report).collect()
    }

    /// End the recording. Both MP4 layouts get their index here. Without a picture
    /// there is no file, and the error is [MuxError::NotStarted].
    ///
    /// With a journal, store a last [checkpoint](Self::checkpoint) before, so
    /// that nothing is lost if the index does not reach the disk.
    pub fn finish(self) -> Result<Finished, MuxError> {
        Ok(self.end()?.0)
    }

    /// Also returns how long a flat MP4 plays.
    pub(crate) fn end(mut self) -> Result<(Finished, Duration), MuxError> {
        let tracks = self.tracks();
        let keep = self.keeps_index();
        let Some(picture) = &mut self.picture else {
            return Err(MuxError::NotStarted);
        };
        if !keep {
            return Err(MuxError::Journal);
        }
        let (mut data, mut patch, mut duration) = (Bytes::new(), None, 0);
        if self.kind.is_flat() {
            let chosen = chosen(self.kind, &self.sounds);
            let mut entries = vec![mp4::Entry {
                track: &mut picture.track,
                enabled: true,
                group: 0,
                edit: None,
            }];
            for (i, s) in self.sounds.iter_mut().enumerate() {
                let Some(w) = s.sound() else { continue };
                let valid = w.valid();
                let delay =
                    movie_position(&picture.started.origin, s.stream.time_base, valid.start)
                        .ok_or(MuxError::Timestamp)?;
                entries.push(mp4::Entry {
                    track: &mut s.track,
                    enabled: chosen == Some(i),
                    group: 1,
                    edit: Some(mp4::Edit {
                        delay,
                        skip: valid.start.abs_diff(w.anchor),
                        length: valid.end.abs_diff(valid.start),
                    }),
                });
            }
            // A single one is no alternative to anything.
            if let [_, only] = &mut entries[..] {
                only.group = 0;
            }
            patch = Some(self.writer.patch());
            let (index, end) = self.writer.finish(&mut entries);
            (data, duration) = (index.into(), end);
        }
        #[cfg(feature = "mp4_mux")]
        if self.kind == Container::FragmentedMp4 {
            let mut tracks = vec![&picture.track];
            tracks.extend(self.sounds.iter().map(|s| &s.track));
            let (index, end) = self.writer.seek_index(&tracks);
            (data, patch) = (index.into(), end);
        }
        let duration = Duration::from_micros(duration);
        let end = Finished {
            data,
            patch,
            tracks,
        };
        Ok((end, duration))
    }

    /// An empty flat MP4 for [Self::replay].
    #[cfg(feature = "mp4_mux")]
    pub(crate) fn replayed(session: [u8; 16]) -> Self {
        let mut mux = Self::new(Container::Mp4);
        mux.writer = mp4::Writer::new(Some(session));
        mux
    }

    /// Length of the output.
    pub(crate) fn media(&self) -> u64 {
        self.writer.offset
    }

    /// Repeat a step without its media. None if it cannot have happened, and
    /// the recording is of no use then.
    pub(crate) fn replay(&mut self, event: Event) -> Option<()> {
        match event {
            Event::Track {
                rate,
                channels,
                default,
                first_valid,
                name,
            } => {
                let media = Audio {
                    sample_rate: NonZeroU32::new(rate)?,
                    channels: NonZeroU32::new(channels)?,
                };
                let config = AudioSpecificConfig::lc(media).ok()?;
                let time_base = TimeBase::from_sample_rate(media.sample_rate);
                let track = AudioTrack {
                    stream: StreamDesc::for_codec::<Aac>(&config, time_base),
                    name: name.to_owned(),
                    default,
                    first_valid_sample: first_valid,
                };
                self.add_audio(track).ok()?;
            }
            Event::Start {
                time_base: (n, d),
                size: (width, height),
                origin,
                shown,
                entry,
            } => {
                if self.picture.is_some() {
                    return None;
                }
                let (media, time_base) = (Video::new(width, height)?, TimeBase::new(n, d)?);
                let track = mp4::Track::video(VIDEO.0, media, d, entry).ok()?;
                self.writer.reserve_track(&track)?;
                self.writer.header(None);
                let at = |ticks| Timestamp { ticks, time_base };
                self.picture = Some(Picture {
                    started: Started {
                        origin: at(origin),
                        first_presentation: at(shown),
                    },
                    // No packet is compared with it.
                    stream: Arc::new(StreamDesc {
                        media,
                        codec: CodecParameters {
                            codec: CodecId(""),
                            framing: FramingId(""),
                            init_data: Bytes::new(),
                        },
                        time_base,
                    }),
                    avc: None,
                    track,
                    last: None,
                });
            }
            Event::Picture {
                key,
                size,
                step,
                delay,
                duration,
            } => {
                let picture = self.picture.as_mut()?;
                let time = picture.last.unwrap_or(0).checked_add(step)?;
                if duration == 0 || (step == 0) != picture.last.is_none() {
                    return None;
                }
                self.writer.reserve(mp4::PICTURE_INDEX)?;
                let place = mp4::Picture {
                    offset: self.writer.place(size)?,
                    size,
                    delay,
                    duration,
                    key,
                };
                picture.track.push_picture(time, place, true).ok()?;
                picture.last = Some(time);
            }
            Event::Sound { id, anchor, start } => {
                self.picture.as_ref()?;
                let sound = track(&mut self.sounds, TrackId(id)).ok()?;
                let preroll = start.checked_sub(anchor)?;
                // At most the unit before the first valid one and that one.
                if sound.written.is_some() || !(0..2 * UNIT + 2).contains(&preroll) {
                    return None;
                }
                sound.written = Some(Written {
                    anchor,
                    start,
                    next: anchor,
                    packets: 0,
                    end: None,
                });
            }
            Event::Unit { id, size } => {
                let sound = track(&mut self.sounds, TrackId(id)).ok()?;
                let written = sound.written.as_mut().filter(|_| !sound.ended)?;
                self.writer.reserve(SOUND_INDEX)?;
                let offset = self.writer.place(size.into())?;
                (sound.track).push_unit(mp4::unit(offset, size.into())?);
                written.next = written.next.checked_add(UNIT)?;
                written.packets += 1;
            }
            Event::Trimmed { id } => track(&mut self.sounds, TrackId(id)).ok()?.trimmed = true,
            Event::End { id, end } => {
                let sound = track(&mut self.sounds, TrackId(id)).ok()?;
                if let Some(end) = end {
                    let written = sound.written.as_mut().filter(|w| end <= w.next)?;
                    written.end = Some(end);
                }
                sound.ended = true;
            }
        }
        Some(())
    }
}

const VIDEO: TrackId = TrackId(1);

fn track_id(index: usize) -> TrackId {
    TrackId(VIDEO.0 + 1 + index as u32)
}

fn track(sounds: &mut [Sound], id: TrackId) -> Result<&mut Sound, MuxError> {
    (id.0.checked_sub(track_id(0).0))
        .and_then(|i| sounds.get_mut(i as usize))
        .ok_or(MuxError::Track {
            track: id,
            reason: TrackError::Unknown,
        })
}

impl Sound {
    /// How the track was added.
    fn event(&self) -> Event<'_> {
        Event::Track {
            rate: self.stream.media.sample_rate.get(),
            channels: self.stream.media.channels.get(),
            default: self.default,
            first_valid: self.first_valid,
            name: self.track.name(),
        }
    }

    /// Nothing is valid before this sample.
    fn valid_from(&self, started: &Started) -> Option<i64> {
        let shown = started
            .first_presentation
            .rescale(self.stream.time_base, Rounding::Nearest)?;
        Some(shown.ticks.max(self.first_valid.unwrap_or(i64::MIN)))
    }

    /// What is written, if any of it is valid.
    fn sound(&self) -> Option<Written> {
        self.written.filter(|w| !w.valid().is_empty())
    }
}

/// The default track. Only flat MP4 knows at the end which tracks have sound.
fn chosen(kind: Container, sounds: &[Sound]) -> Option<usize> {
    let there = |s: &Sound| !kind.is_flat() || s.sound().is_some();
    sounds
        .iter()
        .position(|s| s.default && there(s))
        .or_else(|| sounds.iter().position(there))
}

/// Position of a sample in the file, rounded once to the clock of the movie.
fn movie_position(origin: &Timestamp, samples: TimeBase, at: i64) -> Option<u64> {
    let (n, d) = origin.time_base.ratio();
    let rate = i128::from(samples.ratio().1);
    let (n, d) = (i128::from(n), i128::from(d));
    // Neither product exceeds 2^112.
    let distance = i128::from(at) * d - i128::from(origin.ticks) * n * rate;
    let double = distance.checked_mul(2 * i128::from(mp4::MOVIE_SCALE))?;
    let position = double.checked_add(rate * d)?.div_euclid(2 * rate * d);
    // The first picture can fall between two samples.
    u64::try_from(position.max(0)).ok()
}

#[cfg(feature = "flv_mux")]
fn flv_tag(s: &mp4::Sample, audio: bool, scale: u32, out: &mut Vec<u8>) -> Result<(), MuxError> {
    let millis = |t: u64| (u128::from(t) * 1000 + u128::from(scale) / 2) / u128::from(scale);
    let ms = millis(s.time);
    let offset = millis(s.time + u64::from(s.delay)) - ms;
    if offset > 0x7fffff {
        return Err(MuxError::Timestamp);
    }
    let ms = u32::try_from(ms).map_err(|_| MuxError::Timestamp)?;
    flv::tag(out, ms, offset as u32, audio, false, s.key, s.bytes)
}

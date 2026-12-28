//! Matroska and WebM input (RFC 9559).
//!
//! EBML and block parsing adapted from matroska-demuxer 0.8.3 (MIT).
//! See LICENSE-matroska-demuxer and the source notes in each module.
//! The byte-stream interface, seek state and mappings belong to wmedia.
mod audio;
mod block;
mod ebml;
mod media;
mod reader;
mod track;

#[cfg(test)]
mod tests;

use super::{Error, Event, MAX_CONFIG, MAX_SAMPLE, MAX_TRACKS, Result, TIME, Track, mapping};
use block::Block;
use ebml::{children, number, unsigned};
pub(super) use media::MatroskaFile;
use reader::{
    BLOCK_GROUP, CUE_POINT, EBML, INFO, Reader, SEEK_HEAD, SIMPLE_BLOCK, TIMESTAMP, TRACK_ENTRY,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use track::{Details, Entry, Fields, Mappings};
use wmedia_core::{AnyStream, Audio, Bytes, Rounding, TimeBase, Timestamp, Video};

fn base() -> TimeBase {
    TimeBase::new(1, 1_000_000_000).unwrap()
}

/// A mapping for another Matroska audio or video codec.
///
/// Register on a particular demuxer. The adapter validates the configuration
/// and describes the representation of one frame after unlacing.
pub trait MatroskaCodecMapping {
    /// Either [wmedia_core::Video] or [wmedia_core::Audio].
    type Media;
    /// A failure to interpret this track.
    type Error;

    /// Read the complete TrackEntry payload (without the outer ID and size).
    /// Keep the supplied time base. An error rejects just this track.
    fn stream_desc(
        &self,
        entry: Bytes,
        time_base: wmedia_core::TimeBase,
    ) -> std::result::Result<wmedia_core::StreamDesc<Self::Media>, Self::Error>;
}

/// Reads one Matroska or WebM segment from successive chunks.
///
/// Feed the EBML header first. Packet timestamps use nanoseconds, including
/// the Matroska codec delay. Blocks arrive in decode order. Matroska stores
/// presentation timestamps and provides no separate video decode timestamps.
/// One BlockGroup or SimpleBlock may be up to 64 MiB. Up to 256 tracks
/// and 1,048,576 cue positions are retained per segment.
#[derive(Default)]
pub struct MatroskaDemuxer {
    mappings: Mappings,
    reader: Reader,
    scale: Option<u64>,
    tracks: BTreeMap<u32, Option<Entry>>,
    cues: BTreeMap<(u32, u64), u64>,
    details: BTreeMap<u32, Details>,
    places: Places,
    /// Duration in units of the scale.
    length: Option<f64>,
    finished: bool,
    /// MediaReader needs codec durations within an audio lace.
    file_audio: bool,
}

/// Where the index is, from the SeekHead.
#[derive(Default)]
struct Places {
    cues: Option<u64>,
    /// Another SeekHead.
    more: Option<u64>,
    /// The index has been read or does not exist. Ignore it on the way.
    known: bool,
}

impl MatroskaDemuxer {
    /// Start at the EBML header.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register or replace a video CodecID mapping before reading the segment.
    pub fn with_video_mapping(
        mut self,
        codec_id: &'static str,
        mapping: impl MatroskaCodecMapping<Media = Video> + Send + Sync + 'static,
    ) -> Self {
        self.mappings.video.insert(
            codec_id,
            Box::new(move |entry| {
                let stream = mapping
                    .stream_desc(entry, base())
                    .map_err(|_| Error::Unsupported("Matroska video mapping"))?;
                if stream.time_base != base() {
                    return Err(Error::Unsupported("Matroska mapping time base"));
                }
                Ok(AnyStream::Video(Arc::new(stream)))
            }),
        );
        self
    }

    /// Register or replace an audio CodecID mapping before reading the segment.
    pub fn with_audio_mapping(
        mut self,
        codec_id: &'static str,
        mapping: impl MatroskaCodecMapping<Media = Audio> + Send + Sync + 'static,
    ) -> Self {
        self.mappings.audio.insert(
            codec_id,
            Box::new(move |entry| {
                let stream = mapping
                    .stream_desc(entry, base())
                    .map_err(|_| Error::Unsupported("Matroska audio mapping"))?;
                if stream.time_base != base() {
                    return Err(Error::Unsupported("Matroska mapping time base"));
                }
                Ok(AnyStream::Audio(Arc::new(stream)))
            }),
        );
        self
    }

    /// Consume a chunk and deliver all available events in input order.
    /// Frames wholly inside a contiguous block share its storage unless a
    /// stripped header must be restored.
    pub fn push(&mut self, mut data: Bytes, mut emit: impl FnMut(Event)) -> Result<()> {
        if self.finished {
            return Err(Error::Finished);
        }
        while let Some((id, payload)) = self.reader.next(&mut data)? {
            match id {
                EBML => check_header(&payload)?,
                INFO => {
                    for child in children(&payload) {
                        match child? {
                            (0x2ad7b1, bytes) => {
                                let scale = unsigned(bytes)?;
                                if scale == 0 {
                                    return Err(Error::Invalid("TimestampScale"));
                                }
                                self.scale = Some(scale);
                            }
                            (0x4489, bytes) => {
                                self.length = track::float(bytes).filter(|&t| t > 0.0);
                            }
                            _ => {}
                        }
                    }
                }
                TRACK_ENTRY => self.track(&payload, &mut emit)?,
                SEEK_HEAD => self.seek_head(&payload, true),
                CUE_POINT if self.places.known => {}
                CUE_POINT => self.cue(&payload)?,
                TIMESTAMP => {
                    if self.reader.timestamp.replace(unsigned(&payload)?).is_some() {
                        return Err(Error::Invalid("duplicate Cluster Timestamp"));
                    }
                }
                SIMPLE_BLOCK | BLOCK_GROUP => {
                    let timestamp = self
                        .reader
                        .timestamp
                        .ok_or(Error::Invalid("missing Cluster Timestamp"))?;
                    let block = Block::read(&payload, id == SIMPLE_BLOCK)?;
                    let track = self
                        .tracks
                        .get_mut(&block.track)
                        .ok_or(Error::Invalid("unknown Matroska track"))?;
                    let Some(entry) = track else { continue };
                    match block.emit(
                        &payload,
                        entry,
                        timestamp,
                        self.scale.unwrap_or(1_000_000),
                        self.file_audio,
                        &mut emit,
                    ) {
                        Err(Error::Unsupported(reason)) => {
                            *track = None;
                            if let Some(details) = self.details.get_mut(&block.track) {
                                details.reason = Some(reason);
                            }
                            emit(Event::Unsupported {
                                track: block.track,
                                reason,
                            });
                        }
                        other => other?,
                    }
                }
                _ => unreachable!(),
            }
        }
        Ok(())
    }

    /// Check the end of input. Repeated calls are harmless.
    pub fn finish(&mut self, _emit: impl FnMut(Event)) -> Result<()> {
        self.reader.finish()?;
        if self.tracks.is_empty() {
            return Err(Error::Truncated);
        }
        self.finished = true;
        Ok(())
    }

    /// Start another document, keeping the registered mappings.
    pub fn reset(&mut self) {
        *self = Self {
            mappings: std::mem::take(&mut self.mappings),
            ..Self::default()
        };
    }

    /// Use the latest cue at or before the requested time, allowing for
    /// SeekPreRoll. Times earlier than the first cue start at that cue.
    /// Feed the next chunk starting at the returned absolute byte offset.
    /// Existing track descriptions remain in effect. Discard decoded
    /// preroll before the requested position.
    ///
    /// Only Cues already received are available. Without a suitable cue,
    /// returns `Ok(None)` and leaves the input position and buffers intact.
    pub fn seek(&mut self, track: u32, at: Timestamp) -> Result<Option<u64>> {
        let Some(Some(entry)) = self.tracks.get(&track) else {
            return Ok(None);
        };
        let Some((_, &first)) = self.cues.range((track, 0)..=(track, u64::MAX)).next() else {
            return Ok(None);
        };
        let ns = at.rescale(base(), Rounding::Floor).ok_or(TIME)?.ticks;
        let ns = i128::from(ns) + i128::from(entry.delay) - i128::from(entry.preroll);
        let ticks = ns.max(0) / i128::from(self.scale.unwrap_or(1_000_000));
        let ticks = u64::try_from(ticks).map_err(|_| TIME)?;
        let position = self
            .cues
            .range((track, 0)..=(track, ticks))
            .next_back()
            .map_or(first, |(_, &position)| position);
        self.reader.seek(position);
        self.finished = false;
        Ok(Some(position))
    }

    fn track(&mut self, input: &[u8], emit: &mut impl FnMut(Event)) -> Result<()> {
        if self.tracks.len() >= MAX_TRACKS {
            return Err(Error::Limit("Matroska tracks"));
        }
        let fields = Fields::read(input)?;
        let id = fields.number;
        if self.tracks.contains_key(&id) {
            return Err(Error::Invalid("duplicate TrackNumber"));
        }
        let mut details = fields.details.clone();
        let entry = match fields.map(&self.mappings, input) {
            Ok(entry) => {
                emit(Event::Track(entry.track.clone()));
                Some(entry)
            }
            Err(Error::Unsupported(reason)) => {
                emit(Event::Unsupported { track: id, reason });
                details.reason = Some(reason);
                None
            }
            Err(e) => return Err(e),
        };
        self.tracks.insert(id, entry);
        self.details.insert(id, details);
        Ok(())
    }

    /// It only helps to find the index, so errors do not matter.
    fn seek_head(&mut self, input: &[u8], first: bool) {
        let Some(segment) = self.reader.segment else {
            return;
        };
        for (_, seek) in children(input)
            .map_while(Result::ok)
            .filter(|c| c.0 == 0x4dbb)
        {
            let (mut id, mut at) = (0, None);
            for (field, data) in children(seek).map_while(Result::ok) {
                match field {
                    0x53ab => id = unsigned(data).unwrap_or(0),
                    0x53ac => at = unsigned(data).ok().and_then(|n| n.checked_add(segment)),
                    _ => {}
                }
            }
            match u32::try_from(id) {
                Ok(reader::CUES) => self.places.cues = at,
                Ok(SEEK_HEAD) if first => self.places.more = at,
                _ => {}
            }
        }
    }

    fn cue(&mut self, input: &[u8]) -> Result<()> {
        // CueTime can follow the positions. Scan the bounded CuePoint twice
        // instead of collecting a variable number of temporary entries.
        let mut time = None;
        for child in children(input) {
            if let (0xb3, data) = child? {
                time = Some(unsigned(data)?);
                break;
            }
        }
        let time = time.ok_or(Error::Invalid("missing CueTime"))?;
        let segment = self
            .reader
            .segment
            .ok_or(Error::Invalid("missing Segment"))?;
        for child in children(input) {
            let (0xb7, positions) = child? else { continue };
            let (mut track, mut offset) = (None, None);
            for item in children(positions) {
                let (id, data) = item?;
                match id {
                    0xf7 => track = Some(number(unsigned(data)?)?),
                    0xf1 => offset = Some(unsigned(data)?),
                    _ => {}
                }
            }
            let id = track.ok_or(Error::Invalid("missing CueTrack"))?;
            let position = segment
                .checked_add(offset.ok_or(Error::Invalid("missing CueClusterPosition"))?)
                .ok_or(Error::Limit("CueClusterPosition"))?;
            if self.reader.segment_end.is_some_and(|end| position >= end) {
                return Err(Error::Invalid("CueClusterPosition"));
            }
            self.add_cue(id, time, position)?;
        }
        Ok(())
    }

    fn add_cue(&mut self, track: u32, time: u64, position: u64) -> Result<()> {
        const MAX_CUES: usize = 1 << 20;
        if self.cues.len() == MAX_CUES && !self.cues.contains_key(&(track, time)) {
            return Err(Error::Limit("Matroska cues"));
        }
        self.cues.insert((track, time), position);
        Ok(())
    }
}

fn check_header(input: &[u8]) -> Result<()> {
    let mut recognized = false;
    for child in children(input) {
        let (id, data) = child?;
        match id {
            0x4282 => {
                let name = data.split(|&b| b == 0).next().unwrap_or_default();
                recognized = matches!(name, b"matroska" | b"webm");
            }
            0x42f7 if unsigned(data)? != 1 => return Err(Error::Unsupported("EBMLReadVersion")),
            0x4285 if unsigned(data)? > 4 => return Err(Error::Unsupported("DocTypeReadVersion")),
            0x42f2 if unsigned(data)? > 4 => return Err(Error::Unsupported("EBMLMaxIDLength")),
            0x42f3 if unsigned(data)? > 8 => return Err(Error::Unsupported("EBMLMaxSizeLength")),
            _ => {}
        }
    }
    if !recognized {
        return Err(Error::Unsupported("EBML DocType"));
    }
    Ok(())
}

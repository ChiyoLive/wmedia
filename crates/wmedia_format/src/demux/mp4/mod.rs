//! MP4, QuickTime and fragmented MP4 input.
//!
//! Box and sample table reading adapted from mp4-rust 0.14.0 (MIT).
//! See LICENSE-mp4-rust and source references in each module.
//! The range-driven API, events and stream mappings belong to wmedia.

mod boxes;
mod entry;
mod fragment;
mod movie;
mod tables;

use super::{Error, Event, MAX_CONFIG, MAX_SAMPLE, MAX_TRACKS, Result, TIME, Track, mapping};
use crate::Mp4CodecMapping;
use boxes::Header;
use entry::Mappings;
use movie::{Movie, SampleRef};
use std::{ops::Range, sync::Arc};
use wmedia_core::{AnyStream, Audio, Bytes, PacketTiming, Timestamp, Video};

// Limits of one fragment. A small default-only trun can describe billions of
// samples, and each takes memory here. The tables of a flat file do not.
const MAX_SAMPLES: usize = 4 << 20;
const MAX_FRAGMENT: u64 = 64 << 20;
const MAX_INDEX: u64 = 1 << 30;
// Separate runs of mdat boxes. A fragment needs only those around it.
const MAX_RUNS: usize = 4 << 20;
const RECENT_RUNS: usize = 4096;

/// Next action on a seekable movie.
#[derive(Debug)]
pub enum Step {
    /// Supply a window containing this half-open absolute byte range.
    Read(Range<u64>),
    /// One complete track or packet notification.
    Event(Event),
    /// All available samples have been returned.
    End,
}

/// MP4, QuickTime MOV or fragmented MP4 input of a known size.
///
/// The caller owns storage. Begin with an empty window or the whole input.
/// On [Step::Read] supply at least the requested bytes. On [Step::Event]
/// the same window can be reused. Packet data shares the supplied [Bytes].
/// The movie index of a flat file is held as it is in the file, up to 1 GiB or
/// [Self::with_index_limit]. Of a fragmented file one fragment index is held,
/// with up to 64 MiB and 4,194,304 samples.
pub struct Mp4Demuxer {
    size: u64,
    scan: u64,
    pending: Option<Header>,
    media: Vec<Range<u64>>,
    movie: Option<Movie>,
    mappings: Mappings,
    index_limit: u64,
}

impl Mp4Demuxer {
    /// Start at byte zero of a file of the given length.
    pub fn new(size: u64) -> Self {
        Self {
            size,
            scan: 0,
            pending: None,
            media: Vec::new(),
            movie: None,
            mappings: Mappings::default(),
            index_limit: MAX_INDEX,
        }
    }

    /// Accept a movie index of up to so many bytes. A larger one gives
    /// [Error::Limit] before it is requested. An hour of a flat recording
    /// takes about 9 MiB with one sound track and 70 MiB with 33.
    pub fn with_index_limit(mut self, bytes: u64) -> Self {
        self.index_limit = bytes;
        self
    }

    /// Register or replace a video sample entry mapping by FourCC before
    /// reading the movie. The mapping receives the complete entry box.
    pub fn with_video_mapping(
        mut self,
        code: [u8; 4],
        mapping: impl Mp4CodecMapping<Media = Video> + Send + Sync + 'static,
    ) -> Self {
        self.mappings.video.insert(
            code,
            Box::new(move |entry, base| {
                let desc = mapping
                    .stream_desc(entry, base)
                    .map_err(|_| Error::Unsupported("MP4 video mapping"))?;
                if desc.time_base != base {
                    return Err(Error::Invalid("MP4 video mapping time base"));
                }
                Ok(AnyStream::Video(Arc::new(desc)))
            }),
        );
        self
    }

    /// Register or replace an audio sample entry mapping by FourCC before
    /// reading the movie. The mapping receives the complete entry box.
    pub fn with_audio_mapping(
        mut self,
        code: [u8; 4],
        mapping: impl Mp4CodecMapping<Media = Audio> + Send + Sync + 'static,
    ) -> Self {
        self.mappings.audio.insert(
            code,
            Box::new(move |entry, base| {
                let desc = mapping
                    .stream_desc(entry, base)
                    .map_err(|_| Error::Unsupported("MP4 audio mapping"))?;
                if desc.time_base != base {
                    return Err(Error::Invalid("MP4 audio mapping time base"));
                }
                Ok(AnyStream::Audio(Arc::new(desc)))
            }),
        );
        self
    }

    /// Process a window starting at the absolute byte offset, until an event,
    /// a request for another range or end of input. No bytes are taken from
    /// the caller's window. Calling again after [Step::End] returns the same
    /// result until [Self::seek] moves the cursor.
    pub fn poll(&mut self, offset: u64, data: &Bytes) -> Result<Step> {
        loop {
            let mut waiting = false;
            if let Some(movie) = &mut self.movie {
                if let Some(track) = movie.tracks.get_mut(movie.announcing) {
                    movie.announcing += 1;
                    let description = track.peek()?.map_or(0, |s| s.description);
                    return Ok(Step::Event(track.announce(description)?));
                }

                // Minimize range changes while keeping decode order per track.
                let mut next = None;
                for (i, track) in movie.tracks.iter_mut().enumerate() {
                    if let Some(sample) = track.peek()?
                        && next.is_none_or(|(_, s): (_, SampleRef)| sample.offset < s.offset)
                    {
                        next = Some((i, sample));
                    }
                }
                if let Some((i, sample)) = next {
                    let track = &mut movie.tracks[i];
                    if sample.description != track.selected {
                        return Ok(Step::Event(track.announce(sample.description)?));
                    }
                    let Ok(description) = &track.descriptions[track.selected as usize] else {
                        track.advance();
                        continue;
                    };
                    let range = sample.offset..sample.end()?;
                    if range.end > self.size {
                        return Err(Error::Truncated);
                    }
                    if range.start < self.scan {
                        let i = self.media.partition_point(|r| r.end <= range.start);
                        if self
                            .media
                            .get(i)
                            .is_none_or(|r| range.start < r.start || range.end > r.end)
                        {
                            return Err(Error::Invalid("MP4 sample outside mdat"));
                        }
                        let Some(bytes) = window(offset, data, &range) else {
                            return Ok(Step::Read(range));
                        };
                        let timing = PacketTiming {
                            dts: Some(sample.dts),
                            pts: Some(sample.pts),
                            duration: Some(sample.duration.into()),
                        };
                        let packet = description.sample(bytes, timing, sample.sync);
                        track.advance();
                        return Ok(Step::Event(Event::Packet(packet)));
                    }
                    waiting = true;
                }
            }
            if self.scan == self.size {
                return if waiting {
                    Err(Error::Truncated)
                } else if self.movie.is_none() {
                    Err(Error::Invalid("missing moov"))
                } else {
                    Ok(Step::End)
                };
            }

            // Keep a header across range requests. A caller need never
            // resupply it along with a large moov or moof payload.
            let left = self.size - self.scan;
            let header = if let Some(header) = self.pending {
                header
            } else {
                if left < 8 {
                    return Err(Error::Truncated);
                }
                let range = self.scan..self.scan + 8;
                let Some(mut bytes) = window(offset, data, &range) else {
                    return Ok(Step::Read(range));
                };
                if bytes.starts_with(&1u32.to_be_bytes()) {
                    if left < 16 {
                        return Err(Error::Truncated);
                    }
                    let range = self.scan..self.scan + 16;
                    let Some(extended) = window(offset, data, &range) else {
                        return Ok(Step::Read(range));
                    };
                    bytes = extended;
                }
                Header::read(&bytes, left)?
            };
            let body = self.scan + header.width..self.scan + header.size;
            match &header.kind {
                b"moov" | b"moof" => {
                    let (limit, what) = if &header.kind == b"moov" {
                        (self.index_limit, "MP4 movie index")
                    } else {
                        (MAX_FRAGMENT, "MP4 fragment index")
                    };
                    if body.end - body.start > limit {
                        return Err(Error::Limit(what));
                    }
                    if waiting {
                        return Err(Error::Invalid("MP4 sample past next movie fragment"));
                    }
                    let Some(bytes) = window(offset, data, &body) else {
                        self.pending = Some(header);
                        return Ok(Step::Read(body));
                    };
                    if &header.kind == b"moov" {
                        if self.movie.is_some() {
                            return Err(Error::Invalid("duplicate moov"));
                        }
                        self.movie = Some(Movie::read(&bytes, &self.mappings)?);
                    } else {
                        let movie = self
                            .movie
                            .as_mut()
                            .ok_or(Error::Invalid("moof before moov"))?;
                        let budget = self.size.min(MAX_SAMPLES as u64) as usize;
                        fragment::read(movie, &bytes, self.scan, budget)?;
                    }
                }
                b"mdat" => {
                    // Our recordings have a box for each packet. Boxes that
                    // follow each other make one run, headers included.
                    let fragmented = self.movie.as_ref().is_some_and(|m| m.fragmented);
                    if let Some(last) = self.media.last_mut()
                        && last.end == self.scan
                    {
                        last.end = body.end;
                    } else {
                        if fragmented && self.media.len() == RECENT_RUNS {
                            self.media.drain(..RECENT_RUNS / 2);
                        } else if self.media.len() == MAX_RUNS {
                            return Err(Error::Limit("MP4 media boxes"));
                        }
                        self.media.push(body);
                    }
                }
                _ => {}
            }
            self.scan += header.size;
            self.pending = None;
        }
    }

    /// Demultiplex an entire in-memory file with the built-in mappings.
    pub fn read(data: &Bytes, mut emit: impl FnMut(Event)) -> Result<()> {
        let mut reader = Self::new(data.len() as u64);
        loop {
            match reader.poll(0, data)? {
                Step::Event(event) => emit(event),
                Step::End => return Ok(()),
                Step::Read(_) => return Err(Error::Truncated),
            }
        }
    }

    /// Seek in a flat file once the movie index is available. Start from
    /// the preceding sync sample in presentation time (or the first if
    /// earlier), align audio to it, and announce the selected tracks again.
    pub fn seek(&mut self, time: Timestamp) -> Result<()> {
        self.movie
            .as_mut()
            .ok_or(Error::Unsupported("seek before moov"))?
            .seek(time)
    }
}

fn window(offset: u64, data: &Bytes, range: &Range<u64>) -> Option<Bytes> {
    if range.is_empty() {
        return Some(Bytes::new());
    }
    let start = usize::try_from(range.start.checked_sub(offset)?).ok()?;
    let end = usize::try_from(range.end.checked_sub(offset)?).ok()?;
    (end <= data.len()).then(|| data.slice(start..end))
}

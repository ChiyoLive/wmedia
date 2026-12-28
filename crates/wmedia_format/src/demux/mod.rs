//! Container input. The caller supplies bytes and handles all IO.
//!
//! [MediaReader] reads files of all formats, tells what they contain and
//! seeks. The demuxers below it are also for live input and special cases.
//!
//! [Mp4Demuxer] requests ranges, including for a movie index at the end.
//! [MatroskaDemuxer], [MpegTsDemuxer] and [FlvDemuxer] consume successive chunks.
//! Route by the input track number. It is independent of the [crate::TrackId]
//! that each recording assigns on output.

// The parts that the formats share have functions that not all of them use.
#![cfg_attr(
    not(all(
        feature = "flac_demux",
        feature = "flv_demux",
        feature = "mkv_demux",
        feature = "mp3_demux",
        feature = "mp4_demux",
        feature = "mpeg_ts_demux",
        feature = "ogg_demux",
        feature = "wave_demux",
    )),
    allow(dead_code)
)]

mod audio;
#[cfg(any(
    feature = "flv_demux",
    feature = "mkv_demux",
    feature = "mpeg_ts_demux"
))]
mod clock;
mod feed;
#[cfg(feature = "flv_demux")]
mod flv;
mod mapping;
#[cfg(feature = "mkv_demux")]
mod matroska;
mod media;
#[cfg(feature = "mp4_demux")]
mod mp4;
#[cfg(feature = "mpeg_ts_demux")]
mod mpeg_ts;

pub use audio::FlacHeader;
#[cfg(feature = "flv_demux")]
pub use flv::{FlvCodec, FlvCodecMapping, FlvDemuxer};
#[cfg(feature = "mkv_demux")]
pub use matroska::{MatroskaCodecMapping, MatroskaDemuxer};
pub use media::{
    CodecTag, Description, Format, Length, MediaInfo, MediaReader, Precision, SeekState, Step,
    TrackInfo, TrackKind,
};
#[cfg(feature = "mp4_demux")]
pub use mp4::Mp4Demuxer;
#[cfg(feature = "mpeg_ts_demux")]
pub use mpeg_ts::{MpegTsCodecMapping, MpegTsDemuxer, PesInput};

use std::{fmt, ops::Range};
use wmedia_core::{AnyPacket, AnyStream, Bytes, Packet, PacketFlags, PacketTiming};

/// The input track number and the description in effect until the next change.
#[derive(Debug, Clone)]
pub struct Track {
    /// MP4 track ID, Matroska TrackNumber, MPEG-TS elementary PID
    /// or FLV track number (1 for video, 2 for audio). Single-track audio files use 1.
    pub id: u32,
    /// The same snapshot that the following packets carry.
    pub stream: AnyStream,
    /// Presentation range in track ticks, for example an MP4 edit. Keep packets
    /// outside it for decoding, but trim presentation to this range.
    pub presentation: Option<Range<i64>>,
    /// The WebM track declares a separate alpha bitstream.
    pub alpha: bool,
    // File entries carry a fixed NAL length and may include parameter sets.
    // TS splitters already identify the active sets and first coded slice.
    nal: Option<mapping::NalAccess>,
}

/// One access unit with its container-specific information.
#[derive(Debug, Clone)]
pub struct Sample {
    /// As in [Track::id].
    pub track: u32,
    /// Compressed data, timing and its own configuration snapshot.
    pub packet: AnyPacket,
    /// WebM BlockAdditional with BlockAddID 1, when present on an alpha track.
    pub alpha: Option<Bytes>,
    /// Matroska DiscardPadding. Trim positive values at the end and
    /// negative values at the beginning of the decoded block. Zero for other
    /// containers. MP4 tells what to trim with [Track::presentation].
    pub discard_padding_ns: i64,
}

/// Events are delivered in decode order within each track.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Event {
    /// [MediaReader::info] is there or has changed. Only from that reader.
    Info,
    /// A new track or a change of configuration, before its first sample.
    Track(Track),
    /// An access unit for one of the announced tracks.
    Packet(Sample),
    /// A track cannot be mapped. Other tracks remain usable.
    Unsupported {
        /// Input track number.
        track: u32,
        /// Unrecognized codec or unsupported representation.
        reason: &'static str,
    },
    /// Transport damage or a program change. Discard any dependent
    /// pictures and resume at a random access point.
    Discontinuity {
        /// The affected PID, or all tracks if the loss cannot be localized.
        track: Option<u32>,
    },
}

/// Input errors. After an error, reset or replace the demuxer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// End of input inside a required element.
    Truncated,
    /// Malformed input, with the field or structure that failed.
    Invalid(&'static str),
    /// An unsupported representation.
    Unsupported(&'static str),
    /// A size, timestamp or other resource limit.
    Limit(&'static str),
    /// Data submitted after a successful finish.
    Finished,
    /// [MediaReader::scan] must make an index before this seek.
    NeedsScan,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("truncated container input"),
            Self::Invalid(field) => write!(f, "invalid {field}"),
            Self::Unsupported(field) => write!(f, "unsupported {field}"),
            Self::Limit(field) => write!(f, "{field} exceeds the demuxer limit"),
            Self::Finished => f.write_str("input already finished"),
            Self::NeedsScan => f.write_str("seeking needs a scan of the file"),
        }
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

// Bound allocations controlled by a length field. Skip unneeded data
// without buffering it, even when it is larger than these limits.
const MAX_SAMPLE: usize = 64 << 20;
const MAX_CONFIG: usize = 1 << 20;
const MAX_TRACKS: usize = 256;
const TIME: Error = Error::Limit("timestamp");

impl Track {
    fn new(id: u32, stream: AnyStream) -> Self {
        Self {
            id,
            stream,
            presentation: None,
            alpha: false,
            nal: None,
        }
    }

    fn from_entry(id: u32, stream: AnyStream) -> Result<Self> {
        let mut track = Self::new(id, stream);
        if let AnyStream::Video(desc) = &track.stream {
            track.nal = mapping::NalAccess::read(&desc.codec)?;
        }
        Ok(track)
    }

    fn sample(&self, data: Bytes, timing: PacketTiming, key: bool) -> Sample {
        let packet = match &self.stream {
            AnyStream::Video(stream) => AnyPacket::Video(Packet {
                flags: PacketFlags {
                    random_access: key && self.nal.is_none_or(|nal| nal.can_start(&data)),
                },
                stream: stream.clone(),
                data,
                timing,
            }),
            AnyStream::Audio(stream) => AnyPacket::Audio(Packet {
                stream: stream.clone(),
                data,
                timing,
                flags: PacketFlags { random_access: key },
            }),
        };
        Sample {
            track: self.id,
            packet,
            alpha: None,
            discard_padding_ns: 0,
        }
    }
}

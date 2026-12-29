// Its examples need these features, so other builds do not test them.
#![cfg_attr(
    any(
        not(doctest),
        all(
            feature = "mp4_demux",
            feature = "mp4_mux",
            feature = "flv_mux",
            feature = "mpeg_ts_mux"
        )
    ),
    doc = include_str!("../README.md")
)]
#![forbid(unsafe_code)]

use wmedia_core::{Bytes, StreamDesc, TimeBase};

/// Identifies a track within a single recording. The picture has 1. Sound
/// tracks count on from 2 as they are added, and MP4 stores these numbers.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TrackId(pub u32);

/// Implement on a local adapter type to add a format without changing either crate.
/// Implementations must validate codec, framing and initialization data.
pub trait Mp4CodecMapping {
    /// Audio or video category.
    type Media;
    /// Unsupported representations and malformed entries are explicit errors.
    type Error;

    /// Encode a complete sample entry for a supported stream.
    fn sample_entry(&self, desc: &StreamDesc<Self::Media>) -> Result<Bytes, Self::Error>;
    /// Parse an entry using the track time base supplied by the container.
    fn stream_desc(
        &self,
        entry: Bytes,
        time_base: TimeBase,
    ) -> Result<StreamDesc<Self::Media>, Self::Error>;
}

#[cfg(feature = "demux")]
pub mod demux;
#[cfg(feature = "mux")]
mod error;
#[cfg(feature = "flv_mux")]
pub mod flv;
#[cfg(feature = "mpeg_ts_mux")]
mod mpeg_ts;
// MP4 and FLV share the recording. Some of it serves only one of them.
#[cfg(any(feature = "mp4_mux", feature = "flv_mux"))]
#[cfg_attr(not(all(feature = "mp4_mux", feature = "flv_mux")), allow(dead_code))]
mod journal;
#[cfg(any(feature = "mp4_mux", feature = "flv_mux"))]
#[cfg_attr(not(all(feature = "mp4_mux", feature = "flv_mux")), allow(dead_code))]
mod mp4;
#[cfg(any(feature = "mp4_mux", feature = "flv_mux"))]
#[cfg_attr(not(all(feature = "mp4_mux", feature = "flv_mux")), allow(dead_code))]
mod recording;
#[cfg(feature = "mp4_mux")]
mod recovery;
#[cfg(feature = "mux")]
pub use error::{MuxError, TrackError};
#[cfg(any(feature = "mp4_mux", feature = "flv_mux"))]
pub use journal::{Checkpoint, Journal};
#[cfg(feature = "mpeg_ts_mux")]
pub use mpeg_ts::MpegTsMuxer;
#[cfg(any(feature = "mp4_mux", feature = "flv_mux"))]
pub use recording::{
    AudioTrack, AudioWrite, Capabilities, Container, Content, Finished, Patch, Recording, Started,
    TrackReport,
};
#[cfg(feature = "mp4_mux")]
pub use recovery::{RecoverError, Recovered, Recovery};

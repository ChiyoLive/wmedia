#![doc = include_str!("../README.md")]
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

pub mod demux;
pub mod flv;
mod journal;
mod mp4;
mod recording;
mod recovery;
pub use journal::{Checkpoint, Journal};
pub use recording::{
    AudioTrack, AudioWrite, Capabilities, Container, Content, Finished, MuxError, Patch, Recording,
    Started, TrackError, TrackReport,
};
pub use recovery::{RecoverError, Recovered, Recovery};

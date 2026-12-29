//! What the writers reject.
use crate::TrackId;

/// Rejected input leaves the muxer as it was, so later input still works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuxError {
    /// Unsupported codec, sample layout or malformed configuration.
    Unsupported,
    /// The container cannot do this, or a track that was not announced got a
    /// packet. See [Container::capabilities](crate::Container::capabilities).
    Container,
    /// A track name contains a zero character.
    Name,
    /// Start a new recording or muxer for this stream configuration.
    ConfigurationChanged,
    /// Missing or non-monotonic decode time, negative composition delay or timestamp overflow.
    Timestamp,
    /// Container field or index size limit exceeded. What is there can still
    /// be finished.
    Limit,
    /// No picture has started the recording yet.
    NotStarted,
    /// A journal must begin before the first picture, [Recording::checkpoint](crate::Recording::checkpoint)
    /// needs one, and [Recording::finish](crate::Recording::finish) needs an index in memory.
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
            Self::Timestamp => "invalid timestamp",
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

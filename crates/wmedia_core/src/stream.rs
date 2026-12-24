use crate::{Bytes, TimeBase};
use std::{num::NonZeroU32, sync::Arc};

/// Stable format identity shared by independent implementations.
/// Use a domain-qualified identifier for private formats.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct CodecId(pub &'static str);

/// Identifies the representation of packet bytes and initialization data.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct FramingId(pub &'static str);

/// Video stream properties independent of the decoded pixel layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Video {
    /// Visible width in pixels.
    pub width: NonZeroU32,
    /// Visible height in pixels.
    pub height: NonZeroU32,
}

impl Video {
    /// Returns `None` when a dimension is zero.
    pub fn new(width: u32, height: u32) -> Option<Self> {
        Some(Self {
            width: NonZeroU32::new(width)?,
            height: NonZeroU32::new(height)?,
        })
    }
}

/// Audio stream properties independent of PCM storage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Audio {
    /// Sample frames per second.
    pub sample_rate: NonZeroU32,
    /// Channel count. Channel order must come from the format or an explicit layout.
    pub channels: NonZeroU32,
}

/// An open format contract. Implement this in the format crate.
pub trait Codec {
    /// Usually [Video] or [Audio].
    type Media;
    /// Validated format-specific configuration.
    type Config;
    /// Identifies the format, independent of encoder implementation.
    const ID: CodecId;
    /// Exports common properties, framing and initialization data for this configuration.
    fn describe(config: &Self::Config) -> (Self::Media, FramingId, Bytes);
}

/// Portable parameters for consumers that do not depend on the producing crate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodecParameters {
    /// Encoded format.
    pub codec: CodecId,
    /// Representation expected by the consumer.
    pub framing: FramingId,
    /// Decoder initialization bytes in the agreed representation.
    pub init_data: Bytes,
}

/// One configuration snapshot. Replace the entire snapshot when configuration changes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamDesc<M> {
    /// Media-specific properties.
    pub media: M,
    /// Portable encoded format description.
    pub codec: CodecParameters,
    /// Common unit for packet timestamps and durations.
    pub time_base: TimeBase,
}

impl<M> StreamDesc<M> {
    /// Exports a typed configuration once for sharing across packets.
    pub fn for_codec<C: Codec<Media = M>>(config: &C::Config, time_base: TimeBase) -> Arc<Self> {
        let (media, framing, init_data) = C::describe(config);
        Arc::new(Self {
            media,
            codec: CodecParameters {
                codec: C::ID,
                framing,
                init_data,
            },
            time_base,
        })
    }
}

/// All fields use the stream time base. None means unknown.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PacketTiming {
    /// Presentation time.
    pub pts: Option<i64>,
    /// Decode time.
    pub dts: Option<i64>,
    /// Number of ticks occupied by this sample.
    pub duration: Option<u64>,
}

/// Information about sample dependencies.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PacketFlags {
    /// Decoding can begin here with the attached configuration.
    pub random_access: bool,
}

/// One compressed sample. A clone shares bytes and description, but owns its timing.
///
/// Media categories are checked at compile time.
///
/// ```compile_fail,E0308
/// use wmedia_core::{Audio, Packet, Video};
/// fn video_only(_: Packet<Video>) {}
/// fn route(audio: Packet<Audio>) {
///     video_only(audio);
/// }
/// ```
#[derive(Clone, Debug)]
pub struct Packet<M> {
    /// Configuration that applies to this exact sample.
    pub stream: Arc<StreamDesc<M>>,
    /// Encoded data in the declared framing.
    pub data: Bytes,
    /// Sample timestamps and duration.
    pub timing: PacketTiming,
    /// Sample dependency metadata.
    pub flags: PacketFlags,
}

/// Stream description at a dynamic discovery boundary.
#[derive(Clone, Debug)]
pub enum AnyStream {
    /// Video track.
    Video(Arc<StreamDesc<Video>>),
    /// Audio track.
    Audio(Arc<StreamDesc<Audio>>),
}

/// Encoded sample at a dynamic demux or registry boundary.
#[derive(Clone, Debug)]
pub enum AnyPacket {
    /// Compressed video.
    Video(Packet<Video>),
    /// Compressed audio.
    Audio(Packet<Audio>),
}

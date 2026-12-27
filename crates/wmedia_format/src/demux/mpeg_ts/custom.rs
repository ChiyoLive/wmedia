//! Application-supplied elementary stream parsers.
use super::{Event, MpegTsDemuxer, Result, Track, clock_base};
use crate::demux::Sample;
use std::sync::Arc;
use wmedia_core::{AnyPacket, AnyStream, Audio, Packet, PacketTiming, StreamDesc, TimeBase, Video};

/// Input to one elementary stream parser on one PID. An access unit
/// can span multiple PES packets. Avoid assuming one picture per PES.
#[derive(Clone, Copy, Debug)]
pub enum PesInput<'a> {
    /// A complete PES header. The timestamps use the unwrapped 90 kHz
    /// program clock and refer to the first access unit starting here.
    Start {
        /// PES stream_id, distinct from the transport PID.
        stream_id: u8,
        /// The sender set data_alignment_indicator.
        aligned: bool,
        /// Unknown times are absent.
        timing: PacketTiming,
    },
    /// A borrowed fragment without the PES header.
    Data(&'a [u8]),
    /// The declared payload is complete or an unbounded PES ended.
    End,
    /// A loss or clock discontinuity. Discard partial data and timestamps.
    Reset,
    /// End of input. Emit any remaining complete access units.
    Finish,
}

/// The elementary stream parser for a user-defined PES stream type.
/// Create a fresh parser for each PID in the selected program.
///
/// Emit a typed packet for each access unit. Share its stream description
/// until the configuration changes. [super::Error::Unsupported] stops
/// this PID alone. Bound any data retained between calls.
pub trait MpegTsCodecMapping {
    /// Either [Audio] or [Video].
    type Media;

    /// Consume a fragment or a boundary, producing zero or more packets.
    fn push(
        &mut self,
        input: PesInput<'_>,
        emit: &mut dyn FnMut(Packet<Self::Media>),
    ) -> Result<()>;
}

pub(super) type Handler =
    Box<dyn FnMut(PesInput<'_>, &mut dyn FnMut(Event)) -> Result<()> + Send + Sync>;
pub(super) type Factory = Arc<dyn Fn(u32, &[u8]) -> Result<Handler> + Send + Sync>;

impl MpegTsDemuxer {
    /// Register a video parser for a PMT stream type that carries PES data.
    /// `open` receives the complete ES descriptor loop and the 90 kHz clock.
    /// The last registration for a type takes precedence over the built-in parser.
    pub fn with_video_mapping<M: MpegTsCodecMapping<Media = Video> + Send + Sync + 'static>(
        mut self,
        stream_type: u8,
        open: impl Fn(&[u8], TimeBase) -> Result<M> + Send + Sync + 'static,
    ) -> Self {
        self.mappings.codecs.insert(
            stream_type,
            factory(open, AnyStream::Video, AnyPacket::Video),
        );
        self
    }

    /// Register an audio parser. See [Self::with_video_mapping] for the
    /// arguments and the order in which mappings apply.
    pub fn with_audio_mapping<M: MpegTsCodecMapping<Media = Audio> + Send + Sync + 'static>(
        mut self,
        stream_type: u8,
        open: impl Fn(&[u8], TimeBase) -> Result<M> + Send + Sync + 'static,
    ) -> Self {
        self.mappings.codecs.insert(
            stream_type,
            factory(open, AnyStream::Audio, AnyPacket::Audio),
        );
        self
    }
}

fn factory<T: Send + Sync + 'static, M: MpegTsCodecMapping<Media = T> + Send + Sync + 'static>(
    open: impl Fn(&[u8], TimeBase) -> Result<M> + Send + Sync + 'static,
    stream: fn(Arc<StreamDesc<T>>) -> AnyStream,
    packet: fn(Packet<T>) -> AnyPacket,
) -> Factory {
    Arc::new(move |id, descriptors| {
        let mut parser = open(descriptors, clock_base())?;
        let mut desc = None;
        Ok(Box::new(move |input, emit| {
            parser.push(input, &mut |sample| {
                if desc
                    .as_ref()
                    .is_none_or(|prev| !Arc::ptr_eq(prev, &sample.stream))
                {
                    desc = Some(sample.stream.clone());
                    emit(Event::Track(Track::new(id, stream(sample.stream.clone()))));
                }
                emit(Event::Packet(Sample {
                    track: id,
                    packet: packet(sample),
                    alpha: None,
                    discard_padding_ns: 0,
                }));
            })
        }))
    })
}

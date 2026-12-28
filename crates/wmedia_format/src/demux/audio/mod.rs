//! Whole audio files with one independently timed track. The host owns all IO.
#[cfg(feature = "flac_demux")]
mod flac;
mod flac_header;
#[cfg(any(feature = "flac_demux", feature = "mp3_demux", feature = "ogg_demux"))]
mod frames;
#[cfg(feature = "mp3_demux")]
mod mp3;
#[cfg(feature = "ogg_demux")]
mod ogg;
#[cfg(feature = "wave_demux")]
mod wave;

pub use flac_header::FlacHeader;

use super::{
    Error, Result, Track,
    media::{Container, compiled},
};
use std::sync::Arc;
use wmedia_core::{
    AnyStream, Audio, Bytes, CodecId, CodecParameters, FramingId, PacketTiming, StreamDesc,
    TimeBase,
};

type Reader = Box<dyn Container + Send + Sync>;

pub(super) fn recognize(data: &[u8]) -> Result<Option<Reader>> {
    if !data.is_empty()
        && data.len() < 4
        && [b"OggS".as_slice(), b"fLaC", b"RIFF", b"ID3"]
            .iter()
            .any(|magic| magic.starts_with(data))
    {
        return Err(Error::Truncated);
    }
    if data.starts_with(b"OggS") {
        return compiled!(
            "ogg_demux",
            "Ogg",
            Some(Box::<ogg::Ogg>::default() as Reader)
        );
    }
    #[cfg(feature = "mp3_demux")]
    let mp3 = mp3::looks_like_layer3(data);
    #[cfg(not(feature = "mp3_demux"))]
    let mp3 = false;
    if mp3 || data.starts_with(b"ID3") {
        return compiled!(
            "mp3_demux",
            "MP3",
            Some(Box::<frames::Framed<mp3::Mp3>>::default() as Reader)
        );
    }
    if data.starts_with(b"fLaC") {
        return compiled!(
            "flac_demux",
            "FLAC",
            Some(Box::<frames::Framed<flac::Flac>>::default() as Reader)
        );
    }
    if data.starts_with(b"RIFF") {
        match data.get(8..12) {
            Some(b"WAVE") => {
                return compiled!(
                    "wave_demux",
                    "WAVE",
                    Some(Box::<wave::Wave>::default() as Reader)
                );
            }
            None => return Err(Error::Truncated),
            _ => {}
        }
    }
    if data.starts_with(b"RF64") {
        return Err(Error::Unsupported("RF64"));
    }
    if matches!(data.get(8..12), Some(b"AIFF" | b"AIFC")) && data.starts_with(b"FORM") {
        return Err(Error::Unsupported("AIFF"));
    }
    if data.starts_with(b"MAC ") {
        return Err(Error::Unsupported("Monkey's Audio"));
    }
    Ok(None)
}

fn stream(media: Audio, codec: &'static str, framing: &'static str, init_data: Bytes) -> Track {
    let stream = StreamDesc {
        media,
        time_base: TimeBase::from_sample_rate(media.sample_rate),
        codec: CodecParameters {
            codec: CodecId(codec),
            framing: FramingId(framing),
            init_data,
        },
    };
    Track::new(1, AnyStream::Audio(Arc::new(stream)))
}

fn timing(at: i64, frames: u64) -> PacketTiming {
    PacketTiming {
        pts: Some(at),
        dts: Some(at),
        duration: Some(frames),
    }
}

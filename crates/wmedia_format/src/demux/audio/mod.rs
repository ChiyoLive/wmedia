//! Whole audio files with one independently timed track. The host owns all IO.
mod flac;
mod frames;
mod mp3;
mod ogg;
mod wave;

pub use flac::FlacHeader;

use super::{Error, Result, Track, media::Container};
use std::sync::Arc;
use wmedia_core::{
    AnyStream, Audio, Bytes, CodecId, CodecParameters, FramingId, PacketTiming, StreamDesc,
    TimeBase,
};

pub(super) fn recognize(data: &[u8]) -> Result<Option<Box<dyn Container + Send + Sync>>> {
    if !data.is_empty()
        && data.len() < 4
        && [b"OggS".as_slice(), b"fLaC", b"RIFF", b"ID3"]
            .iter()
            .any(|magic| magic.starts_with(data))
    {
        return Err(Error::Truncated);
    }
    if data.starts_with(b"OggS") {
        return Ok(Some(Box::<ogg::Ogg>::default()));
    }
    if data.starts_with(b"ID3") || mp3::looks_like_layer3(data) {
        return Ok(Some(Box::<frames::Framed<mp3::Mp3>>::default()));
    }
    if data.starts_with(b"fLaC") {
        return Ok(Some(Box::<frames::Framed<flac::Flac>>::default()));
    }
    if data.starts_with(b"RIFF") {
        match data.get(8..12) {
            Some(b"WAVE") => return Ok(Some(Box::<wave::Wave>::default())),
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

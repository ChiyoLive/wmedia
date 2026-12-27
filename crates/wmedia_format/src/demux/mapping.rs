//! Packet representations shared by the file formats. MP4, Matroska and FLV
//! carry the same AVC/HEVC configuration records and length prefixes.
use super::{Error, MAX_CONFIG, Result};
use std::sync::Arc;
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_av1::Av1;
use wmedia_core::{
    AnyStream, Bytes, Codec, CodecId, CodecParameters, FramingId, StreamDesc, TimeBase, Video,
};
use wmedia_h264::{H264, avc::AvcRecord, nal};
use wmedia_h265::{H265, HevcRecord};
use wmedia_opus::{Opus, OpusHead};
use wmedia_vp9::Vp9;

pub(super) enum Picture {
    Avc,
    Hevc,
    Vp8,
    Vp9,
    Av1,
}

pub(super) fn video(
    kind: Picture,
    size: Video,
    base: TimeBase,
    mut init: Bytes,
) -> Result<AnyStream> {
    if init.len() > MAX_CONFIG {
        return Err(Error::Limit("video configuration"));
    }
    let (codec, framing) = match kind {
        Picture::Avc => (H264::ID, wmedia_h264::LENGTH_PREFIXED),
        Picture::Hevc => (H265::ID, wmedia_h265::LENGTH_PREFIXED),
        Picture::Vp8 => {
            init = Bytes::new();
            (CodecId("vp8"), FramingId("vp8/frame"))
        }
        Picture::Vp9 => return Ok(AnyStream::Video(StreamDesc::for_codec::<Vp9>(&size, base))),
        Picture::Av1 => {
            // The four-byte record may omit the sequence header. In that
            // case the decoder must take it from the bitstream.
            if !init.is_empty() && (init.len() < 4 || init[0] != 0x81) {
                return Err(Error::Invalid("av1C"));
            }
            if init.len() == 4 {
                init = Bytes::new();
            }
            (Av1::ID, wmedia_av1::UNITS)
        }
    };
    Ok(AnyStream::Video(Arc::new(StreamDesc {
        media: size,
        time_base: base,
        codec: CodecParameters {
            codec,
            framing,
            init_data: init,
        },
    })))
}

pub(super) fn aac(init: Bytes, base: TimeBase) -> Result<AnyStream> {
    if init.len() > MAX_CONFIG {
        return Err(Error::Limit("AAC configuration"));
    }
    let config = AudioSpecificConfig::read(&init).map_err(|e| match e {
        wmedia_aac::Error::Unsupported => Error::Unsupported("AAC configuration"),
        _ => Error::Invalid("AudioSpecificConfig"),
    })?;
    Ok(AnyStream::Audio(Arc::new(StreamDesc {
        media: config.media(),
        time_base: base,
        codec: CodecParameters {
            codec: Aac::ID,
            framing: FramingId("aac/raw"),
            init_data: init,
        },
    })))
}

pub(super) fn opus(head: &[u8], base: TimeBase) -> Result<AnyStream> {
    let config = OpusHead::read(head).map_err(|e| match e {
        wmedia_opus::Error::Unsupported { setting } => Error::Unsupported(setting),
        _ => Error::Invalid("OpusHead"),
    })?;
    Ok(AnyStream::Audio(StreamDesc::for_codec::<Opus>(
        &config, base,
    )))
}

// An stss entry or a SimpleBlock flag cannot turn a non-IDR H.264
// picture into a safe starting point. Parameter sets may precede the
// first slice in the sample (avc3, hev1) or be in the track entry.
#[derive(Clone, Copy, Debug)]
pub(super) struct NalAccess {
    length: usize,
    hevc: bool,
    sps: bool,
    pps: bool,
}

impl NalAccess {
    pub(super) fn read(codec: &CodecParameters) -> Result<Option<Self>> {
        let (hevc, length, units) = match (codec.codec, codec.framing) {
            (H264::ID, wmedia_h264::LENGTH_PREFIXED) => {
                let record =
                    AvcRecord::read(&codec.init_data).map_err(|_| Error::Invalid("avcC"))?;
                (false, record.length_size, record.units)
            }
            (H265::ID, wmedia_h265::LENGTH_PREFIXED) => {
                let record =
                    HevcRecord::read(&codec.init_data).map_err(|_| Error::Invalid("hvcC"))?;
                (true, record.length_size, record.units)
            }
            _ => return Ok(None),
        };
        let mut info = Self {
            length,
            hevc,
            sps: false,
            pps: false,
        };
        for unit in units {
            info.inspect(&unit);
        }
        Ok(Some(info))
    }

    // Read configuration once per description. A packet can only rely
    // on that snapshot and on its own in-band sets when joining midstream.
    pub(super) fn can_start(mut self, data: &[u8]) -> bool {
        for unit in nal::units_behind_lengths(data, self.length) {
            if let Some(key) = self.inspect(unit) {
                return key && self.sps && self.pps;
            }
        }
        false
    }

    fn inspect(&mut self, unit: &[u8]) -> Option<bool> {
        if self.hevc {
            let header = wmedia_h265::nal::Header::read(unit).filter(|h| h.layer == 0)?;
            match header.kind {
                33 if unit.len() > 2 => self.sps = true,
                34 if unit.len() > 2 => self.pps = true,
                _ if header.is_slice() => return Some(header.is_random_access()),
                _ => {}
            }
        } else {
            let &header = unit.first()?;
            match header & 0x9f {
                7 if unit.len() > 1 => self.sps = true,
                8 if unit.len() > 1 => self.pps = true,
                1..=5 => return Some(header & 31 == 5),
                _ => {}
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sync_flag_needs_an_idr_and_configuration_at_the_join() {
        let mut codec = CodecParameters {
            codec: H264::ID,
            framing: wmedia_h264::LENGTH_PREFIXED,
            init_data: Bytes::from_static(&[1, 66, 0, 30, 0xfc, 0xe0, 0]),
        };
        let bare = NalAccess::read(&codec).unwrap().unwrap();
        assert!(!bare.can_start(&[2, 0x65, 0xb8]));
        assert!(bare.can_start(&[2, 0x67, 1, 2, 0x68, 2, 2, 0x65, 0xb8]));
        // No earlier sample's in-band sets can be assumed on a fresh join.
        assert!(!bare.can_start(&[2, 0x65, 0xb8]));
        codec.init_data =
            Bytes::from_static(&[1, 66, 0, 30, 0xfc, 0xe1, 0, 2, 0x67, 1, 1, 0, 2, 0x68, 2]);
        let configured = NalAccess::read(&codec).unwrap().unwrap();
        assert!(!configured.can_start(&[2, 0x41, 0xb8, 2, 0x65, 0xb8]));
        assert!(configured.can_start(&[2, 9, 0xf0, 2, 0x65, 0xb8]));
        assert!(!configured.can_start(&[4, 0x65]));
    }
}

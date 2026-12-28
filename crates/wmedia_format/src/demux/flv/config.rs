//! Convert FLV codec initialization data into a typed stream snapshot.
//! FLV does not carry a reliable frame size outside of the bitstream.
use super::{
    Error,
    FlvCodec::{self, FourCc, Legacy},
    Result, base,
    mapping::{self, Picture},
};
use wmedia_core::{AnyStream, Bytes, Video};
use wmedia_h264::avc::AvcRecord;
use wmedia_h265::HevcRecord;

const AVC: FlvCodec = FourCc(*b"avc1");
const HEVC: FlvCodec = FourCc(*b"hvc1");
const AV1: FlvCodec = FourCc(*b"av01");
const VP8: FlvCodec = FourCc(*b"vp08");
const VP9: FlvCodec = FourCc(*b"vp09");
pub(super) const OPUS: FlvCodec = FourCc(*b"Opus");
const AAC: FlvCodec = FourCc(*b"mp4a");

pub(super) fn is_aac(codec: FlvCodec) -> bool {
    matches!(codec, Legacy(10) | AAC)
}

/// For formats that omit dimensions from the sequence header, wait for
/// a key picture before publishing a description or delivering frames.
pub(super) fn sequence(video: bool, codec: FlvCodec, init: &[u8]) -> Result<Option<AnyStream>> {
    if !video {
        return match codec {
            _ if is_aac(codec) => mapping::aac(Bytes::copy_from_slice(init), base()).map(Some),
            OPUS if init.is_empty() => Ok(None),
            OPUS => mapping::opus(init, base()).map(Some),
            _ => Err(Error::Unsupported("FLV audio codec")),
        };
    }
    // Copy the bounded record so a long-lived track won't pin a file.
    let init = Bytes::copy_from_slice(init);
    let (kind, size) = match codec {
        Legacy(7) | AVC => {
            let record = AvcRecord::read(&init).map_err(|_| Error::Invalid("avcC"))?;
            let unit = record
                .units
                .iter()
                .find(|u| u.first().is_some_and(|b| b & 31 == 7))
                .ok_or(Error::Invalid("missing AVC SPS"))?;
            let sps = wmedia_h264::Sps::read(unit).map_err(|e| match e {
                wmedia_h264::Error::Unsupported(_) => Error::Unsupported("AVC sequence"),
                _ => Error::Invalid("AVC SPS"),
            })?;
            (Picture::Avc, sps.size())
        }
        HEVC => {
            let record = HevcRecord::read(&init).map_err(|_| Error::Invalid("hvcC"))?;
            let unit = record
                .units
                .iter()
                .find(|u| wmedia_h265::nal::Header::read(u).is_some_and(|h| h.kind == 33))
                .ok_or(Error::Invalid("missing HEVC SPS"))?;
            let sps = wmedia_h265::Sps::read(unit).map_err(|e| match e {
                wmedia_h265::Error::Unsupported(_) => Error::Unsupported("HEVC sequence"),
                _ => Error::Invalid("HEVC SPS"),
            })?;
            (Picture::Hevc, sps.size())
        }
        // A live encoder may send an empty start before it has produced
        // av1C. Wait for the next start or an in-band sequence header.
        AV1 if init.is_empty() => return Ok(None),
        AV1 => match wmedia_av1::Av1Record::read(init.clone()) {
            Ok(record) => (Picture::Av1, Some(record.size)),
            Err(wmedia_av1::Error::MissingSequence) => return Ok(None),
            Err(wmedia_av1::Error::Unsupported(_)) => {
                return Err(Error::Unsupported("AV1 sequence"));
            }
            _ => return Err(Error::Invalid("av1C")),
        },
        VP8 | VP9 => return Ok(None),
        _ => return Err(Error::Unsupported("FLV video codec")),
    };
    let size = size.ok_or(Error::Invalid("FLV picture size"))?;
    mapping::video(kind, size, base(), init).map(Some)
}

pub(super) fn first_frame(codec: FlvCodec, data: &[u8]) -> Result<AnyStream> {
    let (kind, size) = match codec {
        VP8 => {
            // RFC 6386 section 9.1. A key frame begins with a three-byte
            // frame tag, the sync code and two little-endian dimensions.
            let [tag, _, _, 0x9d, 0x01, 0x2a, a, b, c, d, ..] = *data else {
                return Err(Error::Invalid("VP8 key frame"));
            };
            if tag & 1 != 0 {
                return Err(Error::Invalid("VP8 key frame"));
            }
            let size = |lo, hi| u32::from(u16::from_le_bytes([lo, hi]) & 0x3fff);
            (Picture::Vp8, Video::new(size(a, b), size(c, d)))
        }
        VP9 => {
            let frames = wmedia_vp9::frames(data).map_err(|_| Error::Invalid("VP9 superframe"))?;
            let first = frames
                .first()
                .ok_or(Error::Invalid("empty VP9 superframe"))?;
            let frame = wmedia_vp9::Headers::default()
                .read(first)
                .map_err(|_| Error::Invalid("VP9 key frame"))?;
            let wmedia_vp9::Frame::Coded(header) = frame else {
                return Err(Error::Invalid("VP9 key frame"));
            };
            (Picture::Vp9, header.size())
        }
        AV1 => {
            let mut size = None;
            for unit in wmedia_av1::units(data) {
                let unit = unit.map_err(|_| Error::Invalid("AV1 OBU"))?;
                if unit.kind == wmedia_av1::UnitKind::Sequence {
                    size = wmedia_av1::Sequence::read(unit.data)
                        .map_err(|_| Error::Invalid("AV1 sequence"))?
                        .size();
                    break;
                }
            }
            (Picture::Av1, size)
        }
        OPUS => {
            let info =
                wmedia_opus::PacketInfo::read(data).map_err(|_| Error::Invalid("Opus packet"))?;
            return opus_channels(1 + u8::from(info.stereo));
        }
        _ => return Err(Error::Invalid("missing FLV sequence header")),
    };
    let size = size.ok_or(Error::Invalid("FLV picture size"))?;
    mapping::video(kind, size, base(), Bytes::new())
}

pub(super) fn opus_channels(channels: u8) -> Result<AnyStream> {
    let head = wmedia_opus::OpusHead::new(u32::from(channels)).map_err(|e| match e {
        wmedia_opus::Error::Unsupported { setting } => Error::Unsupported(setting),
        _ => Error::Invalid("Opus channels"),
    })?;
    mapping::opus(&head.write(), base())
}

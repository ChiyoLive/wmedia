//! Media tag headers in Adobe FLV and Veovera Enhanced RTMP v2.
use super::{Error, FlvCodec, Result, reader::Tag};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Start,
    End,
    Channels,
    Frame,
    // Legacy audio/video formats without a separate sequence header.
    Unframed,
}

pub(super) struct Header {
    pub codec: FlvCodec,
    pub kind: Kind,
    pub key: bool,
    pub offset: usize,
    pub cts: i64,
}

impl Header {
    pub fn read(tag: &Tag) -> Result<Option<Self>> {
        if tag.filtered {
            return Err(Error::Unsupported("filtered FLV tag"));
        }
        let data = tag.body.as_ref();
        let &flags = data.first().ok_or(Error::Invalid("empty FLV media tag"))?;
        let frame_type = (flags >> 4) & 7;
        if tag.video && frame_type == 5 {
            return Ok(None); // Video command, not a frame.
        }
        let enhanced = if tag.video {
            flags & 0x80 != 0
        } else {
            flags >> 4 == 9
        };
        let key = !tag.video || matches!(frame_type, 1 | 4);
        let (codec, kind, mut offset, has_cts) = if enhanced {
            let packet = flags & 15;
            let kind = match packet {
                0 => Kind::Start,
                1 => Kind::Frame,
                2 => Kind::End,
                3 if tag.video => Kind::Frame,
                4 if tag.video => return Ok(None), // Metadata
                4 => Kind::Channels,
                _ => return Err(Error::Unsupported("enhanced FLV packet type")),
            };
            let code = *data[1..]
                .first_chunk::<4>()
                .ok_or(Error::Invalid("FLV FourCC"))?;
            // VP8/9 and AV1 never have a CTS field. CodedFramesX (3)
            // omits it for AVC, HEVC and VVC when its value is zero.
            let has_cts = tag.video && packet == 1 && matches!(&code, b"avc1" | b"hvc1" | b"vvc1");
            (FlvCodec::FourCc(code), kind, 5, has_cts)
        } else {
            let code = if tag.video { flags & 15 } else { flags >> 4 };
            let codec = FlvCodec::Legacy(code);
            if (tag.video && code == 7) || (!tag.video && code == 10) {
                let kind = match data.get(1) {
                    Some(0) => Kind::Start,
                    Some(1) => Kind::Frame,
                    Some(2) if tag.video => Kind::End,
                    _ => return Err(Error::Invalid("FLV AVC/AAC packet type")),
                };
                (codec, kind, 2, tag.video)
            } else {
                (codec, Kind::Unframed, 1, false)
            }
        };
        let mut cts = 0;
        if has_cts {
            let &[a, b, c] = data[offset..]
                .first_chunk()
                .ok_or(Error::Invalid("FLV composition time"))?;
            offset += 3;
            cts = i64::from(i32::from_be_bytes([a, b, c, 0]) >> 8);
        }
        Ok(Some(Self {
            codec,
            kind,
            key,
            offset,
            cts,
        }))
    }
}

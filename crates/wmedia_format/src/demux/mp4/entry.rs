// Adapted from mp4-rust 0.14.0, src/mp4box/{stsd,avc1,mp4a}.rs (MIT).
// See LICENSE-mp4-rust. Use bounded slices, retain all descriptions, and
// pass the decoder record through in its original byte representation.
use super::{
    Error, MAX_CONFIG, Result,
    boxes::{Atom, Cursor, find, require},
    mapping::{self, Picture},
};
use std::collections::BTreeMap;
use wmedia_core::{AnyStream, Bytes, TimeBase, Video};

type Adapter = Box<dyn Fn(Bytes, TimeBase) -> Result<AnyStream> + Send + Sync>;

#[derive(Default)]
pub(super) struct Mappings {
    pub video: BTreeMap<[u8; 4], Adapter>,
    pub audio: BTreeMap<[u8; 4], Adapter>,
}

impl Mappings {
    pub fn describe(&self, video: bool, entry: Atom<'_>, base: TimeBase) -> Result<AnyStream> {
        let fourcc = &entry.kind;
        let custom = if video { &self.video } else { &self.audio };
        if let Some(adapter) = custom.get(fourcc) {
            if entry.whole.len() > MAX_CONFIG {
                return Err(Error::Limit("MP4 sample entry"));
            }
            return adapter(Bytes::copy_from_slice(entry.whole), base);
        }
        if matches!(fourcc, b"encv" | b"enca") {
            return Err(Error::Unsupported("encrypted MP4 sample entry"));
        }
        if video {
            picture(fourcc, entry.body, base)
        } else {
            sound(fourcc, entry.body, base)
        }
    }
}

fn picture(kind: &[u8; 4], data: &[u8], base: TimeBase) -> Result<AnyStream> {
    let (kind, record) = match kind {
        b"avc1" | b"avc3" => (Picture::Avc, Some(b"avcC")),
        b"hev1" | b"hvc1" => (Picture::Hevc, Some(b"hvcC")),
        b"av01" => (Picture::Av1, Some(b"av1C")),
        b"vp08" => (Picture::Vp8, None),
        b"vp09" => (Picture::Vp9, None),
        _ => return Err(Error::Unsupported("MP4 video sample entry")),
    };
    let mut r = Cursor(data);
    r.bytes(24)?;
    let size = Video::new(r.short()?.into(), r.short()?.into())
        .ok_or(Error::Invalid("MP4 picture size"))?;
    r.bytes(50)?;
    let init = match record {
        Some(name) => config(require(r.0, name)?)?,
        None => Bytes::new(),
    };
    mapping::video(kind, size, base, init)
}

fn sound(kind: &[u8; 4], data: &[u8], base: TimeBase) -> Result<AnyStream> {
    if !matches!(kind, b"mp4a" | b"Opus") {
        return Err(Error::Unsupported("MP4 audio sample entry"));
    }
    let mut r = Cursor(data);
    r.bytes(8)?;
    // AudioSampleEntry V0 and QuickTime sound descriptions V1/V2 have
    // 28, 44 and 64 bytes before their child atoms respectively.
    let extra = match r.short()? {
        0 => 0,
        1 => 16,
        2 => 36,
        _ => return Err(Error::Unsupported("QuickTime audio description version")),
    };
    r.bytes(18 + extra)?;
    if kind == b"Opus" {
        // dOps uses big endian and starts with version 0. OpusHead uses
        // little endian and starts with magic and version 1.
        let mut fields = Cursor(require(r.0, b"dOps")?);
        if fields.byte()? != 0 {
            return Err(Error::Unsupported("dOps version"));
        }
        let mut head = [0u8; 19];
        head[..9].copy_from_slice(b"OpusHead\x01");
        head[9] = fields.byte()?;
        head[10..12].copy_from_slice(&fields.short()?.to_le_bytes());
        head[12..16].copy_from_slice(&fields.word()?.to_le_bytes());
        head[16..18].copy_from_slice(&fields.short()?.to_le_bytes());
        head[18] = fields.byte()?;
        return mapping::opus(&head, base);
    }
    // QuickTime commonly wraps esds in a wave atom.
    let children = find(r.0, b"wave")?.unwrap_or(r.0);
    let Some(esds) = find(children, b"esds")? else {
        return Err(Error::Unsupported("MP4 audio without esds"));
    };
    mapping::aac(config(audio_config(esds)?)?, base)
}

fn config(data: &[u8]) -> Result<Bytes> {
    if data.len() > MAX_CONFIG {
        return Err(Error::Limit("MP4 decoder configuration"));
    }
    // Do not pin a whole moov (or the whole file) for a small descriptor.
    Ok(Bytes::copy_from_slice(data))
}

// ISO/IEC 14496-1. A size occupies one to four bytes, including encodings
// padded to four bytes. Never search within the body of an unknown tag.
fn descriptor(mut data: Cursor<'_>, wanted: u8) -> Result<Cursor<'_>> {
    while !data.0.is_empty() {
        let tag = data.byte()?;
        let mut size = 0;
        for i in 0..4 {
            let byte = data.byte()?;
            size = (size << 7) | usize::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                break;
            }
            if i == 3 {
                return Err(Error::Invalid("MPEG-4 descriptor length"));
            }
        }
        let payload = data.bytes(size)?;
        if tag == wanted {
            return Ok(Cursor(payload));
        }
    }
    Err(Error::Invalid("missing MPEG-4 descriptor"))
}

fn audio_config(data: &[u8]) -> Result<&[u8]> {
    let mut r = Cursor(data);
    r.full(0)?;
    let mut es = descriptor(r, 3)?;
    es.short()?;
    let flags = es.byte()?;
    if flags & 0x80 != 0 {
        es.short()?;
    }
    if flags & 0x40 != 0 {
        let len = es.byte()?;
        es.bytes(len as usize)?;
    }
    if flags & 0x20 != 0 {
        es.short()?;
    }
    let mut decoder = descriptor(es, 4)?;
    if !matches!(decoder.byte()?, 0x40 | 0x66..=0x68) {
        return Err(Error::Unsupported("non-AAC mp4a object type"));
    }
    decoder.bytes(12)?;
    Ok(descriptor(decoder, 5)?.0)
}

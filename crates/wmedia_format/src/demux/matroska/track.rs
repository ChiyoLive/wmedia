// Matroska IDs adapted from matroska-demuxer 0.8.3, src/element_id.rs
// (MIT, see LICENSE-matroska-demuxer). Mapping targets wmedia snapshots.
use super::ebml::{children, number, unsigned};
use super::{Error, MAX_CONFIG, Result, Track, base, mapping};
use std::collections::BTreeMap;
use wmedia_core::{AnyStream, Bytes, Video};

type Mapper = Box<dyn Fn(Bytes) -> Result<AnyStream> + Send + Sync>;

#[derive(Default)]
pub(super) struct Mappings {
    pub video: BTreeMap<&'static str, Mapper>,
    pub audio: BTreeMap<&'static str, Mapper>,
}

pub(super) struct Entry {
    pub track: Track,
    pub duration: Option<u64>,
    pub delay: u64,
    pub preroll: u64,
    pub lacing: bool,
    pub prefix: Bytes,
    pub clock: Clock,
}

pub(super) enum Clock {
    Unknown,
    Aac { samples: u32, rate: u32 },
    Opus,
}

#[derive(Default)]
pub(super) struct Fields<'a> {
    pub number: u32,
    kind: u64,
    codec: &'a str,
    private: &'a [u8],
    video: &'a [u8],
    encodings: Option<&'a [u8]>,
    duration: Option<u64>,
    delay: u64,
    preroll: u64,
    lacing: bool,
    scaled: bool,
}

impl<'a> Fields<'a> {
    pub fn read(payload: &'a [u8]) -> Result<Self> {
        let mut entry = Self {
            lacing: true,
            ..Self::default()
        };
        for child in children(payload) {
            let (id, data) = child?;
            match id {
                0xd7 => entry.number = number(unsigned(data)?)?,
                0x83 => entry.kind = unsigned(data)?,
                0x86 => {
                    entry.codec = std::str::from_utf8(data)
                        .map_err(|_| Error::Invalid("CodecID"))?
                        .trim_end_matches('\0')
                }
                0x63a2 => entry.private = data,
                0xe0 => entry.video = data,
                0x6d80 => entry.encodings = Some(data),
                0x23e383 => {
                    let duration = unsigned(data)?;
                    if duration == 0 {
                        return Err(Error::Invalid("DefaultDuration"));
                    }
                    entry.duration = Some(duration);
                }
                0x56aa => entry.delay = unsigned(data)?,
                0x56bb => entry.preroll = unsigned(data)?,
                0x9c => entry.lacing = unsigned(data)? != 0,
                0x23314f => {
                    entry.scaled = data != 1.0f32.to_be_bytes() && data != 1.0f64.to_be_bytes()
                }
                _ => {}
            }
        }
        if entry.number == 0 || entry.kind == 0 || entry.codec.is_empty() {
            return Err(Error::Invalid("TrackEntry"));
        }
        if entry.private.len() > MAX_CONFIG {
            return Err(Error::Limit("CodecPrivate"));
        }
        Ok(entry)
    }

    pub fn map(&self, mappings: &Mappings, payload: &[u8]) -> Result<Entry> {
        if self.scaled {
            return Err(Error::Unsupported("TrackTimestampScale"));
        }
        let mapper = match self.kind {
            1 => mappings.video.get(self.codec),
            2 => mappings.audio.get(self.codec),
            _ => return Err(Error::Unsupported("Matroska track type")),
        };
        let prefix = self
            .encodings
            .map(header_stripping)
            .transpose()?
            .unwrap_or_default();
        let (size, alpha) = video(self.video)?;
        let mut clock = Clock::Unknown;
        // Track descriptions outlive an input chunk. Copy small records
        // so retaining them does not pin a whole file in memory.
        let stream = if let Some(map) = mapper {
            map(Bytes::copy_from_slice(payload))?
        } else {
            match (self.kind, self.codec) {
                (1, codec) => {
                    let kind = match codec {
                        "V_MPEG4/ISO/AVC" => mapping::Picture::Avc,
                        "V_MPEGH/ISO/HEVC" => mapping::Picture::Hevc,
                        "V_AV1" => mapping::Picture::Av1,
                        "V_VP8" => mapping::Picture::Vp8,
                        "V_VP9" => mapping::Picture::Vp9,
                        _ => return Err(Error::Unsupported("Matroska video CodecID")),
                    };
                    let size = size.ok_or(Error::Invalid("Matroska video dimensions"))?;
                    mapping::video(kind, size, base(), Bytes::copy_from_slice(self.private))?
                }
                (2, "A_AAC") => {
                    let stream = mapping::aac(Bytes::copy_from_slice(self.private), base())?;
                    if let Ok(config) = wmedia_aac::AudioSpecificConfig::read(self.private) {
                        clock = Clock::Aac {
                            samples: config.frame_samples(),
                            rate: config.core_rate().get(),
                        };
                    }
                    stream
                }
                (2, "A_OPUS") => {
                    clock = Clock::Opus;
                    mapping::opus(self.private, base())?
                }
                _ => return Err(Error::Unsupported("Matroska audio CodecID")),
            }
        };
        let mut track = Track::from_entry(self.number, stream)?;
        track.alpha = self.kind == 1 && alpha;
        Ok(Entry {
            track,
            duration: self.duration,
            delay: self.delay,
            preroll: self.preroll,
            lacing: self.lacing,
            prefix,
            clock,
        })
    }
}

fn video(input: &[u8]) -> Result<(Option<Video>, bool)> {
    let (mut width, mut height, mut alpha) = (0, 0, false);
    for child in children(input) {
        let (id, data) = child?;
        match id {
            0xb0 => {
                width = u32::try_from(unsigned(data)?).map_err(|_| Error::Limit("PixelWidth"))?
            }
            0xba => {
                height = u32::try_from(unsigned(data)?).map_err(|_| Error::Limit("PixelHeight"))?
            }
            0x53c0 => alpha = unsigned(data)? == 1,
            _ => {}
        }
    }
    Ok((Video::new(width, height), alpha))
}

/// Some older MKV muxers remove the same bytes from every packet.
/// Other compression or encryption must never reach a decoder as-is.
fn header_stripping(input: &[u8]) -> Result<Bytes> {
    const UNSUPPORTED: Error = Error::Unsupported("Matroska ContentEncodings");
    let mut prefix = None;
    for child in children(input) {
        let (id, data) = child?;
        if id != 0x6240 {
            continue;
        }
        if prefix.is_some() {
            return Err(UNSUPPORTED);
        }
        let (mut algorithm, mut settings) = (0, &[][..]);
        for setting in children(data) {
            let (id, value) = setting?;
            match id {
                0x5032 if unsigned(value)? != 1 => return Err(UNSUPPORTED),
                0x5033 if unsigned(value)? != 0 => return Err(UNSUPPORTED),
                0x5035 => return Err(UNSUPPORTED),
                0x5034 => {
                    for item in children(value) {
                        let (id, field) = item?;
                        match id {
                            0x4254 => algorithm = unsigned(field)?,
                            0x4255 => settings = field,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if algorithm != 3 || settings.is_empty() {
            return Err(UNSUPPORTED);
        }
        if settings.len() > MAX_CONFIG {
            return Err(Error::Limit("ContentCompSettings"));
        }
        prefix = Some(Bytes::copy_from_slice(settings));
    }
    prefix.ok_or(UNSUPPORTED)
}

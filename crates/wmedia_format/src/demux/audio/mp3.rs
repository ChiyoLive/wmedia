//! Elementary MPEG-1/2/2.5 Layer III, ID3, Xing/Info and gapless metadata.
use super::{
    frames::{Frames, MAX_POINTS, Point, Source},
    stream,
};
use crate::demux::{
    Error, Format, Result,
    media::{Input, Reads},
};
use std::ops::Range;
use wmedia_core::{Audio, Bytes};

pub(super) fn looks_like_layer3(b: &[u8]) -> bool {
    matches!(b,[0xff,v,..] if v&0xe6==0xe2 && (v>>3)&3 !=1)
}

#[derive(Clone, Copy)]
struct Header {
    media: Audio,
    bytes: u64,
    frames: u32,
    side: u64,
    crc: bool,
    rate_index: usize,
}

impl Header {
    fn read(b: &[u8]) -> Result<Self> {
        if b.len() < 4 {
            return Err(Error::Truncated);
        }
        if !looks_like_layer3(b) {
            return Err(if b[0] == 0xff && b[1] & 0xe0 == 0xe0 && b[1] & 6 != 2 {
                Error::Unsupported("MPEG audio layer")
            } else {
                Error::Invalid("MP3 sync")
            });
        }
        let version = (b[1] >> 3) & 3;
        let mpeg1 = version == 3;
        let rates = [44100u32, 48000, 32000];
        let rate_index = usize::from(b[2] >> 2 & 3);
        let rate = *rates
            .get(rate_index)
            .ok_or(Error::Invalid("MP3 sample rate"))?
            >> match version {
                3 => 0,
                2 => 1,
                _ => 2,
            };
        let index = usize::from(b[2] >> 4);
        if index == 0 {
            return Err(Error::Unsupported("free-format MP3"));
        }
        let kbps: &[u64] = if mpeg1 {
            &[
                0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
            ]
        } else {
            &[0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
        };
        let bitrate = kbps.get(index).ok_or(Error::Invalid("MP3 bitrate"))?;
        let frames = if mpeg1 { 1152 } else { 576 };
        let bytes = u64::from(frames) * 125 * bitrate / u64::from(rate) + u64::from(b[2] >> 1 & 1);
        let mono = b[3] >> 6 == 3;
        let side = match (mpeg1, mono) {
            (true, false) => 32,
            (false, true) => 9,
            _ => 17,
        };
        let media = Audio {
            sample_rate: rate.try_into().unwrap(),
            channels: if mono { 1u32 } else { 2 }.try_into().unwrap(),
        };
        Ok(Self {
            media,
            bytes,
            frames,
            side,
            crc: b[1] & 1 == 0,
            rate_index,
        })
    }

    // Allow enough preceding frames for the largest back pointer even at
    // the lowest legal bit rate, plus overlap and polyphase history.
    fn preroll(self) -> u64 {
        let rate = u64::from(self.media.sample_rate.get());
        let (kbps, max) = if self.frames == 1152 {
            (32, 511u64)
        } else {
            (8, 255)
        };
        let min = u64::from(self.frames) * 125 * kbps / rate - 6 - self.side;
        u64::from(self.frames) * (max.div_ceil(min.max(1)) + 3)
    }

    fn check_crc(self, b: &[u8]) -> Result<()> {
        if self.crc {
            // ISO/IEC 11172-3 protection covers header bytes 2,3 and the side information.
            let mut crc = 0xffffu16;
            let side = b.get(6..6 + self.side as usize).ok_or(Error::Truncated)?;
            for &v in b[2..4].iter().chain(side) {
                crc ^= u16::from(v) << 8;
                for _ in 0..8 {
                    crc = (crc << 1) ^ if crc & 0x8000 != 0 { 0x8005 } else { 0 };
                }
            }
            if crc != u16::from_be_bytes([b[4], b[5]]) {
                return Err(Error::Invalid("MP3 side information CRC"));
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Xing {
    count: Option<u64>,
    bytes: Option<u64>,
    valid: Option<Range<i64>>,
    constant: bool,
}

impl Xing {
    fn parse(b: &[u8], header: Header) -> Result<Option<Self>> {
        let offset = 4 + header.side as usize;
        let mut x = &b[offset..];
        if header.crc && matches!(x.get(2..6), Some(b"Xing" | b"Info")) {
            x = &x[2..];
        }
        if !matches!(x.get(..4), Some(b"Xing" | b"Info")) {
            return Ok(None);
        }
        let constant = x.starts_with(b"Info");
        let mut word = || -> Result<u64> {
            let raw = x.get(4..8).ok_or(Error::Invalid("Xing header"))?;
            x = &x[4..];
            Ok(u64::from(u32::from_be_bytes(raw.try_into().unwrap())))
        };
        let flags = word()?;
        let count = (flags & 1 != 0)
            .then(&mut word)
            .transpose()?
            .filter(|&n| n != 0);
        let bytes = (flags & 2 != 0)
            .then(&mut word)
            .transpose()?
            .filter(|&n| n != 0);
        // Xing TOC entries are rounded percentages, insufficient for exact sample seeks.
        let offset = 4 + if flags & 4 != 0 { 100 } else { 0 } + if flags & 8 != 0 { 4 } else { 0 };
        let ext = x.get(offset..).ok_or(Error::Invalid("Xing fields"))?;
        let mut valid = None;
        if let Some(n) = count
            && ext.len() >= 24
            && matches!(&ext[..4], b"LAME" | b"Lavc" | b"Lavf")
        {
            // This synthesis path leaves its full 528+1 sample delay in PCM.
            const SYNTHESIS: i64 = 529;
            let delay = (i64::from(ext[21]) << 4) | i64::from(ext[22] >> 4);
            let padding = (i64::from(ext[22] & 15) << 8) | i64::from(ext[23]);
            let total = (n * u64::from(header.frames)) as i64;
            if delay < 4095 && (SYNTHESIS..4095).contains(&padding) && delay + padding < total {
                valid = Some(delay + SYNTHESIS..total - padding + SYNTHESIS);
            }
        }
        Ok(Some(Self {
            constant,
            count,
            bytes,
            valid,
        }))
    }
}

#[derive(Default)]
pub(super) struct Mp3 {
    header: Option<Header>,
    at: u64,
    tags: u32,
}

impl Frames for Mp3 {
    fn open(&mut self, input: Input<'_>) -> Reads<Source> {
        // ID3v2.2–2.4 uses a 28-bit synchsafe length. Never read the pictures.
        loop {
            let b = input.ahead(self.at, 4)?;
            if !b.starts_with(b"ID3") {
                break;
            }
            if self.tags >= 64 {
                return Err(Error::Limit("ID3 tag count").into());
            }
            let b = input.ahead(self.at, 10)?;
            if !(2..=4).contains(&b[3]) {
                return Err(Error::Unsupported("ID3 version").into());
            }
            let mut n = 0;
            for &v in &b[6..10] {
                if v > 127 {
                    return Err(Error::Invalid("ID3 tag length").into());
                }
                n = n * 128 + u64::from(v);
            }
            let footer = if b[3] == 4 && b[5] & 16 != 0 { 10 } else { 0 };
            self.at = self
                .at
                .checked_add(n + 10 + footer)
                .filter(|&p| p <= input.size)
                .ok_or(Error::Truncated)?;
            self.tags += 1;
        }
        let mut end = input.size;
        if end - self.at >= 128 && &input.get(end - 128..end - 125)?[..] == b"TAG" {
            end -= 128;
        }
        let first = Header::read(&input.ahead(self.at, 4)?)?;
        if first.bytes > end - self.at {
            return Err(Error::Truncated.into());
        }
        let data = input
            .ahead(self.at, first.bytes)?
            .slice(..first.bytes as usize);
        let mut track = stream(first.media, "mp3", "mp3/frame", Bytes::new());
        let mut start = self.at;
        let mut samples = None;
        let mut points = Vec::new();
        if let Some(tag) = Xing::parse(&data, first)? {
            start += first.bytes;
            if start >= end {
                return Err(Error::Truncated.into());
            }
            if tag.bytes.is_some_and(|n| n > end - self.at) {
                return Err(Error::Truncated.into());
            }
            if tag.bytes.is_none_or(|n| n == end - self.at) {
                samples = tag.count.map(|n| n * u64::from(first.frames));
                track.presentation = tag.valid;
                // A fixed integral byte length can be addressed directly.
                // At 44.1 kHz even constant bit rate usually alternates sizes.
                if tag.constant
                    && first.rate_index != 0
                    && let Some(n) = tag.count
                {
                    let next = Header::read(&input.ahead(start, 4)?)?;
                    if next.media == first.media && next.bytes * n == end - start {
                        let stride = n.div_ceil(MAX_POINTS as u64).max(32);
                        for i in (0..n).step_by(stride as usize) {
                            points.push(Point {
                                at: start + next.bytes * i,
                                sample: u64::from(first.frames) * i,
                            });
                        }
                    }
                }
            }
        }
        self.header = Some(first);
        Ok(Source {
            format: Format::Mp3,
            track,
            bytes: start..end,
            samples,
            points,
            preroll: first.preroll(),
        })
    }

    fn frame(&self, input: Input<'_>, pos: Point, end: u64) -> Reads<(Bytes, u32)> {
        if end - pos.at < 4 {
            return Err(Error::Truncated.into());
        }
        let h = Header::read(&input.ahead(pos.at, 4)?)?;
        if h.media != self.header.unwrap().media {
            return Err(Error::Unsupported("MP3 format change").into());
        }
        if h.bytes > end - pos.at {
            return Err(Error::Truncated.into());
        }
        let packet = input.ahead(pos.at, h.bytes)?.slice(..h.bytes as usize);
        h.check_crc(&packet)?;
        Ok((packet, h.frames))
    }
}

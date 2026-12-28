//! Native FLAC metadata and framing (RFC 9639 §§8–9).
use super::{
    frames::{Frames, MAX_POINTS, Point, Source},
    stream,
};
use crate::demux::{
    Error, Format, Result,
    media::{Input, Reads},
};
use wmedia_core::{Audio, Bytes};

const LIMIT: usize = 4 << 20;
const HEADER: usize = 16;
const BAD: Error = Error::Invalid("FLAC frame header");

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}
fn be64(b: &[u8]) -> u64 {
    u64::from_be_bytes(b[..8].try_into().unwrap())
}

#[derive(Clone, Copy, Default)]
struct Config {
    rate: u32,
    bits: u8,
    channels: u8,
    block: u16,
    samples: u64,
}

impl Config {
    fn read(b: &[u8]) -> Result<Self> {
        if b.len() != 34 {
            return Err(Error::Invalid("FLAC streaminfo size"));
        }
        let packed = be64(&b[10..]);
        let info = Self {
            rate: (packed >> 44) as u32,
            channels: ((packed >> 41) as u8 & 7) + 1,
            bits: ((packed >> 36) as u8 & 31) + 1,
            samples: packed & ((1 << 36) - 1),
            block: be16(&b[2..]),
        };
        if be16(b) < 16 || be16(b) > info.block || info.rate == 0 || info.bits < 4 {
            return Err(Error::Invalid("FLAC streaminfo"));
        }
        Ok(info)
    }
}

/// The information needed to decode one complete native FLAC packet.
#[derive(Clone, Copy, Debug)]
pub struct FlacHeader {
    /// First sample on the stream clock.
    pub sample: u64,
    /// Samples per channel.
    pub frames: u16,
    /// Nominal bit depth before channel decorrelation.
    pub bits: u8,
    /// Independent channels (0–7), left/side (8), side/right (9) or mid/side (10).
    pub assignment: u8,
    /// Byte offset of the first subframe after the CRC-8.
    pub size: usize,
}

impl FlacHeader {
    /// Parse and check a frame header against the 34-byte STREAMINFO body.
    /// The reader checks the packet's separate CRC-16 before delivering it.
    pub fn read(data: &[u8], streaminfo: &[u8]) -> Result<Self> {
        Self::parse(data, Config::read(streaminfo)?)
    }

    fn parse(b: &[u8], cfg: Config) -> Result<Self> {
        if b.len() < 6 {
            return Err(Error::Truncated);
        }
        if b[0] != 0xff || b[1] & 0xfe != 0xf8 || b[3] & 1 != 0 {
            return Err(BAD);
        }
        let fixed = b[1] == 0xf8;
        let assignment = b[3] >> 4;
        let channels = match assignment {
            0..=7 => assignment + 1,
            8..=10 => 2,
            _ => return Err(BAD),
        };
        let bits = [cfg.bits, 8, 12, 0, 16, 20, 24, 32][usize::from((b[3] >> 1) & 7)];
        if channels != cfg.channels || bits != cfg.bits {
            return Err(BAD);
        }
        let mut at = 4;
        let mut byte = || -> Result<u8> {
            let v = *b.get(at).ok_or(Error::Truncated)?;
            at += 1;
            Ok(v)
        };
        let first = byte()?;
        let count = first.leading_ones();
        let mut n = match count {
            0 => u64::from(first),
            2..=7 => u64::from(first & (0x7f >> count)),
            _ => return Err(BAD),
        };
        for _ in 1..count {
            let v = byte()?;
            if v & 0xc0 != 0x80 {
                return Err(BAD);
            }
            n = (n << 6) | u64::from(v & 63);
        }
        if count >= 2 && n < (1 << (if count == 2 { 7 } else { 5 * count - 4 })) {
            return Err(BAD);
        }
        let sample = if fixed {
            if n >= (1 << 31) {
                return Err(BAD);
            }
            n * u64::from(cfg.block)
        } else {
            n
        };
        let frames = match b[2] >> 4 {
            0 => return Err(BAD),
            1 => 192,
            v @ 2..=5 => 144 << v,
            6 => u16::from(byte()?) + 1,
            7 => u16::from_be_bytes([byte()?, byte()?])
                .checked_add(1)
                .ok_or(BAD)?,
            v => 1 << v,
        };
        let rate = match b[2] & 15 {
            0 => cfg.rate,
            v @ 1..=11 => [
                0, 88200, 176400, 192000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000,
            ][v as usize],
            12 => u32::from(byte()?) * 1000,
            v @ 13..=14 => {
                u32::from(u16::from_be_bytes([byte()?, byte()?])) * if v == 14 { 10 } else { 1 }
            }
            _ => return Err(BAD),
        };
        let crc = byte()?;
        if frames > cfg.block || rate != cfg.rate || crc8(&b[..at - 1]) != crc {
            return Err(BAD);
        }
        Ok(Self {
            sample,
            frames,
            bits,
            assignment,
            size: at,
        })
    }
}

fn crc8(b: &[u8]) -> u8 {
    let mut crc = 0;
    for &v in b {
        crc ^= v;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & 0x80 != 0 { 7 } else { 0 };
        }
    }
    crc
}

const CRC: [u16; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut j = 0;
        while j < 8 {
            crc = (crc << 1) ^ if crc & 0x8000 != 0 { 0x8005 } else { 0 };
            j += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

#[derive(Default)]
pub(super) struct Flac {
    config: Config,
    init: Bytes,
    at: u64,
    items: usize,
    table: Option<Vec<Point>>,
}

impl Flac {
    fn table(&mut self, b: &[u8]) -> Result<()> {
        if self.table.is_some() || !b.len().is_multiple_of(18) {
            return Err(Error::Invalid("FLAC seek table"));
        }
        let mut points = Vec::new();
        let mut end = false;
        for item in b.as_chunks::<18>().0 {
            let sample = be64(item);
            if sample == u64::MAX {
                end = true;
                continue;
            }
            let at = be64(&item[8..]);
            if end
                || sample >= (1 << 36)
                || (self.config.samples > 0 && sample >= self.config.samples)
                || points
                    .last()
                    .is_some_and(|p: &Point| p.at >= at || p.sample >= sample)
            {
                return Err(Error::Invalid("FLAC seek point"));
            }
            points.push(Point { at, sample });
        }
        self.table = Some(points);
        Ok(())
    }
}

impl Frames for Flac {
    fn open(&mut self, input: Input<'_>) -> Reads<Source> {
        if self.at == 0 {
            let first = input.get(4..42)?;
            if first[0] & 127 != 0 || first[1..4] != [0, 0, 34] {
                return Err(Error::Invalid("FLAC first metadata block").into());
            }
            self.init = Bytes::copy_from_slice(&first[4..]);
            self.config = Config::read(&self.init)?;
            self.at = 42;
            self.items = 1;
            if first[0] & 128 != 0 {
                return self.source(input.size);
            }
        }
        loop {
            let header = input.ahead(self.at, 4)?;
            if self.items >= 65536 {
                return Err(Error::Limit("FLAC metadata count").into());
            }
            let kind = header[0] & 127;
            let body = self.at + 4;
            let len = u64::from(u32::from_be_bytes([0, header[1], header[2], header[3]]));
            let end = body.checked_add(len).ok_or(Error::Truncated)?;
            if end > input.size {
                return Err(Error::Truncated.into());
            }
            match kind {
                0 | 127 => return Err(Error::Invalid("FLAC metadata type").into()),
                3 => {
                    if len > MAX_POINTS as u64 * 18 {
                        return Err(Error::Limit("FLAC seek points").into());
                    }
                    self.table(&input.get(body..end)?)?;
                }
                _ => {}
            }
            self.at = end;
            self.items += 1;
            if header[0] & 128 != 0 {
                return self.source(input.size);
            }
        }
    }

    fn frame(&self, input: Input<'_>, pos: Point, end: u64) -> Reads<(Bytes, u32)> {
        // A sync word can occur inside a subframe. Require the next sample
        // number, its header CRC and the current frame CRC at the same offset.
        let left = end - pos.at;
        let mut need = left.min(HEADER as u64);
        loop {
            let data = input.ahead(pos.at, need)?;
            let n = (data.len() as u64).min(left).min((LIMIT + HEADER) as u64) as usize;
            let b = &data[..n];
            let header = FlacHeader::parse(b, self.config)?;
            if header.sample != pos.sample {
                return Err(Error::Invalid("FLAC sample position").into());
            }
            let next = pos.sample + u64::from(header.frames);
            let mut crc = 0u16;
            for (i, &v) in b.iter().enumerate() {
                if i >= header.size + 3
                    && v == 0xff
                    && b.get(i + 1).copied() == Some(b[1])
                    && FlacHeader::parse(&b[i..], self.config).is_ok_and(|h| h.sample == next)
                {
                    if crc != 0 {
                        return Err(Error::Invalid("FLAC frame CRC").into());
                    }
                    if i > LIMIT {
                        return Err(Error::Limit("FLAC frame").into());
                    }
                    if header.frames < 16 || (b[1] == 0xf8 && header.frames != self.config.block) {
                        return Err(Error::Invalid("short FLAC block").into());
                    }
                    return Ok((data.slice(..i), header.frames.into()));
                }
                crc = (crc << 8) ^ CRC[usize::from((crc >> 8) as u8 ^ v)];
            }
            if n as u64 == left && n <= LIMIT {
                if n < header.size + 3 || (self.config.samples != 0 && next < self.config.samples) {
                    return Err(Error::Truncated.into());
                }
                if crc != 0 {
                    return Err(Error::Invalid("FLAC frame CRC").into());
                }
                return Ok((data.slice(..n), header.frames.into()));
            }
            if n >= LIMIT + HEADER {
                return Err(Error::Limit("FLAC frame").into());
            }
            need = left.min((n * 2).clamp(65536, LIMIT + HEADER) as u64);
        }
    }
}

impl Flac {
    fn source(&mut self, size: u64) -> Reads<Source> {
        if self.at >= size {
            return Err(Error::Truncated.into());
        }
        let mut points = self.table.take().unwrap_or_default();
        for p in &mut points {
            if p.at >= size - self.at {
                return Err(Error::Invalid("FLAC seek offset").into());
            }
            p.at += self.at;
        }
        let c = self.config;
        let media = Audio {
            sample_rate: c.rate.try_into().unwrap(),
            channels: u32::from(c.channels).try_into().unwrap(),
        };
        let track = stream(media, "flac", "flac/frame", self.init.clone());
        Ok(Source {
            format: Format::Flac,
            track,
            bytes: self.at..size,
            samples: (c.samples != 0).then_some(c.samples),
            points,
            preroll: 0,
        })
    }
}

//! The header of a FLAC frame (RFC 9639 §9.1). Decoders need it, too.
use crate::demux::{Error, Result};

pub(super) const BAD: Error = Error::Invalid("FLAC frame header");

pub(super) fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}
pub(super) fn be64(b: &[u8]) -> u64 {
    u64::from_be_bytes(b[..8].try_into().unwrap())
}

#[derive(Clone, Copy, Default)]
pub(super) struct Config {
    pub rate: u32,
    pub bits: u8,
    pub channels: u8,
    pub block: u16,
    pub samples: u64,
}

impl Config {
    pub(super) fn read(b: &[u8]) -> Result<Self> {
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

    pub(super) fn parse(b: &[u8], cfg: Config) -> Result<Self> {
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

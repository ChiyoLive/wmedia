#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
//! Header parsing is shared by the reader and the optional decoder.

mod book;
#[cfg(feature = "vorbis_dec")]
mod decode;
mod setup;
#[cfg(feature = "vorbis_dec")]
pub use decode::Decoder;
use wmedia_core::Audio;

/// Failure in one configuration or audio packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Unexpected end of a bit field.
    Truncated,
    /// A required field or reference is inconsistent.
    Invalid,
    /// A valid but unsupported feature.
    Unsupported(&'static str),
    /// A bounded resource was exceeded.
    Limit(&'static str),
}

type Result<T> = std::result::Result<T, Error>;

struct Bits<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }
    fn bit(&mut self) -> Result<bool> {
        let byte = self.bytes.get(self.pos / 8).ok_or(Error::Truncated)?;
        let bit = byte >> (self.pos % 8) & 1;
        self.pos += 1;
        Ok(bit != 0)
    }
    fn get(&mut self, n: u32) -> Result<u32> {
        if n == 0 {
            return Ok(0);
        }
        let off = self.pos % 8;
        let rest = self.bytes.get(self.pos / 8..).ok_or(Error::Truncated)?;
        let word = if let Some(b) = rest.first_chunk() {
            u64::from_le_bytes(*b)
        } else {
            if off + n as usize > rest.len() * 8 {
                return Err(Error::Truncated);
            }
            let mut b = [0; 8];
            b[..rest.len()].copy_from_slice(rest);
            u64::from_le_bytes(b)
        };
        self.pos += n as usize;
        Ok((word >> off) as u32 & (u32::MAX >> (32 - n)))
    }
    fn index(&mut self, n: u32, max: usize) -> Result<usize> {
        let i = self.get(n)? as usize;
        if i >= max {
            return Err(Error::Invalid);
        }
        Ok(i)
    }
}
fn ilog(value: usize) -> u32 {
    usize::BITS - value.leading_zeros()
}

/// Stream rate, channels and the two legal block sizes.
#[derive(Clone, Copy, Debug)]
pub struct Identification {
    /// Output sample rate and channel count.
    pub media: Audio,
    sizes: [usize; 2],
}
impl Identification {
    /// Parse a 30-byte identification packet (Vorbis I §4.2.2).
    pub fn read(b: &[u8]) -> Result<Self> {
        if b.len() != 30 || !b.starts_with(b"\x01vorbis") || b[29] & 1 == 0 {
            return Err(Error::Invalid);
        }
        if b[7..11] != [0; 4] {
            return Err(Error::Unsupported("Vorbis version"));
        }
        let rate = u32::from_le_bytes(b[12..16].try_into().unwrap());
        let media = Audio {
            sample_rate: rate.try_into().map_err(|_| Error::Invalid)?,
            channels: u32::from(b[11]).try_into().map_err(|_| Error::Invalid)?,
        };
        if b[11] > 2 {
            return Err(Error::Unsupported("Vorbis channel layout"));
        }
        let (short, long) = (b[28] & 15, b[28] >> 4);
        if short < 6 || short > long || long > 13 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            media,
            sizes: [1 << short, 1 << long],
        })
    }
}

/// Compact mode table for probing and scanning without a decoder.
pub struct Modes {
    id: Identification,
    modes: Vec<(bool, usize)>,
}

impl Modes {
    /// Read the identification and setup packets concatenated in that order.
    pub fn read(init: &[u8]) -> Result<Self> {
        Ok(setup::Setup::read(init)?.modes)
    }
    fn mode(&self, b: &mut Bits<'_>) -> Result<(bool, usize)> {
        if b.bit()? {
            return Err(Error::Invalid);
        }
        let index = b.index(ilog(self.modes.len() - 1), self.modes.len())?;
        Ok(self.modes[index])
    }
    /// Block length, before overlap. The first packet only primes the decoder.
    pub fn block_size(&self, packet: &[u8]) -> Result<u16> {
        let (long, _) = self.mode(&mut Bits::new(packet))?;
        Ok(self.id.sizes[usize::from(long)] as u16)
    }
}

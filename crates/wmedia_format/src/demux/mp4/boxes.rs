// Box headers adapted from mp4-rust 0.14.0, src/mp4box/mod.rs (MIT).
// See LICENSE-mp4-rust. Keep the actual header width and check the box
// against its parent before advancing. No file handles or byteorder.
use super::{Error, Result};

#[derive(Clone, Copy)]
pub(super) struct Header {
    pub kind: [u8; 4],
    pub width: u64,
    pub size: u64,
}

impl Header {
    pub fn read(data: &[u8], left: u64) -> Result<Self> {
        let mut buf = Cursor(data);
        let size = buf.word()?;
        let kind = buf.take()?;
        let (size, width) = match size {
            0 => (left, 8),
            1 => (buf.long()?, 16),
            _ => (u64::from(size), 8),
        };
        if size < width {
            return Err(Error::Invalid("MP4 box size"));
        }
        if size > left {
            return Err(Error::Truncated);
        }
        Ok(Self { kind, width, size })
    }
}

pub(super) struct Atom<'a> {
    pub kind: [u8; 4],
    pub whole: &'a [u8],
    pub body: &'a [u8],
}

// The grammar fixes the maximum nesting depth. Unknown boxes are opaque.
pub(super) fn atoms(mut data: &[u8]) -> impl Iterator<Item = Result<Atom<'_>>> {
    std::iter::from_fn(move || {
        if data.is_empty() {
            return None;
        }
        let bytes = std::mem::take(&mut data);
        Some(Header::read(bytes, bytes.len() as u64).map(|h| {
            let (whole, rest) = bytes.split_at(h.size as usize);
            data = rest;
            Atom {
                kind: h.kind,
                whole,
                body: &whole[h.width as usize..],
            }
        }))
    })
}

pub(super) fn find<'a>(data: &'a [u8], kind: &[u8; 4]) -> Result<Option<&'a [u8]>> {
    for child in atoms(data) {
        let child = child?;
        if &child.kind == kind {
            return Ok(Some(child.body));
        }
    }
    Ok(None)
}

pub(super) fn require<'a>(data: &'a [u8], kind: &[u8; 4]) -> Result<&'a [u8]> {
    find(data, kind)?.ok_or(Error::Invalid("missing MP4 box"))
}

/// Reads are bounded to the payload of one box or descriptor.
pub(super) struct Cursor<'a>(pub &'a [u8]);

impl<'a> Cursor<'a> {
    pub fn bytes(&mut self, size: usize) -> Result<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(size).ok_or(Error::Truncated)?;
        self.0 = rest;
        Ok(part)
    }

    pub fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (part, rest) = self.0.split_first_chunk().ok_or(Error::Truncated)?;
        self.0 = rest;
        Ok(*part)
    }

    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.take::<1>()?[0])
    }

    pub fn short(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take()?))
    }

    pub fn word(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take()?))
    }

    pub fn long(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take()?))
    }

    // The full-box version occupies the first byte, flags the next three.
    pub fn full(&mut self, max_version: u8) -> Result<(u8, u32)> {
        let header = self.word()?;
        let version = (header >> 24) as u8;
        if version > max_version {
            return Err(Error::Unsupported("MP4 box version"));
        }
        Ok((version, header & 0xff_ffff))
    }

    pub fn time(&mut self, version: u8) -> Result<u64> {
        if version == 1 {
            self.long()
        } else {
            self.word().map(u64::from)
        }
    }

    pub fn count(&mut self, stride: usize) -> Result<usize> {
        let n = self.word()? as usize;
        if n.checked_mul(stride).is_none_or(|len| len > self.0.len()) {
            return Err(Error::Truncated);
        }
        Ok(n)
    }
}

//! Reframing without decoding, RFC 6716 §3.2.

use super::{Error, OpusPacket, pad};
use crate::MAX_SAMPLES;
use std::ops::Range;

impl OpusPacket<'_> {
    /// Combine compatible consecutive packets without changing their frames.
    /// The total duration cannot exceed 120 ms. Discards padding and extensions.
    pub fn join(packets: &[&[u8]]) -> Result<Vec<u8>, Error> {
        let mut group = Frames::new();
        for data in packets {
            group.push(data)?;
        }
        group.to_vec()
    }

    /// Repackage a nonempty range of frames. Discards padding and extensions.
    pub fn select(&self, range: Range<usize>) -> Result<Vec<u8>, Error> {
        Frames::from_range(self, range)?.to_vec()
    }

    /// Write the compressed frames as an Opus packet of exactly the given
    /// size. Replaces any old padding and extensions with zero padding.
    /// A short buffer is rejected before writing any data.
    pub fn write_padded(&self, out: &mut [u8]) -> Result<(), Error> {
        let group = Frames::from_range(self, 0..usize::from(self.info.frames))?;
        let n = group.write(out)?;
        pad(out, n);
        Ok(())
    }
}

/// Frame references are bounded by 120 ms / 2.5 ms. The encoder also
/// uses this table to join long packets directly from its scratch space.
pub(crate) struct Frames<'a> {
    toc: u8,
    data: [&'a [u8]; 48],
    count: usize,
}

impl<'a> Frames<'a> {
    pub(crate) fn new() -> Self {
        Self {
            toc: 0,
            data: [&[]; 48],
            count: 0,
        }
    }

    fn from_range(packet: &OpusPacket<'a>, range: Range<usize>) -> Result<Self, Error> {
        if range.is_empty() || range.end > usize::from(packet.info.frames) {
            return Err(Error::Range);
        }
        let mut group = Self::new();
        group.toc = packet.toc & !3;
        group.count = range.len();
        for (i, data) in packet
            .frames()
            .skip(range.start)
            .take(range.len())
            .enumerate()
        {
            group.data[i] = data;
        }
        Ok(group)
    }

    pub(crate) fn push(&mut self, packet: &'a [u8]) -> Result<(), Error> {
        let parsed = OpusPacket::parse(packet)?;
        let toc = parsed.toc & !3;
        let count = self.count + usize::from(parsed.info.frames);
        if (self.count != 0 && self.toc != toc)
            || count * usize::from(parsed.info.frame_samples) > MAX_SAMPLES
        {
            return Err(Error::Range);
        }
        self.toc = toc;
        for data in parsed.frames() {
            self.data[self.count] = data;
            self.count += 1;
        }
        Ok(())
    }

    fn layout(&self) -> Result<(u8, bool, usize), Error> {
        if self.count == 0 {
            return Err(Error::Range);
        }
        let frames = &self.data[..self.count];
        let unequal = frames.iter().any(|d| d.len() != frames[0].len());
        let code = match self.count {
            1 => 0,
            2 if !unequal => 1,
            2 => 2,
            _ => 3,
        };
        let mut size = 1 + usize::from(code == 3);
        for (i, d) in frames.iter().enumerate() {
            size += d.len();
            if unequal && i + 1 != self.count {
                size += 1 + usize::from(d.len() >= 252);
            }
        }
        Ok((code, unequal, size))
    }

    fn to_vec(&self) -> Result<Vec<u8>, Error> {
        let mut bytes = vec![0; self.layout()?.2];
        self.write(&mut bytes)?;
        Ok(bytes)
    }

    pub(crate) fn write(&self, out: &mut [u8]) -> Result<usize, Error> {
        let (code, unequal, size) = self.layout()?;
        if out.len() < size {
            return Err(Error::Range);
        }
        out[0] = self.toc | code;
        let mut pos = 1;
        if code == 3 {
            out[1] = self.count as u8 | (u8::from(unequal) << 7);
            pos += 1;
        }
        if unequal {
            for data in &self.data[..self.count - 1] {
                let n = data.len();
                if n < 252 {
                    out[pos] = n as u8;
                    pos += 1;
                } else {
                    let first = 252 + (n & 3);
                    out[pos] = first as u8;
                    out[pos + 1] = ((n - first) / 4) as u8;
                    pos += 2;
                }
            }
        }
        for frame in &self.data[..self.count] {
            out[pos..pos + frame.len()].copy_from_slice(frame);
            pos += frame.len();
        }
        Ok(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_join_and_pad_all_four_codes() {
        for sizes in [&[0][..], &[1, 1], &[252, 255], &[0, 1275, 0], &[1; 48]] {
            let parts: Vec<_> = sizes.iter().map(|&n| vec![0x80; n + 1]).collect();
            let packets: Vec<_> = parts.iter().map(Vec::as_slice).collect();
            let joined = OpusPacket::join(&packets).unwrap();
            let parsed = OpusPacket::parse(&joined).unwrap();
            assert_eq!(parsed.frames().map(<[u8]>::len).collect::<Vec<_>>(), sizes);
            for (index, &p) in packets.iter().enumerate() {
                assert_eq!(parsed.select(index..index + 1).unwrap(), p);
            }
            for add in [0, 1, 2, 3, 254, 255, 256, 257, 510, 1024] {
                let mut out = vec![0x55; joined.len() + add];
                parsed.write_padded(&mut out).unwrap();
                let padded = OpusPacket::parse(&out).unwrap();
                assert!(padded.frames().eq(parsed.frames()));
                assert!(padded.padding().iter().all(|&b| b == 0));
                assert_eq!(padded.select(0..sizes.len()).unwrap(), joined);
            }
            let mut short = vec![7; joined.len() - 1];
            assert!(parsed.write_padded(&mut short).is_err());
            assert!(short.iter().all(|&b| b == 7));
            assert!(parsed.select(0..0).is_err());
            assert!(parsed.select(0..sizes.len() + 1).is_err());
        }
    }

    #[test]
    fn reject_incompatible_frames() {
        assert!(OpusPacket::join(&[]).is_err());
        assert!(OpusPacket::join(&[&[0x80], &[0x84]]).is_err());
        assert!(OpusPacket::join(&[&[0x80], &[0x88]]).is_err());
        assert!(OpusPacket::join(&[&[0xf8][..]; 7]).is_err());
    }
}

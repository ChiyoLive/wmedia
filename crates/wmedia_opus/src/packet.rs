//! Single-stream framing, RFC 6716 §3. A TOC alone gives the duration.
//! Validate the entire size table before handing any frame to the decoder.

mod assemble;
use crate::{Error, Mode, PacketInfo};
#[cfg(feature = "opus_enc")]
pub(crate) use assemble::Frames;

/// Coded audio bandwidth, in increasing order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Bandwidth {
    /// Narrowband, 4 kHz.
    Narrow,
    /// Medium band, 6 kHz.
    Medium,
    /// Wideband, 8 kHz.
    Wide,
    /// Super-wideband, 12 kHz.
    SuperWide,
    /// Full band, 20 kHz.
    Full,
}

/// A validated, borrowed Opus packet without a transport or container header.
///
/// Frame boundaries and padding have been checked. Opus has no payload checksum.
#[derive(Clone, Debug)]
pub struct OpusPacket<'a> {
    info: PacketInfo,
    toc: u8,
    sizes: [u16; 48],
    payload: &'a [u8],
    padding: &'a [u8],
}

impl<'a> OpusPacket<'a> {
    /// Parse one complete packet without allocating or decoding.
    pub fn parse(packet: &'a [u8]) -> Result<Self, Error> {
        let info = PacketInfo::read(packet)?;
        let toc = packet[0];
        let mut data = &packet[1..];
        let mut padding = &[][..];
        let vbr = match toc & 3 {
            2 => true,
            3 => {
                let flags = byte(&mut data)?;
                if flags & 0x40 != 0 {
                    let mut n = 0;
                    loop {
                        let b = byte(&mut data)?;
                        // A continuation contributes 254 padding bytes and
                        // takes one byte itself. Stay within the input.
                        n += usize::from(b.min(254));
                        if n > data.len() {
                            return Err(Error::Truncated);
                        }
                        if b != 255 {
                            break;
                        }
                    }
                    (data, padding) = data.split_at(data.len() - n);
                }
                flags & 0x80 != 0
            }
            _ => false,
        };
        let count = usize::from(info.frames);
        let mut sizes = [0; 48];
        if vbr {
            let mut total = 0;
            for size in &mut sizes[..count - 1] {
                let first = u16::from(byte(&mut data)?);
                *size = if first < 252 {
                    first
                } else {
                    first + 4 * u16::from(byte(&mut data)?)
                };
                total += usize::from(*size);
            }
            let last = data.len().checked_sub(total).ok_or(Error::Truncated)?;
            sizes[count - 1] = frame_len(last)?;
        } else {
            if !data.len().is_multiple_of(count) {
                return Err(Error::Range);
            }
            sizes[..count].fill(frame_len(data.len() / count)?);
        }
        Ok(Self {
            info,
            toc,
            sizes,
            payload: data,
            padding,
        })
    }

    /// Mode, channels and duration.
    pub fn info(&self) -> PacketInfo {
        self.info
    }

    /// Bandwidth signalled in the table of contents.
    pub fn bandwidth(&self) -> Bandwidth {
        match self.toc >> 3 {
            0..=3 | 16..=19 => Bandwidth::Narrow,
            4..=7 => Bandwidth::Medium,
            8..=11 | 20..=23 => Bandwidth::Wide,
            12..=13 | 24..=27 => Bandwidth::SuperWide,
            _ => Bandwidth::Full,
        }
    }

    /// Borrow each compressed frame in decode order, excluding size fields and padding.
    pub fn frames(&self) -> impl ExactSizeIterator<Item = &'a [u8]> + '_ {
        let mut tail = self.payload;
        self.sizes[..usize::from(self.info.frames)]
            .iter()
            .map(move |&n| {
                let (frame, rest) = tail.split_at(usize::from(n));
                tail = rest;
                frame
            })
    }

    /// The bytes reserved for padding or extensions, excluding their length.
    pub fn padding(&self) -> &'a [u8] {
        self.padding
    }

    /// Whether the first frame signals SILK in-band redundancy (LBRR) for a
    /// preceding loss. A flag need not cover every channel or subframe.
    pub fn has_fec(&self) -> bool {
        if self.info.mode == Mode::Celt || self.sizes[0] == 0 {
            return false;
        }
        // RFC 6716 §4.2.3. Each channel starts with 1–3 voice activity bits
        // followed by one LBRR flag, all coded with equal probability.
        let bits = (self.info.frame_samples / 960).max(1) + 1;
        let first = self.payload[0];
        first & (0x80 >> (bits - 1)) != 0
            || self.info.stereo && first & (0x80 >> (2 * bits - 1)) != 0
    }
}

fn byte(data: &mut &[u8]) -> Result<u8, Error> {
    let (&value, rest) = data.split_first().ok_or(Error::Truncated)?;
    *data = rest;
    Ok(value)
}

fn frame_len(n: usize) -> Result<u16, Error> {
    if n > 1275 {
        return Err(Error::Range);
    }
    Ok(n as u16)
}

/// Grow a freshly encoded, unpadded packet to the whole output slice.
/// Code 3 can represent one to 48 frames. Its count byte alone can fill
/// a one-byte gap when converting any of the shorter headers.
pub(crate) fn pad(out: &mut [u8], length: usize) -> usize {
    if length == out.len() {
        return length;
    }
    let code = out[0] & 3;
    let (header, flags) = match code {
        0 => (1, 1),
        1 => (1, 2),
        2 => (1, 0x82),
        _ => (2, out[1]),
    };
    let space = out.len() - length - (2 - header);
    let size_bytes = space.div_ceil(255);
    out.copy_within(header..length, 2 + size_bytes);
    out[0] |= 3;
    out[1] = flags;
    if space > 0 {
        out[1] |= 0x40;
        out[2..1 + size_bytes].fill(255);
        out[1 + size_bytes] = ((space - 1) % 255) as u8;
        out[length + (2 - header) + size_bytes..].fill(0);
    }
    out.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_four_codes_and_padding() {
        for (bytes, sizes) in [
            (&[0xf8][..], &[0][..]),
            (&[0xf9, 1, 2, 3, 4], &[2, 2]),
            (&[0xfa, 1, 5, 6, 7], &[1, 2]),
            (&[0xfb, 3, 1, 2, 3], &[1, 1, 1]),
            (&[0xfb, 0xc3, 1, 0, 1, 2, 3, 4, 99], &[0, 1, 2]),
            (&[0x83, 48], &[0; 48]),
        ] {
            let parsed = OpusPacket::parse(bytes).unwrap();
            assert_eq!(parsed.frames().map(<[u8]>::len).collect::<Vec<_>>(), sizes);
        }
        let mut padded = vec![0xfb, 0xc2, 255, 1, 252, 1];
        padded.extend([0x55; 256]);
        padded.push(87);
        padded.extend([0xaa; 255]);
        let view = OpusPacket::parse(&padded).unwrap();
        assert_eq!(view.padding(), &[0xaa; 255]);
        assert_eq!(view.frames().next().unwrap(), &[0x55; 256]);
        assert_eq!(view.frames().last().unwrap(), &[87]);
    }

    #[test]
    fn reject_unbounded_or_inconsistent_framing() {
        for data in [
            &[][..],
            &[0xf9, 1],
            &[0xfa],
            &[0xfa, 252],
            &[0xfa, 4, 0],
            &[0xfb, 0],
            &[0xfb, 7],
            &[0xfb, 0x41, 255],
            &[0xfb, 0x41],
            &[0xfb, 0x83, 1, 1, 42],
            &[0xfb, 0x82],
            &[0xfb, 0x41, 2, 42],
            &[0; 1277],
        ] {
            assert!(OpusPacket::parse(data).is_err());
        }
        assert!(OpusPacket::parse(&[0; 1276]).is_ok());
    }

    #[test]
    fn look_for_the_copy_only_in_the_first_silk_payload() {
        let fec = |packet: &[u8]| OpusPacket::parse(packet).unwrap().has_fec();
        assert!(!fec(&[0x78]));
        assert!(!fec(&[0xf8, 255]));
        assert!(!fec(&[0x7a, 0, 255]));
        assert!(fec(&[0x7a, 1, 0x40, 0]));
        assert!(fec(&[0x54, 0x04]));
        assert!(fec(&[0x5c, 0x01]));
        assert!(!fec(&[0x58, 0x01]));
    }
}

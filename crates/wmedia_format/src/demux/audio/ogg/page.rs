//! Ogg framing (RFC 3533 §6). Validate a complete page before emitting
//! any packet from it. CRC-32 here has neither reflection nor a final XOR.
use crate::demux::{
    Error, Result,
    media::{Input, Reads},
};
use wmedia_core::Bytes;

const TABLE: [u32; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut v = (i as u32) << 24;
        let mut j = 0;
        while j < 8 {
            v = (v << 1) ^ if v >> 31 != 0 { 0x04c11db7 } else { 0 };
            j += 1;
        }
        t[i] = v;
        i += 1;
    }
    t
};

fn crc(b: &[u8]) -> u32 {
    b.iter().enumerate().fold(0, |crc, (i, &v)| {
        let byte = if (22..26).contains(&i) { 0 } else { v };
        (crc << 8) ^ TABLE[usize::from((crc >> 24) as u8 ^ byte)]
    })
}

fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

fn size(b: &[u8]) -> Option<usize> {
    let n = usize::from(*b.get(26)?);
    let payload = b
        .get(27..27 + n)?
        .iter()
        .map(|&x| usize::from(x))
        .sum::<usize>();
    Some(27 + n + payload)
}

pub(super) struct Page {
    pub serial: u32,
    pub seq: u32,
    pub first: bool,
    pub last: bool,
    pub continued: bool,
    pub granule: i64,
    pub data: Bytes,
}

impl Page {
    fn parse(data: Bytes) -> Result<Self> {
        if !data.starts_with(b"OggS") || data[4] != 0 || data[5] & !7 != 0 {
            return Err(Error::Invalid("Ogg page header"));
        }
        if word(&data[22..]) != crc(&data) {
            return Err(Error::Invalid("Ogg page CRC"));
        }
        Ok(Self {
            serial: word(&data[14..]),
            seq: word(&data[18..]),
            first: data[5] & 2 != 0,
            last: data[5] & 4 != 0,
            continued: data[5] & 1 != 0,
            granule: i64::from_le_bytes(data[6..14].try_into().unwrap()),
            data,
        })
    }

    pub fn read(input: Input<'_>, at: u64) -> Reads<Self> {
        let n = input.ahead(at, 27)?[26];
        let head = input.ahead(at, 27 + u64::from(n))?;
        let len = size(&head).ok_or(Error::Truncated)?;
        let data = input.ahead(at, len as u64)?.slice(..len);
        Ok(Self::parse(data)?)
    }

    pub fn tail(input: Input<'_>) -> Reads<Self> {
        // The final granule can trim more than part of the last packet.
        // Pin it before handing out the first packet. No pending PCM at EOF.
        let tail = input.get(input.size.saturating_sub(65307)..input.size)?;
        let mut candidates = 0;
        for (i, _) in tail
            .windows(4)
            .enumerate()
            .rev()
            .filter(|(_, s)| *s == b"OggS")
        {
            if size(&tail[i..]) != Some(tail.len() - i) {
                continue;
            }
            candidates += 1;
            if candidates > 16 {
                return Err(Error::Limit("Ogg end pages").into());
            }
            if let Ok(page) = Self::parse(tail.slice(i..)) {
                if !page.last {
                    return Err(Error::Truncated.into());
                }
                return Ok(page);
            }
        }
        Err(if candidates == 0 {
            Error::Truncated
        } else {
            Error::Invalid("Ogg end page CRC")
        }
        .into())
    }

    pub fn laces(&self) -> &[u8] {
        &self.data[27..27 + usize::from(self.data[26])]
    }
}

//! Native FLAC metadata and framing (RFC 9639 §§8–9).
use super::{
    flac_header::*,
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

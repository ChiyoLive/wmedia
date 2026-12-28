//! RIFF chunks, WAVEFORMATEX and WAVEFORMATEXTENSIBLE (Microsoft mmreg.h).
use super::{stream, timing};
use crate::demux::{
    CodecTag, Description, Error, Event, Format, MediaInfo, Precision, Result, SeekState, TIME,
    Track, TrackInfo, TrackKind,
    media::{Container, Input, Reads, Span},
};
use std::ops::Range;
use wmedia_core::{Audio, Bytes, Rounding, TimeBase, Timestamp};

#[derive(Default)]
pub(super) struct Wave {
    at: u64,
    end: u64,
    chunks: u32,
    fmt: Option<FormatChunk>,
    data: Option<Range<u64>>,
    track: Option<Result<Track>>,
    announce: bool,
    position: u64,
}

struct FormatChunk {
    tag: u16,
    media: Audio,
    align: u64,
    framing: Result<&'static str>,
    mask: u32,
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn short(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

impl FormatChunk {
    fn read(b: &[u8]) -> Result<Self> {
        if b.len() < 16 {
            return Err(Error::Invalid("WAVE fmt length"));
        }
        let mut tag = short(b);
        let channels = u32::from(short(&b[2..]));
        let rate = word(&b[4..]);
        let bytes_per_second = word(&b[8..]);
        let align = u32::from(short(&b[12..]));
        let bits = short(&b[14..]);
        let mut mask = 0;
        let mut known = true;
        if tag == 0xfffe {
            if b.len() < 40 || short(&b[16..]) < 22 {
                return Err(Error::Invalid("WAVE extensible fmt"));
            }
            let valid = short(&b[18..]);
            if valid > bits {
                return Err(Error::Invalid("WAVE valid bits"));
            }
            mask = word(&b[20..]);
            if mask != 0 && mask.count_ones() != channels {
                return Err(Error::Invalid("WAVE channel mask"));
            }
            known = b[26..40] == [0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113];
            if known {
                tag = short(&b[24..]);
            }
        }
        let media = Audio {
            channels: channels
                .try_into()
                .map_err(|_| Error::Invalid("WAVE channels"))?,
            sample_rate: rate.try_into().map_err(|_| Error::Invalid("WAVE rate"))?,
        };
        let framing = match (tag, bits) {
            _ if !known => Err(Error::Unsupported("WAVE subformat GUID")),
            _ if channels > 8 => Err(Error::Unsupported("WAVE channel count")),
            (1, 8) => Ok("pcm/u8"),
            (1, 16) => Ok("pcm/s16le"),
            (1, 24) => Ok("pcm/s24le"),
            (1, 32) => Ok("pcm/s32le"),
            (3, 32) => Ok("pcm/f32le"),
            (1 | 3, _) => Err(Error::Unsupported("WAVE sample width")),
            (6, _) => Err(Error::Unsupported("WAVE A-law")),
            (7, _) => Err(Error::Unsupported("WAVE mu-law")),
            _ => Err(Error::Unsupported("WAVE encoding")),
        };
        if framing.is_ok()
            && (align != channels * u32::from(bits / 8)
                || rate.checked_mul(align) != Some(bytes_per_second))
        {
            return Err(Error::Invalid("WAVE block alignment or byte rate"));
        }
        Ok(Self {
            tag,
            media,
            align: u64::from(align),
            mask,
            framing,
        })
    }

    fn track(&self, bytes: u64) -> Result<Track> {
        let mut track = stream(
            self.media,
            "pcm",
            self.framing?,
            Bytes::copy_from_slice(&self.mask.to_le_bytes()),
        );
        track.presentation = Some(0..(bytes / self.align) as i64);
        Ok(track)
    }
}

impl Wave {
    fn fields(&self) -> (&FormatChunk, &Range<u64>) {
        // Container methods other than open only run after successful discovery.
        (self.fmt.as_ref().unwrap(), self.data.as_ref().unwrap())
    }
}

impl Container for Wave {
    fn open(&mut self, input: Input<'_>) -> Reads<()> {
        if self.at == 0 {
            let hdr = input.get(0..12)?;
            self.end = 8 + u64::from(word(&hdr[4..]));
            if self.end < 12 {
                return Err(Error::Invalid("RIFF size").into());
            }
            if self.end > input.size {
                return Err(Error::Truncated.into());
            }
            self.at = 12;
        }
        while self.fmt.is_none() || self.data.is_none() {
            if self.chunks >= 65536 {
                return Err(Error::Limit("WAVE chunk count").into());
            }
            if self.end - self.at < 8 {
                return Err(Error::Invalid("WAVE chunk header").into());
            }
            let hdr = input.ahead(self.at, 8)?;
            let len = u64::from(word(&hdr[4..]));
            let body = self.at + 8;
            let end = body + len;
            if end > self.end {
                return Err(Error::Invalid("WAVE chunk size").into());
            }
            match &hdr[..4] {
                b"fmt " => {
                    if self.fmt.is_some() {
                        return Err(Error::Invalid("duplicate WAVE fmt").into());
                    }
                    let bytes = input.get(body..body + len.min(40))?;
                    self.fmt = Some(FormatChunk::read(&bytes)?);
                }
                b"data" => {
                    if self.data.is_some() {
                        return Err(Error::Unsupported("multiple WAVE data chunks").into());
                    }
                    self.data = Some(body..end);
                }
                _ => {}
            }
            // Some producers leave off the last pad byte at EOF.
            self.at = (end + (len & 1)).min(self.end);
            self.chunks += 1;
        }
        let (fmt, data) = self.fields();
        if fmt.framing.is_ok() && !(data.end - data.start).is_multiple_of(fmt.align) {
            return Err(Error::Invalid("partial WAVE sample frame").into());
        }
        self.track = Some(fmt.track(data.end - data.start));
        self.rewind()?;
        Ok(())
    }

    fn info(&self) -> MediaInfo {
        let (fmt, data) = self.fields();
        let bytes = data.end - data.start;
        let (desc, seek) = match self.track.as_ref().unwrap() {
            Ok(track) => (Description::Known(track.clone()), SeekState::Ready),
            Err(Error::Unsupported(reason)) => {
                (Description::Unsupported(reason), SeekState::Unsupported)
            }
            _ => unreachable!(),
        };
        let mut info = TrackInfo::new(1, TrackKind::Audio, desc);
        info.codec_tag = Some(CodecTag::Wave(fmt.tag));
        if fmt.framing.is_ok() {
            info.set_span(
                Some(Span {
                    start: 0,
                    end: Some((bytes / fmt.align) as i64),
                }),
                TimeBase::from_sample_rate(fmt.media.sample_rate),
                Precision::Exact,
            );
        }
        MediaInfo::new(Format::Wave, seek, vec![info])
    }

    fn next(&mut self, input: Input<'_>) -> Reads<Option<Event>> {
        let announce = std::mem::take(&mut self.announce);
        let (fmt, data) = self.fields();
        let track = match self.track.as_ref().unwrap() {
            Ok(track) => track,
            Err(Error::Unsupported(reason)) => {
                return Ok(announce.then_some(Event::Unsupported { track: 1, reason }));
            }
            Err(error) => return Err((*error).into()),
        };
        if announce {
            return Ok(Some(Event::Track(track.clone())));
        }
        let at = data.start + self.position * fmt.align;
        if at == data.end {
            return Ok(None);
        }
        let frames = ((data.end - at) / fmt.align).min(1024);
        let count = frames * fmt.align;
        let payload = input.ahead(at, count)?.slice(..count as usize);
        let packet = track.sample(payload, timing(self.position as i64, frames), true);
        self.position += frames;
        Ok(Some(Event::Packet(packet)))
    }

    fn rewind(&mut self) -> Result<()> {
        self.position = 0;
        self.announce = true;
        Ok(())
    }

    fn seek(&mut self, time: Timestamp) -> Result<()> {
        let (fmt, data) = self.fields();
        let base = TimeBase::from_sample_rate(fmt.media.sample_rate);
        let tick = time.rescale(base, Rounding::Floor).ok_or(TIME)?.ticks;
        self.position = (tick.max(0) as u64).min((data.end - data.start) / fmt.align);
        self.announce = true;
        Ok(())
    }

    fn scan(&mut self, _: Input<'_>) -> Reads<()> {
        Ok(())
    }
}

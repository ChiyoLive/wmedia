//! Single logical stream. Pages establish granule anchors. Packets can span
//! many pages and a final page can contain many packets (RFC 7845 §4).
mod page;
use self::page::Page;
use super::{frames::MAX_POINTS, timing};
use crate::demux::{
    Description, Error, Event, Format, MediaInfo, Precision, Result, SeekState, TIME, Track,
    TrackInfo, TrackKind, mapping,
    media::{Container, Input, Reads, Span},
};
use std::collections::VecDeque;
use wmedia_core::{Bytes, Rounding, TimeBase, Timestamp};
use wmedia_opus::{OpusHead, PacketInfo};

const PACKET: usize = 1 << 20;
const COMMENT: usize = 16 << 20;

#[derive(Default, Clone, Copy)]
struct Position {
    at: u64,
    seq: u32,
    sample: i64,
    prev: u16,
}

struct Packet {
    data: Bytes,
    start: i64,
    count: u32,
}

struct AudioStream {
    track: Track,
    clock: TimeBase,
    pre_skip: i64,
    ident: Option<Bytes>,
    modes: Option<wmedia_vorbis::Modes>,
}

fn vorbis_error(e: wmedia_vorbis::Error) -> Error {
    match e {
        wmedia_vorbis::Error::Limit(s) => Error::Limit(s),
        wmedia_vorbis::Error::Unsupported(s) => Error::Unsupported(s),
        _ => Error::Invalid("Vorbis packet or header"),
    }
}

impl AudioStream {
    fn read(b: &[u8]) -> Result<Self> {
        if b.starts_with(b"OpusHead") {
            let clock = TimeBase::new(1, 48000).unwrap();
            let stream = mapping::opus(b, clock)?;
            let head = OpusHead::read(b).map_err(|_| Error::Invalid("OpusHead"))?;
            Ok(Self {
                track: Track::new(1, stream),
                clock,
                pre_skip: head.pre_skip.into(),
                ident: None,
                modes: None,
            })
        } else if b.starts_with(b"\x01vorbis") {
            let id = wmedia_vorbis::Identification::read(b).map_err(vorbis_error)?;
            Ok(Self {
                clock: TimeBase::from_sample_rate(id.media.sample_rate),
                pre_skip: 0,
                track: super::stream(id.media, "vorbis", "vorbis/packet", Bytes::new()),
                ident: Some(Bytes::copy_from_slice(b)),
                modes: None,
            })
        } else if b.starts_with(b"\x7fFLAC") {
            Err(Error::Unsupported("Ogg FLAC"))
        } else if b.starts_with(b"Speex   ") {
            Err(Error::Unsupported("Ogg Speex"))
        } else {
            Err(Error::Unsupported("Ogg codec"))
        }
    }
    fn setup(&mut self, setup: &[u8]) -> Result<()> {
        let mut init = self
            .ident
            .take()
            .ok_or(Error::Invalid("missing Vorbis identification"))?
            .to_vec();
        init.extend_from_slice(setup);
        let id = wmedia_vorbis::Identification::read(&init[..30]).map_err(vorbis_error)?;
        self.modes = Some(wmedia_vorbis::Modes::read(&init).map_err(vorbis_error)?);
        self.track = super::stream(id.media, "vorbis", "vorbis/packet", init.into());
        Ok(())
    }

    fn samples(&self, packet: &[u8], prev: &mut u16) -> Result<u32> {
        if let Some(modes) = &self.modes {
            let n = modes.block_size(packet).map_err(vorbis_error)?;
            let last = std::mem::replace(prev, n);
            return Ok(if last == 0 {
                0
            } else {
                u32::from(last + n) / 4
            });
        }
        PacketInfo::read(packet)
            .map(|p| p.samples())
            .map_err(|_| Error::Invalid("Ogg Opus packet"))
    }
}

#[derive(Default)]
pub(super) struct Ogg {
    serial: u32,
    stream: Option<AudioStream>,
    end: i64,
    start: Option<Position>,
    first_audio: Option<Position>,
    comment_done: bool,
    pos: Position,
    fragment: Vec<u8>,
    fragment_bytes: usize,
    queue: VecDeque<Packet>,
    announce: bool,
    index: Vec<Position>,
    step: i64,
    scanning: bool,
    scanned: bool,
}

impl Ogg {
    fn stream(&self) -> &AudioStream {
        self.stream.as_ref().unwrap()
    }

    fn page(&mut self, input: Input<'_>) -> Reads<Page> {
        let p = Page::read(input, self.pos.at)?;
        if p.first || p.serial != self.serial {
            return Err(Error::Unsupported("multiplexed or chained Ogg").into());
        }
        if p.seq != self.pos.seq || p.continued != (self.fragment_bytes != 0) {
            return Err(Error::Invalid("Ogg sequence or continuation").into());
        }
        self.pos.seq = self.pos.seq.wrapping_add(1);
        self.pos.at += p.data.len() as u64;
        if p.last && self.pos.at != input.size {
            return Err(Error::Unsupported("chained Ogg").into());
        }
        if self.pos.at == input.size && !p.last {
            return Err(Error::Truncated.into());
        }
        Ok(p)
    }

    // Consume the segments of one packet on a page. Keep only the signature
    // of a comment packet. Cover art may span many pages.
    fn part(&mut self, b: Bytes, done: bool, comment: bool) -> Result<Option<Bytes>> {
        let n = self.fragment_bytes + b.len();
        if n > if comment { COMMENT } else { PACKET } {
            return Err(Error::Limit("Ogg packet"));
        }
        if self.fragment_bytes == 0 && done {
            return Ok(Some(b));
        }
        let take = if comment {
            (8 - self.fragment.len()).min(b.len())
        } else {
            b.len()
        };
        self.fragment.extend_from_slice(&b[..take]);
        if done {
            self.fragment_bytes = 0;
            Ok(Some(std::mem::take(&mut self.fragment).into()))
        } else {
            self.fragment_bytes = n;
            Ok(None)
        }
    }

    fn identify(&mut self, input: Input<'_>) -> Reads<()> {
        let p = Page::read(input, 0)?;
        let laces = p.laces();
        if !p.first
            || p.last
            || p.continued
            || p.granule != 0
            || p.seq != 0
            || !matches!(laces.split_last(),Some((&last, rest)) if last < 255 && rest.iter().all(|&n| n == 255))
        {
            return Err(Error::Invalid("Ogg identification page").into());
        }
        let stream = AudioStream::read(&p.data[27 + laces.len()..])?;
        let tail = Page::tail(input)?;
        if tail.serial != p.serial {
            return Err(Error::Unsupported("multiple Ogg streams").into());
        }
        if tail.granule < stream.pre_skip {
            return Err(Error::Invalid("Ogg end granule").into());
        }
        self.serial = p.serial;
        self.pos.at = p.data.len() as u64;
        self.pos.seq = 1;
        self.end = tail.granule;
        self.stream = Some(stream);
        Ok(())
    }

    fn headers(&mut self, input: Input<'_>) -> Reads<()> {
        while self.first_audio.is_none() {
            let p = self.page(input)?;
            if p.last || p.laces().is_empty() {
                return Err(Error::Invalid("Ogg header page").into());
            }
            let mut offset = 27 + p.laces().len();
            for (i, &n) in p.laces().iter().enumerate() {
                let end = offset + usize::from(n);
                let b = p.data.slice(offset..end);
                offset = end;
                if let Some(tag) = self.part(b, n < 255, !self.comment_done)? {
                    if !self.comment_done {
                        self.comment_done = true;
                        if self.stream().ident.is_some() {
                            if !tag.starts_with(b"\x03vorbis") {
                                return Err(Error::Invalid("Vorbis comment").into());
                            }
                            continue;
                        }
                        if !tag.starts_with(b"OpusTags") {
                            return Err(Error::Invalid("OpusTags").into());
                        }
                    } else {
                        self.stream.as_mut().unwrap().setup(&tag)?;
                    }
                    if i + 1 != p.laces().len() || p.granule != 0 {
                        return Err(Error::Invalid("Ogg last header").into());
                    }
                    self.first_audio = Some(self.pos);
                }
            }
        }
        Ok(())
    }

    fn audio_page(&mut self, input: Input<'_>) -> Reads<()> {
        let p = self.page(input)?;
        let mut offset = 27 + p.laces().len();
        let mut samples = 0i64;
        for &n in p.laces() {
            let end = offset + usize::from(n);
            let b = p.data.slice(offset..end);
            offset = end;
            if let Some(data) = self.part(b, n < 255, false)? {
                let count = self
                    .stream
                    .as_ref()
                    .unwrap()
                    .samples(&data, &mut self.pos.prev)?;
                self.queue.push_back(Packet {
                    data,
                    start: samples,
                    count,
                });
                samples += i64::from(count);
            }
        }
        if p.last && self.fragment_bytes != 0 {
            return Err(Error::Truncated.into());
        }
        if self.queue.is_empty() {
            if p.granule != -1 || p.last {
                return Err(Error::Invalid("Ogg empty page").into());
            }
            return Ok(());
        }
        if p.granule < 0 {
            return Err(Error::Invalid("Ogg missing granule").into());
        }
        if self.start.is_none() {
            let mut start = self.first_audio.unwrap();
            start.sample = if self.stream().modes.is_some() && !p.last {
                // A negative first Vorbis position edits the head of the first overlap.
                let first = p.granule - samples;
                if first < -i64::from(self.queue.get(1).map_or(0, |p| p.count)) {
                    return Err(Error::Invalid("Vorbis initial granule").into());
                }
                first
            } else {
                (p.granule - samples).max(0)
            };
            self.start = Some(start);
            self.pos.sample = start.sample;
            let stream = self.stream.as_mut().unwrap();
            let valid = start
                .sample
                .max(0)
                .checked_add(stream.pre_skip)
                .ok_or(TIME)?;
            if valid > self.end {
                return Err(Error::Invalid("Ogg pre-skip").into());
            }
            stream.track.presentation = Some(valid..self.end);
        }
        let end = self.pos.sample.checked_add(samples).ok_or(TIME)?;
        if p.granule > self.end
            || p.granule < self.pos.sample
            || p.granule > end
            || (!p.last && p.granule != end)
            || (p.last && p.granule != self.end)
        {
            return Err(Error::Invalid("Ogg granule position").into());
        }
        for packet in &mut self.queue {
            packet.start += self.pos.sample;
        }
        self.pos.sample = end;
        Ok(())
    }

    fn go(&mut self, pos: Position) {
        self.pos = pos;
        self.fragment.clear();
        self.fragment_bytes = 0;
        self.queue.clear();
        self.announce = true;
        self.scanning = false;
    }
}

impl Container for Ogg {
    fn open(&mut self, input: Input<'_>) -> Reads<()> {
        if self.stream.is_none() {
            self.identify(input)?;
        }
        self.headers(input)?;
        while self.start.is_none() {
            self.audio_page(input)?;
        }
        self.announce = true;
        Ok(())
    }

    fn info(&self) -> MediaInfo {
        let stream = self.stream();
        let mut info = TrackInfo::new(
            1,
            TrackKind::Audio,
            Description::Known(stream.track.clone()),
        );
        let start = stream.track.presentation.as_ref().unwrap().start;
        info.set_span(
            Some(Span {
                start,
                end: Some(self.end),
            }),
            stream.clock,
            Precision::Exact,
        );
        let seek = if self.scanned {
            SeekState::Ready
        } else {
            SeekState::NeedsScan
        };
        MediaInfo::new(Format::Ogg, seek, vec![info])
    }

    fn next(&mut self, input: Input<'_>) -> Reads<Option<Event>> {
        if std::mem::take(&mut self.announce) {
            return Ok(Some(Event::Track(self.stream().track.clone())));
        }
        while self.queue.is_empty() {
            if self.pos.at == input.size {
                return Ok(None);
            }
            self.audio_page(input)?;
        }
        let p = self.queue.pop_front().unwrap();
        let t = timing(p.start, u64::from(p.count));
        let sample = self.stream().track.sample(p.data, t, false);
        Ok(Some(Event::Packet(sample)))
    }

    fn rewind(&mut self) -> Result<()> {
        self.go(self.start.unwrap());
        Ok(())
    }

    fn seek(&mut self, time: Timestamp) -> Result<()> {
        let q = time
            .rescale(self.stream().clock, Rounding::Floor)
            .ok_or(TIME)?
            .ticks;
        // RFC 7845 §4.6 requires at least 3840 decoded samples before q.
        // A Vorbis seek must include at least one complete preceding block.
        let t = q.saturating_sub(if self.stream().modes.is_some() {
            8192
        } else {
            3840
        });
        let i = self.index.partition_point(|p| p.sample <= t);
        let pos = if i > 0 {
            self.index[i - 1]
        } else {
            self.start.unwrap()
        };
        self.go(pos);
        Ok(())
    }

    fn scan(&mut self, input: Input<'_>) -> Reads<()> {
        if !self.scanning {
            self.rewind()?;
            self.index.clear();
            self.step = i64::from(self.stream().clock.ratio().1);
            self.scanning = true;
        }
        while self.pos.at < input.size {
            let here = self.pos;
            let complete = self.fragment_bytes == 0;
            self.audio_page(input)?;
            self.queue.clear();
            if complete
                && self
                    .index
                    .last()
                    .is_none_or(|p| here.sample - p.sample >= self.step)
            {
                if self.index.len() == MAX_POINTS {
                    let mut keep = false;
                    self.index.retain(|_| {
                        keep = !keep;
                        keep
                    });
                    self.step = self.step.saturating_mul(2);
                }
                self.index.push(here);
            }
        }
        self.scanned = true;
        self.rewind()?;
        Ok(())
    }
}

//! File IO and video track selection live here, outside the demuxers.
use super::{Data, Result};
use std::{
    collections::VecDeque,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    sync::Arc,
};
#[cfg(all(windows, target_pointer_width = "64"))]
use wmedia::h265;
use wmedia::{
    core::{
        AnyPacket, AnyStream, Bytes, Codec, CodecParameters, Packet, StreamDesc, TimeBase,
        Timestamp, Video,
    },
    format::demux::{
        Error, Event, FlvDemuxer, MatroskaDemuxer, MediaReader, MpegTsDemuxer, SeekState, Step,
    },
    h264,
};

const CHUNK: usize = 64 * 1024;

/// A file that can be positioned.
struct Media {
    reader: MediaReader,
    offset: u64,
    window: Bytes,
    size: u64,
}

impl Media {
    fn next(&mut self, data: &mut Data) -> Result<Option<Event>> {
        loop {
            match self.reader.poll(self.offset, &self.window)? {
                Step::Event(event) => return Ok(Some(event)),
                Step::End => return Ok(None),
                Step::Read(range) => {
                    let len = (range.end - range.start)
                        .max(CHUNK as u64)
                        .min(self.size - range.start);
                    let Data::File(file, _) = data else {
                        unreachable!()
                    };
                    file.seek(SeekFrom::Start(range.start))?;
                    let mut bytes = vec![0; usize::try_from(len)?];
                    file.read_exact(&mut bytes)?;
                    (self.offset, self.window) = (range.start, bytes.into());
                }
            }
        }
    }

    /// Read until the media information is there.
    fn info(&mut self, data: &mut Data) -> Result<SeekState> {
        while !matches!(self.next(data)?, Some(Event::Info) | None) {}
        let info = self.reader.info().ok_or(Error::Truncated)?;
        Ok(info.seek)
    }
}

enum Input {
    Media(Box<Media>),
    // Pipes, which are read from start to end.
    Matroska(MatroskaDemuxer),
    Transport(Box<MpegTsDemuxer>),
    Flv(FlvDemuxer),
    AnnexB(AnnexB),
}

impl Input {
    fn probe(data: &[u8], extension: &str) -> Result<Self> {
        // Prefer signatures over filename hints, including for renamed files.
        if data.starts_with(b"FLV") {
            return Ok(Self::Flv(FlvDemuxer::new()));
        }
        if data.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
            return Ok(Self::Matroska(MatroskaDemuxer::new()));
        }
        if matches!(
            data.get(4..8),
            Some(b"ftyp" | b"moov" | b"mdat" | b"wide" | b"free" | b"skip")
        ) {
            return Err("MP4 and MOV input require a seekable file".into());
        }
        if [(0, 188), (4, 192), (0, 204)]
            .into_iter()
            .any(|(start, step)| (0..3).all(|i| data.get(start + i * step) == Some(&0x47)))
        {
            return Ok(Self::Transport(Box::default()));
        }
        match extension {
            "mkv" | "webm" | "mk3d" => Ok(Self::Matroska(MatroskaDemuxer::new())),
            "ts" | "mts" | "m2ts" | "m2t" => Ok(Self::Transport(Box::default())),
            "flv" => Ok(Self::Flv(FlvDemuxer::new())),
            _ => Self::annex_b(data, extension),
        }
    }

    fn annex_b(data: &[u8], extension: &str) -> Result<Self> {
        let first = h264::nal::start_code_units(data).next();
        if matches!(extension, "264" | "h264" | "avc")
            || first.is_some_and(|unit| matches!(unit[0], 0x67 | 0x27 | 0x47 | 0x09))
                && data.starts_with(&[0, 0])
        {
            return Ok(Self::AnnexB(AnnexB::new(Split::Avc(Default::default()))));
        }
        #[cfg(all(windows, target_pointer_width = "64"))]
        if matches!(extension, "265" | "h265" | "hevc")
            || first.is_some_and(|unit| matches!(unit[0], 0x40 | 0x42 | 0x46))
                && data.starts_with(&[0, 0])
        {
            return Ok(Self::AnnexB(AnnexB::new(Split::Hevc(Default::default()))));
        }
        Err(Error::Unsupported("input container").into())
    }
}

#[derive(Default)]
struct VideoTrack {
    id: Option<u32>,
    presentation: Option<Range<i64>>,
    unsupported: Option<&'static str>,
    error: Option<Error>,
    ready: VecDeque<Packet<Video>>,
}

impl VideoTrack {
    fn accept(&mut self, event: Event) {
        match event {
            Event::Track(t) if self.id.is_none() && matches!(t.stream, AnyStream::Video(_)) => {
                self.id = Some(t.id);
                self.presentation = t.presentation;
            }
            Event::Packet(sample) if self.id == Some(sample.track) => {
                if let AnyPacket::Video(packet) = sample.packet {
                    self.ready.push_back(packet);
                }
            }
            Event::Unsupported { track, reason } => {
                if self.id == Some(track) {
                    self.error = Some(Error::Unsupported(reason));
                }
                self.unsupported.get_or_insert(reason);
            }
            Event::Discontinuity { track }
                if self.id.is_some() && (track.is_none() || track == self.id) =>
            {
                self.error = Some(Error::Invalid("video stream discontinuity"));
            }
            _ => {}
        }
    }
}

pub(super) struct Packets {
    data: Data,
    input: Input,
    video: VideoTrack,
    ended: bool,
}

impl Packets {
    pub fn open(mut data: Data, prefix: &[u8], extension: &str) -> Result<Self> {
        let input = match data {
            Data::Pipe(_) => Input::probe(prefix, extension)?,
            Data::File(_, size) => {
                let mut media = Media {
                    reader: MediaReader::new(size),
                    offset: 0,
                    window: Bytes::new(),
                    size,
                };
                match media.info(&mut data) {
                    Ok(_) => Input::Media(Box::new(media)),
                    Err(error) => match error.downcast_ref() {
                        Some(Error::Unsupported("file format")) => {
                            if let Data::File(file, _) = &mut data {
                                file.rewind()?;
                            }
                            Input::annex_b(prefix, extension)?
                        }
                        _ => return Err(error),
                    },
                }
            }
        };
        let mut packets = Self {
            data,
            input,
            video: VideoTrack::default(),
            ended: false,
        };
        // Sample only a short prefix of compressed packets for cadence and origin.
        let mut bytes = 0;
        while !packets.ended && packets.video.ready.len() < 16 && bytes < 4 * 1024 * 1024 {
            let before = packets.video.ready.len();
            packets.feed()?;
            bytes += packets
                .video
                .ready
                .iter()
                .skip(before)
                .map(|p| p.data.len())
                .sum::<usize>();
        }
        if packets.video.ready.is_empty() {
            if packets.video.id.is_none()
                && let Some(reason) = packets.video.unsupported
            {
                return Err(Error::Unsupported(reason).into());
            }
            return Err("no video packets in input".into());
        }
        Ok(packets)
    }

    pub fn prefix(&self) -> &VecDeque<Packet<Video>> {
        &self.video.ready
    }

    pub fn presentation(&self) -> Option<Range<i64>> {
        self.video.presentation.clone()
    }

    pub fn seek(&mut self, at: Timestamp) -> Result<()> {
        let Input::Media(media) = &mut self.input else {
            return Ok(());
        };
        let mut state = media.reader.info().map(|info| info.seek);
        if state == Some(SeekState::NeedsScan) {
            // Faster than decoding everything before the time.
            media.reader.scan()?;
            state = Some(media.info(&mut self.data)?);
        }
        if state != Some(SeekState::Ready) {
            return Ok(());
        }
        media.reader.seek(at)?;
        self.video.ready.clear();
        self.ended = false;
        Ok(())
    }

    pub fn next(&mut self) -> Result<Option<Packet<Video>>> {
        while self.video.ready.is_empty() && !self.ended {
            self.feed()?;
        }
        Ok(self.video.ready.pop_front())
    }

    fn feed(&mut self) -> Result<()> {
        let video = &mut self.video;
        if let Input::Media(media) = &mut self.input {
            match media.next(&mut self.data)? {
                Some(event) => video.accept(event),
                None => self.ended = true,
            }
        } else {
            let mut bytes = vec![0; CHUNK];
            let count = self.data.reader().read(&mut bytes)?;
            bytes.truncate(count);
            self.ended = bytes.is_empty();
            let emit = |event| video.accept(event);
            match &mut self.input {
                Input::Matroska(reader) if self.ended => reader.finish(emit)?,
                Input::Matroska(reader) => reader.push(bytes.into(), emit)?,
                Input::Transport(reader) if self.ended => reader.finish(emit)?,
                Input::Transport(reader) => reader.push(&bytes, emit)?,
                Input::Flv(reader) if self.ended => reader.finish(emit)?,
                Input::Flv(reader) => reader.push(bytes.into(), emit)?,
                Input::AnnexB(reader) => reader.push(&bytes, &mut video.ready)?,
                Input::Media(_) => unreachable!(),
            }
        }
        if let Some(error) = video.error {
            return Err(error.into());
        }
        Ok(())
    }
}

// Raw Annex B has no timestamps. Leave PTS unset until the decoder has
// reordered pictures. The first access unit carries the parameter sets.
enum Split {
    Avc(Box<h264::AccessUnits>),
    #[cfg(all(windows, target_pointer_width = "64"))]
    Hevc(h265::AccessUnits),
}

struct AnnexB {
    split: Split,
    stream: Option<Arc<StreamDesc<Video>>>,
    buffered: usize,
}

impl AnnexB {
    fn new(split: Split) -> Self {
        Self {
            split,
            stream: None,
            buffered: 0,
        }
    }

    fn push(&mut self, data: &[u8], ready: &mut VecDeque<Packet<Video>>) -> Result<()> {
        self.buffered += data.len();
        if self.buffered > 64 * 1024 * 1024 {
            return Err(Error::Limit("Annex B access unit").into());
        }
        let mut units = Vec::new();
        let add = |bytes| units.push(bytes);
        match &mut self.split {
            Split::Avc(reader) if data.is_empty() => reader.finish(add),
            Split::Avc(reader) => reader.push(data, add),
            #[cfg(all(windows, target_pointer_width = "64"))]
            Split::Hevc(reader) if data.is_empty() => reader.finish(add),
            #[cfg(all(windows, target_pointer_width = "64"))]
            Split::Hevc(reader) => reader.push(data, add),
        }
        for data in units {
            self.buffered = self.buffered.saturating_sub(data.len());
            if self.stream.is_none() {
                let (media, codec, framing) = match self.split {
                    Split::Avc(_) => {
                        let unit = h264::nal::annex_b_units(&data)
                            .find(|u| u[0] & 31 == 7)
                            .ok_or("Annex B input is missing an H.264 SPS")?;
                        (h264::Sps::read(unit)?.size(), h264::H264::ID, h264::ANNEX_B)
                    }
                    #[cfg(all(windows, target_pointer_width = "64"))]
                    Split::Hevc(_) => {
                        let unit = h265::nal::annex_b_units(&data)
                            .find(|u| u[0] >> 1 == h265::nal::SPS)
                            .ok_or("Annex B input is missing an H.265 SPS")?;
                        (h265::Sps::read(unit)?.size(), h265::H265::ID, h265::ANNEX_B)
                    }
                };
                self.stream = Some(Arc::new(StreamDesc {
                    media: media.ok_or("invalid coded dimensions")?,
                    codec: CodecParameters {
                        codec,
                        framing,
                        init_data: Bytes::new(),
                    },
                    time_base: TimeBase::new(1, 90_000).unwrap(),
                }));
            }
            ready.push_back(Packet {
                stream: self.stream.as_ref().unwrap().clone(),
                data,
                timing: Default::default(),
                flags: Default::default(),
            });
        }
        Ok(())
    }
}

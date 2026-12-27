//! ITU-T H.222.0 transport and elementary streams.
mod adts;
mod custom;
mod media;
mod transport;
mod video;

use super::{Error, Event, MAX_CONFIG, MAX_SAMPLE, Result, TIME, Track};
pub use custom::{MpegTsCodecMapping, PesInput};
pub(super) use media::MpegTsFile;
use std::collections::{BTreeMap, VecDeque};
pub(super) use transport::find_packet;
use transport::{
    Synchronizer,
    demux::{Demuxer, Event as Ts, Issue, Stream},
};
use wmedia_core::{PacketTiming, TimeBase};

/// Streaming MPEG-TS input. Detects 188-byte TS, 192-byte M2TS and
/// 204-byte packets. Reads one program, the first in the PAT by default.
/// A PES boundary need not be an access unit boundary.
#[derive(Default)]
pub struct MpegTsDemuxer {
    sync: Synchronizer,
    demux: Demuxer,
    program: Program,
    mappings: Mappings,
    finished: bool,
}

#[derive(Clone, Default)]
struct Mappings {
    codecs: BTreeMap<u8, custom::Factory>,
    private: BTreeMap<u16, u8>,
}

impl Mappings {
    /// The parser for a stream and the type that selects it.
    fn find(&self, info: &Stream) -> (u8, Option<&custom::Factory>) {
        let kind = if info.stream_type == 0x06 {
            self.private.get(&info.pid).copied().unwrap_or(0x06)
        } else {
            info.stream_type
        };
        (kind, self.codecs.get(&kind))
    }
}

impl MpegTsDemuxer {
    /// Start at the first program in the PAT.
    pub fn new() -> Self {
        Self::default()
    }

    /// Wait for the PMT of this program number.
    pub fn with_program(number: u16) -> Self {
        let mut ts = Self::new();
        ts.demux.select_program(Some(number), |_| {});
        ts
    }

    /// Route private PES (PMT stream type 0x06) on this PID through the
    /// parser for `stream_type`. Other PIDs and explicit PMT types are
    /// unaffected. Use this only when the application knows the format.
    ///
    /// For example, some M2TS recordings store ADTS AAC on PID 0x1100
    /// without an identifying descriptor.
    ///
    /// ```rust
    /// # use wmedia_format::demux::MpegTsDemuxer;
    /// let reader = MpegTsDemuxer::new().with_private_stream_type(0x1100, 0x0f);
    /// ```
    pub fn with_private_stream_type(mut self, pid: u16, stream_type: u8) -> Self {
        self.mappings.private.insert(pid, stream_type);
        self
    }

    /// Switch to another program, or the first PAT entry with `None`.
    /// A change retires the current map and reports a discontinuity.
    /// The new program starts at its next PMT. An absent program stays
    /// selected as a request until a later PAT announces it.
    pub fn select_program(
        &mut self,
        number: Option<u16>,
        mut emit: impl FnMut(Event),
    ) -> Result<()> {
        if self.finished {
            return Err(Error::Finished);
        }
        self.demux.select_program(number, |event| {
            if matches!(event, Ts::Selection(_)) {
                self.program.retire(&mut emit);
            }
        });
        Ok(())
    }

    /// Numbers in the most recent complete PAT, in table order.
    pub fn programs(&self) -> impl Iterator<Item = u16> + '_ {
        self.demux.programs().iter().map(|p| p.number)
    }

    /// The selected program, if found in the PAT.
    pub fn selected_program(&self) -> Option<u16> {
        self.demux.selected_program()
    }

    /// Consume a chunk of any size. An event callback may keep the packet.
    pub fn push(&mut self, bytes: &[u8], mut emit: impl FnMut(Event)) -> Result<()> {
        if self.finished {
            return Err(Error::Finished);
        }
        let mut result = Ok(());
        self.demux.feed(&mut self.sync, bytes, |event| {
            if result.is_ok() {
                result = self.program.accept(event, &self.mappings, &mut emit);
            }
        });
        self.finished = result.is_err();
        result
    }

    /// Drain the last unbounded PES and any remaining complete pictures.
    /// An incomplete transport packet is reported as a discontinuity.
    pub fn finish(&mut self, mut emit: impl FnMut(Event)) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        let mut result = Ok(());
        self.demux.finish_stream(&mut self.sync, |event| {
            if result.is_ok() {
                result = self.program.accept(event, &self.mappings, &mut emit);
            }
        });
        result?;
        if !self.program.have_map {
            return Err(Error::Invalid("missing TS program map"));
        }
        for stream in &mut self.program.streams {
            stream.input(PesInput::Finish, &mut emit)?;
        }
        Ok(())
    }

    /// Another reader that continues elsewhere in the same input, near this
    /// time in ticks of 90 kHz. It knows the program and the descriptions.
    fn branch(&self, ticks: i64) -> Self {
        let streams = self.program.streams.iter();
        Self {
            sync: Synchronizer::new(),
            demux: self.demux.branch(ticks),
            program: Program {
                streams: streams.map(|s| s.branch(&self.mappings)).collect(),
                have_map: self.program.have_map,
                buffered: 0,
                joining: true,
            },
            mappings: self.mappings.clone(),
            finished: false,
        }
    }

    /// Forget partial packets, clocks and descriptions. Keep the program choice and mappings.
    pub fn reset(&mut self) {
        self.demux.reset();
        self.sync.reset();
        self.program = Program::default();
        self.finished = false;
    }
}

#[derive(Default)]
struct Program {
    streams: Vec<Elementary>,
    have_map: bool,
    buffered: usize,
    /// Nothing has been read after a jump. It can lead into a packet.
    joining: bool,
}

impl Program {
    fn retire(&mut self, emit: &mut impl FnMut(Event)) {
        if self.have_map {
            emit(Event::Discontinuity { track: None });
        }
        *self = Self::default();
    }

    fn accept(
        &mut self,
        event: Ts<'_>,
        mappings: &Mappings,
        emit: &mut impl FnMut(Event),
    ) -> Result<()> {
        let joining = std::mem::take(&mut self.joining);
        let (pid, input) = match event {
            Ts::Selection(_) => {
                self.retire(emit);
                return Ok(());
            }
            Ts::Pmt { streams, .. } => {
                // A PMT version change can leave most PIDs untouched.
                let mut previous = std::mem::take(&mut self.streams);
                for info in streams {
                    let (kind, factory) = mappings.find(info);
                    if let Some(i) = previous.iter().position(|s| {
                        s.info.same_track(info)
                            && (factory.is_none() || s.info.descriptors == info.descriptors)
                    }) {
                        self.streams.push(previous.swap_remove(i));
                    } else {
                        self.streams
                            .push(Elementary::new(info, kind, factory, emit)?);
                    }
                }
                for old in previous {
                    emit(Event::Discontinuity {
                        track: Some(old.info.pid.into()),
                    });
                }
                self.buffered = self.streams.iter().map(|s| s.clock.pending()).sum();
                self.have_map = true;
                return Ok(());
            }
            Ts::PesStart {
                pid,
                header,
                pts,
                dts,
            } => (
                pid,
                PesInput::Start {
                    stream_id: header.stream_id,
                    aligned: header.data_alignment_indicator,
                    timing: PacketTiming {
                        pts,
                        dts: dts.or(pts),
                        duration: None,
                    },
                },
            ),
            Ts::Data { pid, bytes } => (pid, PesInput::Data(bytes)),
            Ts::PesEnd { pid } => (pid, PesInput::End),
            Ts::Skipped { .. } if joining => return Ok(()),
            Ts::Skipped { .. } => {
                // Packet continuity identifies affected PIDs. Keep unrelated
                // frames, including the final picture before a short tail.
                emit(Event::Discontinuity { track: None });
                return Ok(());
            }
            Ts::Issue {
                pid,
                reason: Issue::Scrambled(_) | Issue::Pes(transport::pes::PesError::Scrambled(_)),
            } => {
                if let Some(stream) = self.streams.iter_mut().find(|s| s.info.pid == pid)
                    && !matches!(stream.codec, Codec::Unsupported)
                {
                    self.buffered -= stream.clock.pending();
                    stream.unsupported("scrambled MPEG-TS payload", emit);
                }
                return Ok(());
            }
            Ts::Issue {
                reason: Issue::ExcessDuplicate,
                ..
            } => return Ok(()),
            Ts::Issue { pid, .. } | Ts::Discontinuity { pid } => {
                emit(Event::Discontinuity {
                    track: Some(pid.into()),
                });
                (pid, PesInput::Reset)
            }
            // An abort accompanies an issue, a discontinuity or a remap.
            _ => return Ok(()),
        };
        let Some(stream) = self.streams.iter_mut().find(|s| s.info.pid == pid) else {
            return Ok(());
        };
        let before = stream.clock.pending();
        if let PesInput::Data(bytes) = input
            && matches!(stream.codec, Codec::Video(_) | Codec::Aac(_))
            && self.buffered + bytes.len() > MAX_SAMPLE
        {
            return Err(Error::Limit("TS elementary data"));
        }
        stream.input(input, emit)?;
        self.buffered = self.buffered - before + stream.clock.pending();
        Ok(())
    }
}

struct Elementary {
    info: Stream,
    clock: Clock,
    codec: Codec,
    in_pes: bool,
}

enum Codec {
    Video(video::Pictures),
    Aac(adts::Adts),
    Mapped(custom::Handler),
    Unsupported,
}

impl Elementary {
    fn new(
        info: &Stream,
        kind: u8,
        factory: Option<&custom::Factory>,
        emit: &mut impl FnMut(Event),
    ) -> Result<Self> {
        let id = info.pid.into();
        let codec = match (kind, factory) {
            (_, Some(open)) if info.is_pes() => open(id, &info.descriptors).map(Codec::Mapped),
            (0x1b | 0x24, _) => Ok(Codec::Video(video::Pictures::new(id, kind == 0x24))),
            (0x0f, _) => Ok(Codec::Aac(adts::Adts::new(id))),
            _ => Err(Error::Unsupported("MPEG-TS stream type")),
        };
        let codec = match codec {
            Err(Error::Unsupported(reason)) => {
                emit(Event::Unsupported { track: id, reason });
                Codec::Unsupported
            }
            result => result?,
        };
        Ok(Self {
            info: info.clone(),
            codec,
            clock: Clock::default(),
            in_pes: false,
        })
    }

    /// The same stream elsewhere, without any partial data.
    fn branch(&self, mappings: &Mappings) -> Self {
        let codec = match &self.codec {
            Codec::Video(v) => Codec::Video(v.branch()),
            Codec::Aac(a) => Codec::Aac(a.branch()),
            Codec::Mapped(_) => {
                let open = mappings.find(&self.info).1;
                let handler = open.map(|f| f(self.info.pid.into(), &self.info.descriptors));
                match handler {
                    Some(Ok(handler)) => Codec::Mapped(handler),
                    _ => Codec::Unsupported,
                }
            }
            Codec::Unsupported => Codec::Unsupported,
        };
        Self {
            info: self.info.clone(),
            clock: Clock::default(),
            codec,
            in_pes: false,
        }
    }

    fn unsupported(&mut self, reason: &'static str, emit: &mut impl FnMut(Event)) {
        self.codec = Codec::Unsupported;
        self.clock = Clock::default();
        emit(Event::Unsupported {
            track: self.info.pid.into(),
            reason,
        });
    }

    fn input(&mut self, input: PesInput<'_>, emit: &mut impl FnMut(Event)) -> Result<()> {
        match input {
            PesInput::Start { .. } => self.in_pes = true,
            PesInput::Data(_) | PesInput::End if !self.in_pes => return Ok(()),
            PesInput::End | PesInput::Reset | PesInput::Finish => self.in_pes = false,
            _ => {}
        }
        if let PesInput::Data(bytes) = input
            && matches!(self.codec, Codec::Aac(_) | Codec::Video(_))
        {
            self.clock.end = self
                .clock
                .end
                .checked_add(bytes.len() as u64)
                .ok_or(Error::Limit("TS byte position"))?;
        }
        if matches!(input, PesInput::Reset) {
            self.clock = Clock::default();
        }
        let result = match (&mut self.codec, input) {
            (Codec::Mapped(handle), _) => handle(input, emit),
            (Codec::Unsupported, _) => return Ok(()),
            (_, PesInput::Start { timing, .. }) => self.clock.mark(timing),
            (Codec::Video(v), PesInput::Data(bytes)) => v.push(bytes, &mut self.clock, emit),
            (Codec::Aac(a), PesInput::Data(bytes)) => a.push(bytes, &mut self.clock, emit),
            (_, PesInput::End) => Ok(()),
            (Codec::Video(v), PesInput::Reset) => {
                v.discard();
                Ok(())
            }
            (Codec::Aac(a), PesInput::Reset) => {
                a.discard();
                Ok(())
            }
            (Codec::Video(v), PesInput::Finish) => v.finish(&mut self.clock, emit),
            (Codec::Aac(a), PesInput::Finish) => a.finish(),
        };
        if let Err(Error::Unsupported(reason)) = result {
            self.unsupported(reason, emit);
            return Ok(());
        }
        result
    }
}

fn clock_base() -> TimeBase {
    TimeBase::new(1, 90_000).unwrap()
}

// A PES timestamp belongs to the first access unit starting at or after
// that byte position. Data of an earlier access unit may extend past it.
#[derive(Default)]
struct Clock {
    start: u64,
    end: u64,
    marks: VecDeque<(u64, PacketTiming)>,
}

impl Clock {
    fn pending(&self) -> usize {
        (self.end - self.start) as usize
    }

    fn mark(&mut self, timing: PacketTiming) -> Result<()> {
        if timing.pts.is_some() || timing.dts.is_some() {
            if self.marks.len() >= 4096 {
                return Err(Error::Limit("PES timestamps without access units"));
            }
            self.marks.push_back((self.end, timing));
        }
        Ok(())
    }

    fn take(&mut self, length: usize) -> PacketTiming {
        let mut stamp = PacketTiming::default();
        while let Some(&(at, next)) = self.marks.front()
            && at <= self.start
        {
            stamp = next;
            self.marks.pop_front();
        }
        self.start += length as u64;
        stamp
    }
}

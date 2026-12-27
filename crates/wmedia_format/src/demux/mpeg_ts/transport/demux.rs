// Adapted from mpeg2 0.1.0, src/ts/demux.rs (MIT). See LICENSE-mpeg2.
//! Incremental demultiplexing of a selected transport stream program.

mod continuity;
mod psi;
mod time;
use super::{
    AdaptationFieldControl, ClockReference, FieldError, Packet, SyncEvent, Synchronizer,
    pes::{PesAssembler, PesError, PesEvent, PesHeader},
};
use continuity::{Counter, Status};
pub use psi::PsiError;
use psi::{Psi, Table};
use time::Timeline;

/// A non-network entry of the current program association table (PAT).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Program {
    /// Program number, unique within a transport stream.
    pub number: u16,
    /// PID carrying the program map table (PMT).
    pub pmt_pid: u16,
}

/// An elementary stream announced by the selected program's PMT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    /// PID carrying the stream.
    pub pid: u16,
    /// The raw stream type code from H.222.0, section 2.4.4.
    pub stream_type: u8,
    /// Complete elementary stream descriptor loop, including tags and lengths.
    pub descriptors: Vec<u8>,
}

impl Stream {
    pub fn is_pes(&self) -> bool {
        // H.222.0 Table 2-34. Section-based streams are not PES.
        !matches!(self.stream_type, 0x05 | 0x0a..=0x0d | 0x13 | 0x16..=0x19 | 0x86)
    }

    pub fn same_track(&self, next: &Self) -> bool {
        // For MPEG audio/video a language or metadata update need not
        // interrupt a PES. Private types can identify the codec in descriptors.
        self.pid == next.pid
            && self.stream_type == next.stream_type
            && (matches!(self.stream_type, 1..=4 | 0x0f | 0x10 | 0x11 | 0x1b | 0x24)
                || self.descriptors == next.descriptors)
    }
}

/// Non-fatal errors. A stream error does not invalidate unrelated PIDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    /// The sender set the transport error indicator.
    TransportError,
    /// Scrambled transport payload. Contains the scrambling control bits.
    Scrambled(u8),
    /// Malformed adaptation field or reserved packet layout.
    Packet(FieldError),
    /// Counter mismatch outside a signalled discontinuity.
    Continuity {
        /// Expected four-bit counter for this packet.
        expected: u8,
        /// Actual counter.
        received: u8,
    },
    /// A payload packet was retransmitted more than once.
    ExcessDuplicate,
    /// Invalid or incomplete program information.
    Psi(PsiError),
    /// Malformed, scrambled or truncated PES packet.
    Pes(PesError),
}

/// Demuxer output. Borrowed data is valid for this callback only.
///
/// A consumer that needs complete PES packets must keep fragments per PID
/// until `PesEnd` and discard them on `PesAborted`. An unbounded video PES
/// can be arbitrarily large, so impose a limit if collecting fragments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event<'a> {
    /// Bytes discarded by the synchronizer in [`Demuxer::feed`] or
    /// [`Demuxer::finish_stream`]. Informational only: continuity is checked
    /// separately per PID. Packet-based input never emits this event.
    Skipped {
        /// Absolute offset of the first skipped byte.
        offset: u64,
        /// Number of skipped bytes.
        len: u64,
    },
    /// A complete, current PAT passed the CRC and consistency checks.
    Pat {
        /// Transport stream identifier.
        transport_stream_id: u16,
        /// Five-bit table version.
        version: u8,
        /// Selectable programs in PAT order.
        programs: &'a [Program],
    },
    /// The old map has been retired. Wait for a fresh PMT for the new program.
    Selection(Option<Program>),
    /// A complete, current map of the selected program.
    Pmt {
        /// Program number.
        program: u16,
        /// Five-bit table version.
        version: u8,
        /// PCR source, if signalled.
        pcr_pid: Option<u16>,
        /// All streams, including their descriptor loops.
        streams: &'a [Stream],
    },
    /// A program clock sample, independent of PES packet boundaries.
    Pcr {
        /// PID specified by the current PMT.
        pid: u16,
        /// Original base and extension.
        raw: ClockReference,
        /// Extended clock in 27 MHz ticks.
        ticks_27mhz: i64,
    },
    /// An elementary stream packet header has been assembled.
    PesStart {
        /// Elementary PID.
        pid: u16,
        /// Header including the original 33-bit timestamps.
        header: PesHeader,
        /// Extended presentation timestamp in 90 kHz ticks.
        pts: Option<i64>,
        /// Extended decoding timestamp in 90 kHz ticks, if explicit.
        dts: Option<i64>,
    },
    /// A nonempty fragment of elementary stream data, without the PES header.
    Data {
        /// Elementary PID.
        pid: u16,
        /// Borrowed directly from the input packet.
        bytes: &'a [u8],
    },
    /// Completed PES packet, including an unbounded packet drained at EOF.
    PesEnd {
        /// Elementary PID.
        pid: u16,
    },
    /// Drop any pending fragments on this PID. May also interrupt a header.
    PesAborted {
        /// Elementary PID.
        pid: u16,
    },
    /// Uninterpreted payload for section-based PMT entries, such as private sections.
    SectionPayload {
        /// Elementary PID.
        pid: u16,
        /// Payload unit start indicator.
        start: bool,
        /// TS payload including any pointer field.
        bytes: &'a [u8],
    },
    /// A permitted transport packet retransmission was suppressed.
    Duplicate {
        /// PID of the repeated packet.
        pid: u16,
    },
    /// The sender signalled a clock or continuity discontinuity.
    Discontinuity {
        /// PID carrying the indicator.
        pid: u16,
    },
    /// A recoverable stream problem.
    Issue {
        /// PID where the problem was detected.
        pid: u16,
        /// Specific reason.
        reason: Issue,
    },
}

#[derive(Default)]
struct Track {
    counter: Counter,
    pes: PesAssembler,
}

impl Track {
    fn abort(&mut self, pid: u16, emit: &mut impl FnMut(Event<'_>)) {
        if self.pes.is_active() {
            self.pes.reset();
            emit(Event::PesAborted { pid });
        }
    }

    fn process(
        &mut self,
        stream: &Stream,
        fragment: Option<(bool, &[u8])>,
        timeline: &mut Timeline,
        emit: &mut impl FnMut(Event<'_>),
    ) {
        let pid = stream.pid;
        let handle = |event: PesEvent<'_>| match event {
            PesEvent::Start(header) => {
                let (pts, dts) = timeline.resolve(header);
                emit(Event::PesStart {
                    pid,
                    header,
                    pts,
                    dts,
                });
            }
            PesEvent::Data(bytes) => emit(Event::Data { pid, bytes }),
            PesEvent::End => emit(Event::PesEnd { pid }),
            PesEvent::Error(error) => {
                emit(Event::Issue {
                    pid,
                    reason: Issue::Pes(error),
                });
                emit(Event::PesAborted { pid });
            }
        };
        match fragment {
            Some((start, bytes)) => {
                let audio = matches!(stream.stream_type, 0x03 | 0x04 | 0x0f | 0x11 | 0x1c);
                self.pes.push_for_stream(start, bytes, !audio, handle);
            }
            None => self.pes.finish(handle),
        }
    }
}

#[derive(Clone, Copy)]
enum Route {
    Pat,
    Pmt,
    Elementary(usize),
    Clock,
}

/// A single selected program from an MPEG-2 transport stream.
///
/// At most 256 programs and 64 elementary
/// streams are retained. The transport packet reader and standalone PES
/// assembler do not require an allocator. Only the selected PMT is tracked.
/// See H.222.0 §§2.4.3–2.4.4 for packet continuity, PES and PSI.
pub struct Demuxer {
    pat: Psi,
    pat_counter: Counter,
    transport_id: Option<u16>,
    programs: Vec<Program>,
    requested: Option<u16>,
    selected: Option<Program>,
    pmt: Option<Psi>,
    pmt_counter: Counter,
    pcr_pid: Option<u16>,
    pcr_counter: Counter,
    timeline: Timeline,
    // These are updated together, in PMT order. A lookup needs to scan only
    // the compact stream metadata, not each track's packet/header buffers.
    streams: Vec<Stream>,
    tracks: Vec<Track>,
    // A hint only. Check it against the current PMT even after a remap.
    last_track: usize,
}

impl Default for Demuxer {
    fn default() -> Self {
        Self::new()
    }
}

impl Demuxer {
    /// Selects the first program in the PAT unless explicitly configured.
    pub fn new() -> Self {
        Self {
            pat: Psi::pat(),
            pat_counter: Counter::default(),
            transport_id: None,
            programs: Vec::new(),
            requested: None,
            selected: None,
            pmt: None,
            pmt_counter: Counter::default(),
            pcr_pid: None,
            pcr_counter: Counter::default(),
            timeline: Timeline::default(),
            streams: Vec::new(),
            tracks: Vec::new(),
            last_track: 0,
        }
    }

    /// The last complete PAT, excluding the network information PID.
    pub fn programs(&self) -> &[Program] {
        &self.programs
    }

    /// Active program number, or `None` if the request has no current PAT entry.
    pub fn selected_program(&self) -> Option<u16> {
        self.selected.map(|p| p.number)
    }

    /// Selects a program by number, or the first PAT entry with `None`.
    /// An unavailable request remains pending. Changes retire the old tracks
    /// immediately, then wait for the requested program's next complete PMT.
    pub fn select_program(&mut self, number: Option<u16>, mut emit: impl FnMut(Event<'_>)) {
        self.requested = number;
        self.reselect(false, &mut emit);
    }

    fn reselect(&mut self, changed_transport: bool, emit: &mut impl FnMut(Event<'_>)) {
        let selected = match self.requested {
            None => self.programs.first().copied(),
            Some(number) => self.programs.iter().find(|p| p.number == number).copied(),
        };
        if !changed_transport && selected == self.selected {
            return;
        }
        for (stream, mut track) in self.streams.drain(..).zip(self.tracks.drain(..)) {
            track.abort(stream.pid, emit);
        }
        self.selected = selected;
        self.pmt = selected.map(|p| Psi::pmt(p.number, p.pmt_pid));
        self.pmt_counter.reset();
        self.pcr_counter.reset();
        self.pcr_pid = None;
        self.timeline = Timeline::default();
        emit(Event::Selection(selected));
    }

    fn apply(&mut self, table: Table, emit: &mut impl FnMut(Event<'_>)) {
        match table {
            Table::Pat {
                transport_stream_id,
                version,
                programs,
            } => {
                let changed = self
                    .transport_id
                    .replace(transport_stream_id)
                    .is_some_and(|id| id != transport_stream_id);
                self.programs = programs;
                emit(Event::Pat {
                    transport_stream_id,
                    version,
                    programs: &self.programs,
                });
                self.reselect(changed, emit);
            }
            Table::Pmt {
                program,
                version,
                pcr_pid,
                streams,
            } => {
                // A new version may only add a track or reorder the map.
                // Keep unmodified streams alive, including partial PES headers.
                let mut next = Vec::with_capacity(streams.len());
                for stream in &streams {
                    let track = self
                        .streams
                        .iter()
                        .position(|old| old.same_track(stream))
                        .map(|index| core::mem::take(&mut self.tracks[index]))
                        .unwrap_or_default();
                    next.push(track);
                }
                for (stream, track) in self.streams.iter().zip(&mut self.tracks) {
                    track.abort(stream.pid, emit);
                }
                if self.pcr_pid != pcr_pid {
                    self.pcr_counter.reset();
                    self.timeline.change_source();
                }
                self.pcr_pid = pcr_pid;
                self.streams = streams;
                self.tracks = next;
                emit(Event::Pmt {
                    program,
                    version,
                    pcr_pid,
                    streams: &self.streams,
                });
            }
        }
    }

    fn route(&self, pid: u16) -> Option<Route> {
        if pid == 0 {
            Some(Route::Pat)
        } else if self.selected.is_some_and(|p| p.pmt_pid == pid) {
            Some(Route::Pmt)
        } else if let Some(i) = self.streams.iter().position(|s| s.pid == pid) {
            Some(Route::Elementary(i))
        } else if self.pcr_pid == Some(pid) {
            Some(Route::Clock)
        } else {
            None
        }
    }

    fn counter(&mut self, route: Route) -> &mut Counter {
        match route {
            Route::Pat => &mut self.pat_counter,
            Route::Pmt => &mut self.pmt_counter,
            Route::Elementary(i) => &mut self.tracks[i].counter,
            Route::Clock => &mut self.pcr_counter,
        }
    }

    fn interrupt(&mut self, route: Route, emit: &mut impl FnMut(Event<'_>)) {
        match route {
            Route::Pat => self.pat.reset(),
            Route::Pmt => {
                if let Some(pmt) = &mut self.pmt {
                    pmt.reset();
                }
            }
            Route::Elementary(i) => self.tracks[i].abort(self.streams[i].pid, emit),
            Route::Clock => {}
        }
    }

    /// Consumes one framed packet. Only the PAT, selected PMT, PCR and
    /// elementary PIDs are inspected. On loss, only the affected PID's
    /// partial unit is discarded. Other streams can continue normally.
    #[inline]
    pub fn push(&mut self, packet: Packet<'_>, emit: impl FnMut(Event<'_>)) {
        self.push_packets(core::iter::once(packet), emit);
    }

    /// Consumes a block of framed packets in order, just like repeated
    /// calls to [`Self::push`]. Input remains borrowed only for this call.
    #[inline]
    pub fn push_packets<'a>(
        &mut self,
        packets: impl IntoIterator<Item = Packet<'a>>,
        mut emit: impl FnMut(Event<'_>),
    ) {
        let mut last = None;
        for packet in packets {
            self.push_in_run(packet, &mut last, &mut emit);
        }
        self.end_run(last);
    }

    /// Synchronizes and demultiplexes arbitrary input chunks. Keep the same
    /// synchronizer for the whole stream and call [`Self::finish_stream`] at EOF.
    /// For already framed packets use [`Self::push_packets`].
    pub fn feed(&mut self, sync: &mut Synchronizer, input: &[u8], mut emit: impl FnMut(Event<'_>)) {
        sync.feed_with(input, |state, bytes| {
            let mut last = None;
            let used = state.consume(bytes, false, &mut |event| match event {
                SyncEvent::Packet { packet, .. } => self.push_in_run(packet, &mut last, &mut emit),
                SyncEvent::Skipped { offset, len } => emit(Event::Skipped { offset, len }),
            });
            self.end_run(last);
            used
        });
    }

    /// Drains the final input frames from [`Self::feed`] before closing PES
    /// packets. Keep the selected program visible until reset.
    pub fn finish_stream(&mut self, sync: &mut Synchronizer, mut emit: impl FnMut(Event<'_>)) {
        sync.finish(|event| match event {
            SyncEvent::Packet { packet, .. } => self.push(packet, &mut emit),
            SyncEvent::Skipped { offset, len } => emit(Event::Skipped { offset, len }),
        });
        self.finish(emit);
    }

    // Within a run only the most recent packet can be retransmitted.
    // Keep that packet borrowed until the run stops, then save one copy.
    #[inline]
    fn end_run(&mut self, last: Option<Packet<'_>>) {
        if let Some(packet) = last {
            self.tracks[self.last_track]
                .counter
                .remember_payload(packet);
        }
    }

    #[inline]
    fn push_in_run<'a>(
        &mut self,
        packet: Packet<'a>,
        last: &mut Option<Packet<'a>>,
        emit: &mut impl FnMut(Event<'_>),
    ) {
        if !packet.transport_error_indicator()
            && !packet.payload_unit_start_indicator()
            && packet.transport_scrambling_control() == 0
            && packet.adaptation_field_control() == AdaptationFieldControl::PayloadOnly
            && self.follows_track(*last, packet)
        {
            let bytes = &packet.as_bytes()[4..];
            if self.tracks[self.last_track]
                .pes
                .consume_continuation(bytes.len())
            {
                *last = Some(packet);
                emit(Event::Data {
                    pid: packet.pid(),
                    bytes,
                });
                return;
            }
        }
        self.end_run(last.take());
        self.push_general(packet, emit);
    }

    #[inline]
    fn follows_track(&self, last: Option<Packet<'_>>, packet: Packet<'_>) -> bool {
        // The PMT cannot change within a run. At the start of a new run,
        // revalidate the cached index against the current map and counter.
        let previous = if let Some(prev) = last {
            if prev.pid() != packet.pid() {
                return false;
            }
            Some(prev.continuity_counter())
        } else {
            if self
                .streams
                .get(self.last_track)
                .is_none_or(|s| s.pid != packet.pid())
            {
                return false;
            }
            self.tracks[self.last_track].counter.last()
        };
        previous.is_some_and(|cc| (cc + 1) & 15 == packet.continuity_counter())
    }

    fn push_general(&mut self, packet: Packet<'_>, mut emit: impl FnMut(Event<'_>)) {
        let pid = packet.pid();
        let Some(route) = self.route(pid) else { return };
        let field = if packet.transport_error_indicator() {
            Err(Issue::TransportError)
        } else {
            packet.adaptation_field().map_err(Issue::Packet)
        };
        let field = match field {
            Ok(field) => field,
            Err(reason) => {
                emit(Event::Issue { pid, reason });
                self.interrupt(route, &mut emit);
                self.counter(route).reset();
                return;
            }
        };

        let payload = packet.payload_after(field.as_ref());
        let discontinuity = field.is_some_and(|f| f.discontinuity_indicator());
        let pcr = field.and_then(|f| f.pcr());
        let status = self
            .counter(route)
            .check(packet, payload.is_some(), pcr.is_some());
        match status {
            Status::Duplicate => emit(Event::Duplicate { pid }),
            Status::ExcessDuplicate => {
                emit(Event::Issue {
                    pid,
                    reason: Issue::ExcessDuplicate,
                });
                return;
            }
            Status::Gap { expected, received } => {
                if !discontinuity {
                    emit(Event::Issue {
                        pid,
                        reason: Issue::Continuity { expected, received },
                    });
                }
                self.interrupt(route, &mut emit);
            }
            Status::Accept => {}
        }
        // §2.4.3.5 permits announcing a new clock before its first PCR.
        // A continuous counter still carries a usable payload continuation.
        if discontinuity && status != Status::Duplicate {
            if self.pcr_pid == Some(pid) {
                self.timeline.announce_jump();
            } else if self.pcr_pid.is_none() && matches!(route, Route::Elementary(_)) {
                self.timeline = Timeline::default();
            }
            emit(Event::Discontinuity { pid });
        }
        // Adaptation-only packets and retransmissions may carry a new PCR.
        if self.pcr_pid == Some(pid)
            && let Some(raw) = pcr
        {
            emit(Event::Pcr {
                pid,
                raw,
                ticks_27mhz: self.timeline.clock(raw),
            });
        }
        let Some(bytes) = payload else { return };
        if status == Status::Duplicate {
            return;
        }
        if packet.transport_scrambling_control() != 0 {
            emit(Event::Issue {
                pid,
                reason: Issue::Scrambled(packet.transport_scrambling_control()),
            });
            self.interrupt(route, &mut emit);
            return;
        }

        let start = packet.payload_unit_start_indicator();
        match route {
            Route::Pat | Route::Pmt => {
                let psi = if matches!(route, Route::Pat) {
                    &mut self.pat
                } else if let Some(pmt) = &mut self.pmt {
                    pmt
                } else {
                    return;
                };
                // One TS payload may finish one section and contain several
                // new ones. Queue only completed updates and errors, never PES.
                let mut updates = Vec::new();
                psi.push(start, bytes, |update| updates.push(update));
                for update in updates {
                    match update {
                        Ok(table) => self.apply(table, &mut emit),
                        Err(error) => emit(Event::Issue {
                            pid,
                            reason: Issue::Psi(error),
                        }),
                    }
                }
            }
            Route::Elementary(i) => {
                self.last_track = i;
                if self.streams[i].is_pes() {
                    self.tracks[i].process(
                        &self.streams[i],
                        Some((start, bytes)),
                        &mut self.timeline,
                        &mut emit,
                    );
                } else {
                    emit(Event::SectionPayload { pid, start, bytes });
                }
            }
            Route::Clock => {}
        }
    }

    /// Drains pending PES packets, reports incomplete tables and retains
    /// the final map for inspection. Reset before the next input.
    pub fn finish(&mut self, mut emit: impl FnMut(Event<'_>)) {
        if let Err(error) = self.pat.finish() {
            emit(Event::Issue {
                pid: 0,
                reason: Issue::Psi(error),
            });
        }
        if let (Some(pmt), Some(selected)) = (&mut self.pmt, self.selected)
            && let Err(error) = pmt.finish()
        {
            emit(Event::Issue {
                pid: selected.pmt_pid,
                reason: Issue::Psi(error),
            });
        }
        for (stream, track) in self.streams.iter().zip(&mut self.tracks) {
            track.process(stream, None, &mut self.timeline, &mut emit);
        }
    }

    /// Another reader of the same stream that continues elsewhere, near this
    /// time in ticks of 90 kHz. It knows the tables that are valid here.
    pub fn branch(&self, ticks: i64) -> Self {
        Self {
            transport_id: self.transport_id,
            programs: self.programs.clone(),
            requested: self.requested,
            selected: self.selected,
            pmt: self.selected.map(|p| Psi::pmt(p.number, p.pmt_pid)),
            pcr_pid: self.pcr_pid,
            timeline: Timeline::near(ticks),
            streams: self.streams.clone(),
            tracks: self.streams.iter().map(|_| Track::default()).collect(),
            ..Self::new()
        }
    }

    /// Discards all data and tables without events, preserving the requested
    /// program number. Also reset the synchronizer when seeking.
    pub fn reset(&mut self) {
        *self = Self {
            requested: self.requested,
            ..Self::new()
        };
    }
}

// Adapted from mpeg2 0.1.0, src/ts/pes.rs (MIT). See LICENSE-mpeg2.
//! Incremental MPEG-2 packetized elementary streams (ITU-T H.222.0, §§2.4.3.6–7).
//!
//! Give each PID its own [`PesAssembler`]. The caller checks transport
//! continuity and removes the transport header and adaptation field. Length
//! zero is interpreted as unbounded. The caller can use the PMT to check
//! whether the associated elementary stream is video as required by §2.4.3.7.

use core::fmt;

/// PES metadata. Timestamps are raw 33-bit values before rollover correction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PesHeader {
    /// Stream identifier following the start code prefix.
    pub stream_id: u8,
    /// Exact payload length in bytes, or `None` for an unbounded PES packet.
    pub payload_len: Option<u16>,
    /// Signalled presentation timestamp in 90 kHz ticks.
    pub pts: Option<u64>,
    /// Explicit decoding timestamp in 90 kHz ticks. No DTS is inferred from PTS.
    pub dts: Option<u64>,
    /// Whether the PES data alignment indicator is set.
    pub data_alignment_indicator: bool,
}

/// An event for one PES packet. An error aborts the current packet.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PesEvent<'a> {
    /// Complete header, before the first payload byte.
    Start(PesHeader),
    /// Nonempty fragment borrowed directly from the current input.
    Data(&'a [u8]),
    /// Complete bounded packet, or the end of an unbounded one.
    End,
    /// Discard this packet, including already emitted fragments.
    Error(PesError),
}

/// PES framing errors. Parsing resumes at the next payload unit start.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PesError {
    /// Missing start code prefix or invalid stream identifier.
    InvalidStart,
    /// The packet length is inconsistent with its header or stream type.
    InvalidLength,
    /// The MPEG-2 prefix, optional fields or their lengths are invalid.
    InvalidHeader,
    /// Invalid PTS/DTS flag, prefix or marker bit.
    InvalidTimestamp,
    /// The two PES scrambling bits are nonzero.
    Scrambled(u8),
    /// The packet ended before all header or declared payload bytes arrived.
    Truncated,
}

impl fmt::Display for PesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidStart => "invalid PES start code",
            Self::InvalidLength => "invalid PES length for header or stream type",
            Self::InvalidHeader => "invalid MPEG-2 PES header",
            Self::InvalidTimestamp => "invalid PES timestamp",
            Self::Scrambled(_) => "scrambled PES payload",
            Self::Truncated => "truncated PES packet",
        })
    }
}

impl core::error::Error for PesError {}

#[derive(Clone, Copy)]
enum State {
    Idle,
    Header { used: usize, needed: usize },
    Data(Option<u16>),
}

/// A single PID's PES packet state. Only the header (at most 264 bytes)
/// is buffered. The packet body may span any number of transport packets.
pub struct PesAssembler {
    header: [u8; 9 + u8::MAX as usize],
    state: State,
}

impl Default for PesAssembler {
    fn default() -> Self {
        Self::new()
    }
}

impl PesAssembler {
    /// Waits for the first payload unit start.
    pub const fn new() -> Self {
        Self {
            header: [0; 264],
            state: State::Idle,
        }
    }

    /// Whether a partial header or an unfinished payload is pending.
    pub fn is_active(&self) -> bool {
        !matches!(self.state, State::Idle)
    }

    /// Discards an in-flight packet without emitting events, e.g. after loss.
    pub fn reset(&mut self) {
        self.state = State::Idle;
    }

    /// Ends an unbounded packet or reports a truncated one, then goes idle.
    /// Calling this again while idle has no effect.
    pub fn finish(&mut self, mut emit: impl FnMut(PesEvent<'static>)) {
        if let Some(event) = self.close() {
            emit(event);
        }
    }

    fn close(&mut self) -> Option<PesEvent<'static>> {
        match core::mem::replace(&mut self.state, State::Idle) {
            State::Idle => None,
            State::Data(None) => Some(PesEvent::End),
            _ => Some(PesEvent::Error(PesError::Truncated)),
        }
    }

    // A nonempty continuation strictly inside the current body cannot
    // complete the PES or change timestamps. Leave the final fragment,
    // a split header and every new start to the normal state machine.
    #[inline(always)]
    pub(super) fn consume_continuation(&mut self, n: usize) -> bool {
        match &mut self.state {
            State::Data(Some(left)) if n < usize::from(*left) => {
                *left -= n as u16;
                true
            }
            State::Data(None) => true,
            _ => false,
        }
    }

    pub(super) fn push_for_stream<'a>(
        &mut self,
        start: bool,
        mut bytes: &'a [u8],
        allow_unbounded: bool,
        mut emit: impl FnMut(PesEvent<'a>),
    ) {
        if start {
            if let Some(event) = self.close() {
                emit(event);
            }
            self.state = State::Header { used: 0, needed: 6 };
        }

        // Each pass either extends the header target (6, 9, then 9 + N),
        // switches to payload, or returns to the caller.
        loop {
            match self.state {
                State::Idle => return,
                State::Header { used, needed } => {
                    let n = bytes.len().min(needed - used);
                    self.header[used..used + n].copy_from_slice(&bytes[..n]);
                    bytes = &bytes[n..];
                    if used + n < needed {
                        self.state = State::Header {
                            used: used + n,
                            needed,
                        };
                        return;
                    }
                    match parse(&self.header[..needed], allow_unbounded) {
                        Ok(Progress::More(target)) => {
                            self.state = State::Header {
                                used: needed,
                                needed: target,
                            };
                        }
                        Ok(Progress::Ready(header)) => {
                            self.state = State::Data(header.payload_len);
                            emit(PesEvent::Start(header));
                        }
                        Err(error) => {
                            self.reset();
                            emit(PesEvent::Error(error));
                            return;
                        }
                    }
                }
                State::Data(remaining) => {
                    let n =
                        remaining.map_or(bytes.len(), |left| bytes.len().min(usize::from(left)));
                    if n > 0 {
                        emit(PesEvent::Data(&bytes[..n]));
                    }
                    if let Some(left) = remaining {
                        // n is bounded above by the 16-bit remaining count here.
                        let left = left - n as u16;
                        if left == 0 {
                            self.reset();
                            emit(PesEvent::End);
                        } else {
                            self.state = State::Data(Some(left));
                        }
                    }
                    return;
                }
            }
        }
    }
}

enum Progress {
    More(usize),
    Ready(PesHeader),
}

/// Raw decoding time, or that of presentation without one, if a header is at
/// the start of this payload.
pub fn time(payload: &[u8]) -> Option<u64> {
    if payload.len() < 9 {
        return None;
    }
    match parse(payload, true) {
        Ok(Progress::Ready(header)) => header.dts.or(header.pts),
        _ => None,
    }
}

// Only called with a complete prefix, fixed header or extended header.
// H.222.0 §2.4.3.6, PES_packet() and the stream_id assignments in §2.4.3.7.
fn parse(bytes: &[u8], allow_unbounded: bool) -> Result<Progress, PesError> {
    let stream_id = bytes[3];
    if bytes[..3] != [0, 0, 1] || stream_id < 0xbc {
        return Err(PesError::InvalidStart);
    }
    let length = u16::from_be_bytes([bytes[4], bytes[5]]);
    // H.222.0 §2.4.3.7 permits zero length for video carried in TS.
    // Private stream IDs can require additional information from the PMT.
    if length == 0 && (!allow_unbounded || matches!(stream_id, 0xc0..=0xdf)) {
        return Err(PesError::InvalidLength);
    }
    let mut header = PesHeader {
        stream_id,
        payload_len: (length != 0).then_some(length),
        pts: None,
        dts: None,
        data_alignment_indicator: false,
    };
    if matches!(stream_id, 0xbc | 0xbe | 0xbf | 0xf0..=0xf2 | 0xf8 | 0xff) {
        return Ok(Progress::Ready(header));
    }
    if matches!(length, 1 | 2) {
        return Err(PesError::InvalidLength);
    }
    if bytes.len() < 9 {
        return Ok(Progress::More(9));
    }
    if bytes[6] >> 6 != 2 {
        return Err(PesError::InvalidHeader);
    }
    let scrambling = (bytes[6] >> 4) & 3;
    if scrambling != 0 {
        return Err(PesError::Scrambled(scrambling));
    }
    let extra = bytes[8];
    if length != 0 {
        header.payload_len = Some(
            length
                .checked_sub(3 + u16::from(extra))
                .ok_or(PesError::InvalidLength)?,
        );
    }
    if bytes.len() < 9 + usize::from(extra) {
        return Ok(Progress::More(9 + usize::from(extra)));
    }
    header.data_alignment_indicator = bytes[6] & 4 != 0;
    let flags = bytes[7];
    let mut rest = &bytes[9..];
    match flags >> 6 {
        0 => {}
        2 => header.pts = Some(timestamp(&mut rest, 2)?),
        3 => {
            header.pts = Some(timestamp(&mut rest, 3)?);
            header.dts = Some(timestamp(&mut rest, 1)?);
        }
        _ => return Err(PesError::InvalidTimestamp),
    }
    check_options(flags, rest)?;
    Ok(Progress::Ready(header))
}

fn timestamp(rest: &mut &[u8], prefix: u8) -> Result<u64, PesError> {
    let (&[a, b, c, d, e], tail) = rest
        .split_first_chunk::<5>()
        .ok_or(PesError::InvalidTimestamp)?;
    if a >> 4 != prefix || a & c & e & 1 == 0 {
        return Err(PesError::InvalidTimestamp);
    }
    *rest = tail;
    Ok((u64::from((a >> 1) & 7) << 30)
        | (u64::from(u16::from_be_bytes([b, c]) >> 1) << 15)
        | u64::from(u16::from_be_bytes([d, e]) >> 1))
}

// Check that optional fields fit before exposing payload. Their contents and
// any trailing header stuffing are otherwise opaque to the assembler.
fn check_options(flags: u8, mut rest: &[u8]) -> Result<(), PesError> {
    let mut skip = |n: usize| rest.split_off(..n).ok_or(PesError::InvalidHeader);
    for (flag, size) in [(0x20, 6), (0x10, 3), (0x08, 1), (0x04, 1), (0x02, 2)] {
        if flags & flag != 0 {
            skip(size)?;
        }
    }
    if flags & 1 != 0 {
        let options = skip(1)?[0];
        if options & 0x80 != 0 {
            skip(16)?;
        }
        if options & 0x40 != 0 {
            let len = skip(1)?[0];
            skip(usize::from(len))?;
        }
        if options & 0x20 != 0 {
            skip(2)?;
        }
        if options & 0x10 != 0 {
            skip(2)?;
        }
        if options & 1 != 0 {
            let len = skip(1)?[0] & 0x7f;
            skip(usize::from(len))?;
        }
    }
    Ok(())
}

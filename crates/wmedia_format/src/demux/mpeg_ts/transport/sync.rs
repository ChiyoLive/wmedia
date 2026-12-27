// Adapted from mpeg2 0.1.0, src/ts/sync.rs (MIT). See LICENSE-mpeg2.
use super::Packet;

/// Framing around a 188-byte transport packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameFormat {
    /// Plain MPEG-2 transport stream.
    Ts188,
    /// Four-byte timestamp before each transport packet.
    M2ts192,
    /// Sixteen parity bytes after each transport packet.
    Ts204,
}

impl FrameFormat {
    /// Total number of bytes consumed by one frame.
    pub const fn frame_len(self) -> usize {
        match self {
            Self::Ts188 => 188,
            Self::M2ts192 => 192,
            Self::Ts204 => 204,
        }
    }

    /// Byte offset of the sync byte from the start of the frame.
    pub const fn sync_offset(self) -> usize {
        match self {
            Self::M2ts192 => 4,
            _ => 0,
        }
    }
}

const FORMATS: [FrameFormat; 3] = [FrameFormat::Ts188, FrameFormat::M2ts192, FrameFormat::Ts204];
// Three headers at the widest spacing, plus one frame to recover a lost
// boundary without consuming the start of the following packet.
const PROBE: usize = 2 * 204 + 4;
const CAPACITY: usize = 204 + PROBE;

/// One part of the original stream, in input order.
#[derive(Debug, Clone, Copy)]
pub enum SyncEvent<'a> {
    /// Complete frame. The packet view strips the prefix and parity.
    Packet {
        /// Borrowed for the duration of the callback.
        packet: Packet<'a>,
    },
    /// Contiguous unrecognized bytes, reported before the next packet or at EOF.
    Skipped {
        /// Absolute offset of the first skipped byte.
        offset: u64,
        /// Number of skipped bytes, including incomplete trailing frames.
        len: u64,
    },
}

/// Finds complete transport packets across arbitrary input boundaries.
///
/// Acquisition looks for three plausible TS headers at a constant stride.
/// Two suffice to resume the last known format after a gap.
/// While synchronized, the next sync byte confirms the current boundary.
/// An isolated byte loss can thus be detected before consuming the following
/// frame. This does not detect all corruption or validate payloads and parity.
///
/// Call [`finish`](Self::finish) at end of input to drain the final frames.
/// For an isolated 188-, 192- or 204-byte frame, prefer [`Packet::parse`].
pub struct Synchronizer {
    state: State,
    buffer: [u8; CAPACITY],
    buffered: usize,
}

#[derive(Default)]
pub(super) struct State {
    fixed: Option<FrameFormat>,
    locked: Option<FrameFormat>,
    previous: Option<FrameFormat>,
    offset: u64,
    skipped: u64,
}

impl Default for Synchronizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Synchronizer {
    /// Detects the frame format on initial acquisition and after lost sync.
    pub fn new() -> Self {
        Self {
            state: State::default(),
            buffer: [0; CAPACITY],
            buffered: 0,
        }
    }

    // Each call can borrow packets from one contiguous slice until it returns.
    // The next slice may reuse the internal boundary buffer.
    pub(super) fn feed_with(
        &mut self,
        mut input: &[u8],
        mut consume: impl FnMut(&mut State, &[u8]) -> usize,
    ) {
        while self.buffered != 0 && !input.is_empty() {
            // Once locked, copy only through the next sync byte. If that
            // wasn't enough to confirm the boundary, allow a full probe.
            let target = self
                .state
                .locked
                .map_or(CAPACITY, |f| f.frame_len() + f.sync_offset() + 1);
            let limit = if self.buffered < target {
                target
            } else {
                CAPACITY
            };
            let count = input.len().min(limit - self.buffered);
            let end = self.buffered + count;
            self.buffer[self.buffered..end].copy_from_slice(&input[..count]);
            let used = consume(&mut self.state, &self.buffer[..end]);
            if used >= self.buffered {
                // Any unused lookahead is still present in the caller's slice.
                input = &input[used - self.buffered..];
                self.buffered = 0;
                break;
            }
            if used != 0 {
                self.buffer.copy_within(used..end, 0);
            }
            self.buffered = end - used;
            input = &input[count..];
        }
        if !input.is_empty() {
            let used = consume(&mut self.state, input);
            let tail = &input[used..];
            self.buffer[..tail.len()].copy_from_slice(tail);
            self.buffered = tail.len();
        }
    }

    /// Drains the last packets and reports discarded bytes, then resets.
    ///
    /// At EOF two matching headers can establish sync. In automatic mode
    /// a single plausible frame must end exactly at EOF. Ambiguous inputs
    /// can match several layouts. Specifying the format removes that choice.
    pub fn finish(&mut self, mut emit: impl FnMut(SyncEvent<'_>)) {
        self.state
            .consume(&self.buffer[..self.buffered], true, &mut emit);
        self.state.report_skip(&mut emit);
        self.reset();
    }

    /// Forgets pending input and restarts offsets at zero, keeping the mode.
    pub fn reset(&mut self) {
        self.buffered = 0;
        self.state = State {
            fixed: self.state.fixed,
            ..State::default()
        };
    }
}

impl State {
    fn acquire(&self, bytes: &[u8], starts: usize) -> Option<(usize, FrameFormat)> {
        let found = search(bytes, starts, self.fixed, 3);
        // A short run of the last known format may precede the next
        // confirmed run. Only compare starts with full lookahead so that
        // splitting the input cannot alter the chosen position.
        if let Some(previous) = self.previous {
            let earlier = found.map_or(starts, |(pos, _)| pos);
            return search(bytes, earlier, Some(previous), 2).or(found);
        }
        found
    }

    fn skip(&mut self, count: usize) {
        self.skipped = self.skipped.saturating_add(count as u64);
        self.offset = self.offset.saturating_add(count as u64);
    }

    fn report_skip<'a>(&mut self, emit: &mut impl FnMut(SyncEvent<'a>)) {
        if self.skipped != 0 {
            emit(SyncEvent::Skipped {
                offset: self.offset - self.skipped,
                len: self.skipped,
            });
            self.skipped = 0;
        }
    }

    // Consume every unambiguous prefix. A full buffer always makes progress.
    pub(super) fn consume<'a>(
        &mut self,
        mut bytes: &'a [u8],
        eof: bool,
        emit: &mut impl FnMut(SyncEvent<'a>),
    ) -> usize {
        let start = bytes.len();
        while !bytes.is_empty() {
            let Some(format) = self.locked else {
                // Commit only decisions for which every possible stride has
                // enough lookahead. EOF can relax this on the remaining suffix.
                let starts = bytes.len().saturating_sub(PROBE - 1);
                if let Some((pos, format)) = self.acquire(bytes, starts) {
                    self.skip(pos);
                    bytes = &bytes[pos..];
                    self.locked = Some(format);
                    continue;
                }
                self.skip(starts);
                bytes = &bytes[starts..];
                if !eof {
                    break;
                }
                if let Some((pos, format)) = tail_format(bytes, self.fixed) {
                    self.skip(pos);
                    bytes = &bytes[pos..];
                    self.locked = Some(format);
                    continue;
                }
                self.skip(bytes.len());
                return start;
            };

            let size = format.frame_len();
            let sync = format.sync_offset();
            if bytes.len() < size {
                if eof {
                    self.skip(bytes.len());
                    return start;
                }
                break;
            }
            let Ok(mut packet) = Packet::parse(&bytes[..size]) else {
                self.locked = None;
                continue;
            };

            match bytes.get(size + sync) {
                None if !eof => break,
                Some(0x47) | None => {}
                _ => {
                    // A missing byte inside this frame could place the next
                    // sync *before* the predicted boundary. Keep it until we
                    // can distinguish that from a damaged next sync byte.
                    if !eof && bytes.len() < size + PROBE {
                        break;
                    }
                    let overlap = search(bytes, size, self.fixed, 3).or_else(|| {
                        if !eof {
                            return None;
                        }
                        // A deletion in the penultimate frame can leave only
                        // one good frame. Its end and our known stride give
                        // us a second boundary even without another header.
                        let last = bytes.len() - size;
                        if last < size && plausible(bytes, last + sync) {
                            return Some((last, format));
                        }
                        search(bytes, size, self.fixed, 2)
                    });
                    // The last M2TS packet before a plain TS stream also
                    // matches a 188-byte packet four bytes into this frame.
                    // Preserve its prefix when both boundaries agree.
                    if let Some((pos, recovered)) = overlap
                        && !(pos + recovered.sync_offset() == sync
                            && pos + recovered.frame_len() == size)
                    {
                        self.skip(pos);
                        bytes = &bytes[pos..];
                        self.locked = Some(recovered);
                        continue;
                    }
                    self.locked = None;
                }
            }

            self.report_skip(emit);
            self.previous = Some(format);
            // Keep the stride for a run of confirmed boundaries. Leave the
            // first uncertain frame untouched for recovery or EOF handling.
            loop {
                emit(SyncEvent::Packet { packet });
                self.offset = self.offset.saturating_add(size as u64);
                bytes = &bytes[size..];
                if self.locked.is_none() || bytes.get(size + sync) != Some(&0x47) {
                    break;
                }
                let Ok(next) = Packet::parse(&bytes[..size]) else {
                    break;
                };
                packet = next;
            }
        }
        start - bytes.len()
    }
}

// H.222.0 §2.4.3.3 reserves adaptation_field_control = 00. This cheap
// plausibility check is only used for acquisition, never to hide errors in
// packets once the framing is known.
fn plausible(bytes: &[u8], pos: usize) -> bool {
    bytes.get(pos) == Some(&0x47) && bytes.get(pos + 3).is_some_and(|b| b & 0x30 != 0)
}

fn search(
    bytes: &[u8],
    starts: usize,
    fixed: Option<FrameFormat>,
    headers: usize,
) -> Option<(usize, FrameFormat)> {
    let formats = fixed
        .as_ref()
        .map_or(FORMATS.as_slice(), core::slice::from_ref);
    for pos in 0..starts {
        if bytes[pos] != 0x47 && bytes.get(pos + 4) != Some(&0x47) {
            continue;
        }
        for &format in formats {
            let size = format.frame_len();
            if pos + size > bytes.len() {
                continue;
            }
            if headers == 1 && fixed.is_none() && pos + size != bytes.len() {
                continue;
            }
            let sync = pos + format.sync_offset();
            if (0..headers).all(|n| plausible(bytes, sync + n * size)) {
                return Some((pos, format));
            }
        }
    }
    None
}

/// Position and size of the first of several packets, or of one at the end.
/// The position is that of the frame, whose size tells the format.
pub fn find_packet(bytes: &[u8]) -> Option<(usize, usize)> {
    let format = |(at, format): (usize, FrameFormat)| (at, format.frame_len());
    // Mostly the next one is right here.
    let near = search(bytes, bytes.len().min(1), None, 3);
    let found = near.or_else(|| search(bytes, bytes.len().saturating_sub(PROBE - 1), None, 3));
    found.or_else(|| tail_format(bytes, None)).map(format)
}

fn tail_format(bytes: &[u8], fixed: Option<FrameFormat>) -> Option<(usize, FrameFormat)> {
    let starts = bytes.len().saturating_sub(187);
    [3, 2, 1]
        .into_iter()
        .find_map(|count| search(bytes, starts, fixed, count))
}

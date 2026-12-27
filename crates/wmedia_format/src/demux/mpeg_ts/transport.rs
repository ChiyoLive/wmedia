// Adapted from mpeg2 0.1.0, src/ts.rs (MIT). See LICENSE-mpeg2.
//! Transport packets, PES and program selection (ITU-T H.222.0 §§2.4.3–2.4.4).

use core::fmt;

pub mod demux;
mod fields;
pub mod pes;
mod sync;
pub use fields::*;
pub use sync::{SyncEvent, Synchronizer, find_packet};

/// A 188-byte transport packet borrowed from a single input frame.
///
/// The frame length selects the layout. M2TS adds a four-byte prefix,
/// and a 204-byte frame adds 16 parity bytes. Neither is part of the view.
#[derive(Clone, Copy)]
pub struct Packet<'a>(&'a [u8; 188]);

impl fmt::Debug for Packet<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Packet")
            .field("pid", &self.pid())
            .finish_non_exhaustive()
    }
}

impl<'a> Packet<'a> {
    /// Reads one complete TS, M2TS or 204-byte frame without copying.
    ///
    /// Checks the frame size and sync byte only. Payload, adaptation field
    /// and parity are not validated. Pass exactly one frame, never a partial
    /// read from a file or socket.
    ///
    /// # Errors
    ///
    /// Returns [`FrameError`] for an unsupported size or a misplaced sync byte.
    #[inline]
    pub fn parse(frame: &'a [u8]) -> Result<Self, FrameError> {
        let bytes = match frame.len() {
            188 | 204 => frame.first_chunk::<188>(),
            192 => frame.last_chunk::<188>(),
            _ => None,
        }
        .ok_or(FrameError::Size(frame.len()))?;
        match bytes[0] {
            0x47 => Ok(Self(bytes)),
            byte => Err(FrameError::SyncByte(byte)),
        }
    }

    /// The 13-bit packet identifier (PID).
    #[inline]
    pub fn pid(&self) -> u16 {
        // H.222.0, section 2.4.3: three flags precede the 13-bit PID.
        u16::from_be_bytes([self.0[1], self.0[2]]) & 0x1fff
    }

    /// The 188 bytes starting at the TS sync byte, including the header.
    #[inline]
    pub fn as_bytes(&self) -> &'a [u8] {
        self.0
    }
}

/// A framing error detected before reading a transport packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// Input length in bytes, other than 188, 192 or 204.
    Size(usize),
    /// Value at the expected sync byte position, other than 0x47.
    SyncByte(u8),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Size(n) => write!(f, "expected a 188, 192 or 204 byte frame, got {n} bytes"),
            Self::SyncByte(b) => write!(f, "expected TS sync byte 0x47, got {b:#04x}"),
        }
    }
}

impl core::error::Error for FrameError {}

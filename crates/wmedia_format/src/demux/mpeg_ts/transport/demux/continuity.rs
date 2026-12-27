// Adapted from mpeg2 0.1.0, src/ts/demux/continuity.rs (MIT). See LICENSE-mpeg2.
//! Per-PID continuity checks from H.222.0 §2.4.3.3.

use super::super::Packet;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Status {
    Accept,
    Duplicate,
    ExcessDuplicate,
    Gap { expected: u8, received: u8 },
}

/// Keep exactly one payload packet to avoid mistaking a counter collision
/// for a retransmission. No hashing or allocation in the packet path.
pub(super) struct Counter {
    last: Option<u8>,
    packet: [u8; 188],
    can_repeat: bool,
    repeated: bool,
}

impl Default for Counter {
    fn default() -> Self {
        Self {
            last: None,
            packet: [0; 188],
            can_repeat: false,
            repeated: false,
        }
    }
}

impl Counter {
    pub(super) fn reset(&mut self) {
        self.last = None;
        self.can_repeat = false;
    }

    #[inline]
    pub(super) fn last(&self) -> Option<u8> {
        self.last
    }

    #[inline]
    pub(super) fn remember_payload(&mut self, packet: Packet<'_>) {
        self.last = Some(packet.continuity_counter());
        self.can_repeat = true;
        self.repeated = false;
        self.packet.copy_from_slice(packet.as_bytes());
    }

    #[inline]
    pub(super) fn check(&mut self, packet: Packet<'_>, payload: bool, pcr: bool) -> Status {
        let cc = packet.continuity_counter();
        let data = packet.as_bytes();
        // An identical retransmission is allowed once. Its PCR may have
        // been restamped, but all bytes outside the six PCR bytes must match.
        if self.last == Some(cc) && payload && self.can_repeat {
            let same = if pcr {
                self.packet[..6] == data[..6] && self.packet[12..] == data[12..]
            } else {
                self.packet == data
            };
            if same {
                return if core::mem::replace(&mut self.repeated, true) {
                    Status::ExcessDuplicate
                } else {
                    Status::Duplicate
                };
            }
        }
        let previous = self.last;
        if payload {
            self.remember_payload(packet);
        } else {
            self.last = Some(cc);
            self.can_repeat = false;
        }
        if let Some(last) = previous {
            let expected = (last + u8::from(payload)) & 15;
            if expected != cc {
                return Status::Gap {
                    expected,
                    received: cc,
                };
            }
        }
        Status::Accept
    }
}

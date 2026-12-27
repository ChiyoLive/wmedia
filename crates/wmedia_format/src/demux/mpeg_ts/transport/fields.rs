// Adapted from mpeg2 0.1.0, src/ts/fields.rs (MIT). See LICENSE-mpeg2.
//! TS header and adaptation syntax from ITU-T H.222.0, sections 2.4.3.2–2.4.3.5.

use super::Packet;
use core::fmt;

/// The two header bits that select the packet layout (H.222.0, Table 2-5).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdaptationFieldControl {
    /// `00`. The layout is reserved. Decoders must discard this packet.
    Reserved,
    /// `01`. All 184 bytes after the header are payload.
    PayloadOnly,
    /// `10`. The adaptation field fills the rest of the packet.
    AdaptationOnly,
    /// `11`. At least one byte of payload follows the adaptation field.
    AdaptationAndPayload,
}

impl<'a> Packet<'a> {
    /// Whether the sender indicated an uncorrectable error in this packet.
    pub fn transport_error_indicator(&self) -> bool {
        self.0[1] & 0x80 != 0
    }

    /// Whether a payload unit starts in this packet. For PSI, the first
    /// payload byte then gives the offset to the new section (pointer field).
    pub fn payload_unit_start_indicator(&self) -> bool {
        self.0[1] & 0x40 != 0
    }

    /// The two scrambling bits. Zero means clear payload, other values
    /// are user-defined (H.222.0, Table 2-4).
    pub fn transport_scrambling_control(&self) -> u8 {
        self.0[3] >> 6
    }

    /// The layout signalled by the header, even if the body is malformed.
    pub fn adaptation_field_control(&self) -> AdaptationFieldControl {
        match (self.0[3] >> 4) & 3 {
            0 => AdaptationFieldControl::Reserved,
            1 => AdaptationFieldControl::PayloadOnly,
            2 => AdaptationFieldControl::AdaptationOnly,
            _ => AdaptationFieldControl::AdaptationAndPayload,
        }
    }

    /// The four-bit continuity counter. Tracking continuity requires per-PID state.
    pub fn continuity_counter(&self) -> u8 {
        self.0[3] & 0x0f
    }

    /// Borrows the adaptation field, or returns `None` for payload-only packets.
    /// A length of zero yields a present field with no flags or optional data.
    ///
    /// The length rules follow H.222.0, section 2.4.3.5. Reserved clock bits,
    /// stuffing values and the contents of extension descriptors are ignored.
    ///
    /// # Errors
    ///
    /// Returns [`FieldError`] for reserved layout, inconsistent lengths,
    /// truncated optional fields or an out-of-range clock extension.
    #[inline]
    pub fn adaptation_field(&self) -> Result<Option<AdaptationField<'a>>, FieldError> {
        use AdaptationFieldControl::*;
        let length = self.0[4];
        match self.adaptation_field_control() {
            Reserved => Err(FieldError::ReservedControl),
            PayloadOnly => Ok(None),
            AdaptationOnly if length != 183 => Err(FieldError::InvalidAdaptationLength(length)),
            AdaptationAndPayload if length > 182 => {
                Err(FieldError::InvalidAdaptationLength(length))
            }
            _ => AdaptationField::parse(&self.0[5..5 + usize::from(length)]).map(Some),
        }
    }

    // Let the demuxer read PCR and payload without parsing the field twice.
    #[inline]
    pub(super) fn payload_after(&self, field: Option<&AdaptationField<'a>>) -> Option<&'a [u8]> {
        let start = match field {
            Some(field) => 5 + field.as_bytes().len(),
            None => 4,
        };
        (start < 188).then_some(&self.0[start..])
    }
}

/// A program clock reference (PCR or OPCR) before wraparound correction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockReference {
    base: u64,
    extension: u16,
}

impl ClockReference {
    fn read(input: &mut &[u8], truncated: FieldError) -> Result<Self, FieldError> {
        let (&[a, b, c, d, e, f], tail) = input.split_first_chunk::<6>().ok_or(truncated)?;
        *input = tail;
        // H.222.0, Table 2-6: 33 base bits, six reserved bits and nine extension bits.
        let base = (u64::from(u32::from_be_bytes([a, b, c, d])) << 1) | u64::from(e >> 7);
        let extension = u16::from_be_bytes([e & 1, f]);
        if extension >= 300 {
            return Err(FieldError::InvalidClockExtension(extension));
        }
        Ok(Self { base, extension })
    }

    /// The 33-bit base in 90 kHz ticks.
    pub fn base(&self) -> u64 {
        self.base
    }

    /// Additional 27 MHz ticks within the current base tick, from 0 to 299.
    pub fn extension(&self) -> u16 {
        self.extension
    }
}

/// The checked fields of a transport packet's adaptation field (H.222.0, Table 2-6).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdaptationField<'a> {
    bytes: &'a [u8],
    pcr: Option<ClockReference>,
}

impl<'a> AdaptationField<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self, FieldError> {
        // Only consume from the declared field, never from the following payload.
        let mut rest = bytes;
        let flags = rest.split_off_first().copied().unwrap_or(0);
        let pcr = (flags & 0x10 != 0)
            .then(|| ClockReference::read(&mut rest, FieldError::TruncatedPcr))
            .transpose()?;
        if flags & 0x08 != 0 {
            ClockReference::read(&mut rest, FieldError::TruncatedOpcr)?;
        }
        if flags & 0x04 != 0 {
            rest.split_off_first()
                .ok_or(FieldError::TruncatedSpliceCountdown)?;
        }
        if flags & 0x02 != 0 {
            read_sized(&mut rest).ok_or(FieldError::TruncatedPrivateData)?;
        }
        if flags & 0x01 != 0 {
            let ext = read_sized(&mut rest).ok_or(FieldError::TruncatedExtension)?;
            AdaptationExtension::parse(ext)?;
        }
        Ok(Self { bytes, pcr })
    }

    /// The bytes after `adaptation_field_length`, including stuffing.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }

    fn flags(&self) -> u8 {
        self.bytes.first().copied().unwrap_or(0)
    }

    /// Signals a continuity counter or system clock discontinuity.
    pub fn discontinuity_indicator(&self) -> bool {
        self.flags() & 0x80 != 0
    }

    /// The program clock reference for this packet, if signalled.
    pub fn pcr(&self) -> Option<ClockReference> {
        self.pcr
    }
}

/// A checked view of the extension in H.222.0, Table 2-6.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdaptationExtension<'a>(&'a [u8]);

impl<'a> AdaptationExtension<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self, FieldError> {
        let ext = Self(bytes);
        if bytes.is_empty() || bytes.len() < ext.descriptor_start() {
            return Err(FieldError::TruncatedExtension);
        }
        if bytes[0] & 0x20 != 0 {
            let splice = &bytes[ext.splice_start()..];
            if splice[0] & splice[2] & splice[4] & 1 == 0 {
                return Err(FieldError::InvalidSpliceMarker);
            }
        }
        Ok(ext)
    }

    fn rate_start(&self) -> usize {
        1 + 2 * usize::from(self.0[0] & 0x80 != 0)
    }

    fn splice_start(&self) -> usize {
        self.rate_start() + 3 * usize::from(self.0[0] & 0x40 != 0)
    }

    fn descriptor_start(&self) -> usize {
        self.splice_start() + 5 * usize::from(self.0[0] & 0x20 != 0)
    }
}

fn read_sized<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = usize::from(*input.split_off_first()?);
    input.split_off(..len)
}

/// A structural error in an otherwise correctly framed TS packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FieldError {
    /// Both adaptation field control bits are zero.
    ReservedControl,
    /// The declared length does not match the packet layout.
    InvalidAdaptationLength(u8),
    /// The PCR flag is set but its six bytes do not fit.
    TruncatedPcr,
    /// The OPCR flag is set but its six bytes do not fit.
    TruncatedOpcr,
    /// The clock extension is outside 0–299.
    InvalidClockExtension(u16),
    /// The splice countdown flag is set without its signed byte.
    TruncatedSpliceCountdown,
    /// The private data length or its declared bytes are missing.
    TruncatedPrivateData,
    /// The extension length, flags or declared fields do not fit.
    TruncatedExtension,
    /// A marker bit in the seamless splice timestamp is zero.
    InvalidSpliceMarker,
}

impl fmt::Display for FieldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReservedControl => f.write_str("reserved adaptation field control"),
            Self::InvalidAdaptationLength(n) => {
                write!(f, "invalid adaptation field length {n} for packet layout")
            }
            Self::InvalidClockExtension(n) => write!(f, "clock extension {n} exceeds 299"),
            Self::TruncatedPcr => f.write_str("truncated PCR"),
            Self::TruncatedOpcr => f.write_str("truncated OPCR"),
            Self::TruncatedSpliceCountdown => f.write_str("missing splice countdown"),
            Self::TruncatedPrivateData => f.write_str("truncated transport private data"),
            Self::TruncatedExtension => f.write_str("truncated adaptation field extension"),
            Self::InvalidSpliceMarker => f.write_str("invalid seamless splice marker bit"),
        }
    }
}

impl core::error::Error for FieldError {}

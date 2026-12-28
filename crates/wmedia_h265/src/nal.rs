//! NAL units. Start codes, lengths and emulation prevention are those of
//! H.264, only the header is another one.
use wmedia_h264::nal::{start_code_units, unescape_into, units_behind_lengths};

/// The two bytes at the start of a NAL unit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    /// nal_unit_type.
    pub kind: u8,
    /// nuh_layer_id. Zero except in scalable and multiview streams.
    pub layer: u8,
    /// TemporalId.
    pub temporal: u8,
}

/// Video parameter set.
pub const VPS: u8 = 32;
/// Sequence parameter set.
pub const SPS: u8 = 33;
/// Picture parameter set.
pub const PPS: u8 = 34;
/// Access unit delimiter.
pub const DELIMITER: u8 = 35;
/// End of sequence.
pub const END_OF_SEQUENCE: u8 = 36;
/// End of bitstream.
pub const END_OF_STREAM: u8 = 37;
/// Supplemental enhancement information before the picture.
pub const SEI: u8 = 39;

impl Header {
    /// Read the header of a unit.
    pub fn read(unit: &[u8]) -> Option<Self> {
        let &[first, second, ..] = unit else {
            return None;
        };
        let valid = first & 0x80 == 0 && second & 7 != 0;
        valid.then_some(Self {
            kind: first >> 1,
            layer: (first & 1) << 5 | second >> 3,
            temporal: (second & 7).saturating_sub(1),
        })
    }

    /// Whether the unit is a slice segment of a known kind.
    pub fn is_slice(&self) -> bool {
        matches!(self.kind, 0..=9 | 16..=21)
    }

    /// An IDR, BLA or CRA picture, where decoding can start.
    pub fn is_random_access(&self) -> bool {
        (16..=23).contains(&self.kind)
    }

    /// IDR picture.
    pub fn is_idr(&self) -> bool {
        matches!(self.kind, 19 | 20)
    }

    /// Clean random access picture.
    pub fn is_cra(&self) -> bool {
        self.kind == 21
    }

    /// Leading picture that can refer to pictures before its random access
    /// picture.
    pub fn is_skipped_leading(&self) -> bool {
        matches!(self.kind, 8 | 9)
    }

    #[cfg(feature = "decode")]
    /// Whether the order count of later pictures builds on this one.
    pub(crate) fn anchors_order(&self) -> bool {
        // Leading pictures and those that their temporal layer does not refer
        // to can be left out.
        self.temporal == 0 && !matches!(self.kind, 6..=9 | 0 | 2 | 4 | 10 | 12 | 14)
    }
}

/// Units of received Annex B data, each including its header.
pub fn annex_b_units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    start_code_units(data)
}

/// Units behind length fields of 1 to 4 bytes, as in MP4 samples.
pub fn length_prefixed_units(data: &[u8], length_size: usize) -> impl Iterator<Item = &[u8]> {
    units_behind_lengths(data, length_size)
}

/// The payload of a unit without its header and emulation prevention.
pub fn payload(unit: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    unescape_into(unit.get(2..).unwrap_or_default(), &mut out);
    out
}

#[test]
fn headers_are_read() {
    let header = |bytes: &[u8]| Header::read(bytes);
    let idr = header(&[0x26, 0x01, 0xaf]).unwrap();
    assert!(idr.is_idr() && idr.is_random_access() && idr.is_slice());
    assert_eq!((idr.kind, idr.layer, idr.temporal), (19, 0, 0));
    let upper = header(&[0x03, 0x0a]).unwrap();
    assert_eq!((upper.kind, upper.layer, upper.temporal), (1, 33, 1));
    assert_eq!(header(&[0x26]), None);
    assert_eq!(header(&[0xa6, 1]), None);
    assert_eq!(header(&[0x26, 0]), None);
}

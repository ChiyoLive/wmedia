//! Open bitstream units, clause 5.3 of the specification.
use crate::Error;

/// Purpose of a unit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum UnitKind {
    /// Properties of the stream.
    Sequence,
    /// Begins a temporal unit.
    TemporalDelimiter,
    /// Header of a picture.
    Header,
    /// Tiles of a picture.
    Tiles,
    /// Header and tiles of a picture.
    Frame,
    /// Metadata, copies of headers, padding and unknown units.
    Other,
}

/// A unit without its header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Unit<'a> {
    /// Purpose.
    pub kind: UnitKind,
    /// Temporal and spatial layer, if the unit has an extension.
    pub layer: Option<[u8; 2]>,
    /// The content.
    pub data: &'a [u8],
}

/// The units of a packet. After an error there are no more.
pub fn units(mut packet: &[u8]) -> impl Iterator<Item = Result<Unit<'_>, Error>> {
    std::iter::from_fn(move || {
        if packet.is_empty() {
            return None;
        }
        let unit = split(packet);
        packet = match unit {
            Ok((_, rest)) => rest,
            Err(_) => &[],
        };
        Some(unit.map(|(unit, _)| unit))
    })
}

fn split(packet: &[u8]) -> Result<(Unit<'_>, &[u8]), Error> {
    let (&first, mut rest) = packet.split_first().ok_or(Error::Truncated)?;
    if first & 0x80 != 0 {
        return Err(Error::Range);
    }
    let mut layer = None;
    if first & 4 != 0 {
        let (&extension, behind) = rest.split_first().ok_or(Error::Truncated)?;
        layer = Some([extension >> 5, extension >> 3 & 3]);
        rest = behind;
    }
    let mut size = rest.len();
    if first & 2 != 0 {
        (size, rest) = read_size(rest)?;
    }
    let (data, rest) = rest.split_at_checked(size).ok_or(Error::Truncated)?;
    let kind = match first >> 3 {
        1 => UnitKind::Sequence,
        2 => UnitKind::TemporalDelimiter,
        3 => UnitKind::Header,
        4 => UnitKind::Tiles,
        6 => UnitKind::Frame,
        _ => UnitKind::Other,
    };
    Ok((Unit { kind, layer, data }, rest))
}

// leb128() of the specification.
fn read_size(data: &[u8]) -> Result<(usize, &[u8]), Error> {
    let mut size = 0u64;
    for (at, &byte) in data.iter().take(8).enumerate() {
        size |= u64::from(byte & 0x7f) << (7 * at);
        if byte & 0x80 == 0 {
            let size = u32::try_from(size).map_err(|_| Error::Range)?;
            return Ok((size as usize, &data[at + 1..]));
        }
    }
    Err(if data.len() < 8 {
        Error::Truncated
    } else {
        Error::Range
    })
}

#[test]
fn units_have_a_size_and_layers() {
    // A delimiter, a frame of layers 1 and 2 with a long size, and tiles
    // without a size.
    let packet = [0x12, 0, 0x36, 0x30, 0x82, 0, 7, 8, 0x20, 9];
    let read: Vec<_> = units(&packet).map(Result::unwrap).collect();
    let unit = |kind, layer, data| Unit { kind, layer, data };
    assert_eq!(
        read,
        [
            unit(UnitKind::TemporalDelimiter, None, &[][..]),
            unit(UnitKind::Frame, Some([1, 2]), &[7, 8]),
            unit(UnitKind::Tiles, None, &[9]),
        ]
    );
    for broken in [&[0x92, 0][..], &[0x12, 1], &[0x12, 0x80], &[0x14]] {
        let read: Vec<_> = units(broken).collect();
        assert!(matches!(read[..], [Err(_)]), "{broken:?}");
    }
}

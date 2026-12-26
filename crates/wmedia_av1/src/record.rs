//! Decoder configuration of MP4, Matroska and WebM.
use crate::{Error, Sequence, UnitKind, units};
use wmedia_core::{Bytes, Video};

/// An AV1CodecConfigurationRecord with the properties of the stream.
#[derive(Clone, Debug, PartialEq)]
pub struct Av1Record {
    /// Largest size of the pictures.
    pub size: Video,
    /// The sequence header.
    pub sequence: Sequence,
    /// The whole record.
    pub data: Bytes,
}

impl Av1Record {
    /// Read a record. It must contain a sequence header, although the format
    /// allows to leave it out.
    pub fn read(data: Bytes) -> Result<Self, Error> {
        let (head, rest) = data.split_first_chunk::<4>().ok_or(Error::Truncated)?;
        // Marker and version.
        if head[0] != 0x81 {
            return Err(Error::Range);
        }
        for unit in units(rest) {
            let unit = unit?;
            if unit.kind == UnitKind::Sequence {
                let sequence = Sequence::read(unit.data)?;
                return Ok(Self {
                    size: sequence.size().ok_or(Error::Range)?,
                    sequence,
                    data: data.clone(),
                });
            }
        }
        Err(Error::MissingSequence)
    }
}

//! Decoder configuration of MP4 and Matroska.
use crate::Error;
use wmedia_core::Bytes;

/// Parameter sets and length field of an HEVCDecoderConfigurationRecord that
/// a container carries. The samples that belong to it have length-prefixed
/// units, see [length_prefixed_units](crate::nal::length_prefixed_units).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HevcRecord {
    /// Bytes per length field.
    pub length_size: usize,
    /// NAL units, mostly parameter sets.
    pub units: Vec<Bytes>,
}

impl HevcRecord {
    /// Read a record of ISO/IEC 14496-15, clause 8.3.
    pub fn read(record: &Bytes) -> Result<Self, Error> {
        let &[version, .., lengths, arrays] = record.get(..23).ok_or(Error::Truncated)? else {
            return Err(Error::Truncated);
        };
        let length_size = usize::from(lengths & 3) + 1;
        // Some files from before the standard was complete have version 0.
        if version > 1 || length_size == 3 {
            return Err(Error::Range);
        }
        let mut units = Vec::new();
        let mut at = 23;
        let number = |at: &mut usize| {
            let bytes = record.get(*at..*at + 2).ok_or(Error::Truncated)?;
            *at += 2;
            Ok::<_, Error>(usize::from(bytes[0]) << 8 | usize::from(bytes[1]))
        };
        for _ in 0..arrays {
            // The type is also in the units themselves.
            at += 1;
            for _ in 0..number(&mut at)? {
                let end = number(&mut at)? + at;
                if end > record.len() {
                    return Err(Error::Truncated);
                }
                units.push(record.slice(at..end));
                at = end;
            }
        }
        Ok(Self { length_size, units })
    }
}

#[test]
fn records_are_read() {
    let mut data = vec![0; 21];
    data[0] = 1;
    // Reserved bits and four bytes per length, then two arrays.
    data.extend([0x0f, 2]);
    data.extend([0xa0, 0, 1, 0, 3, 0x40, 1, 5]);
    data.extend([0xa1, 0, 2, 0, 2, 0x42, 1, 0, 3, 0x42, 1, 6]);
    let record = Bytes::from(data);
    let read = HevcRecord::read(&record).unwrap();
    assert_eq!(read.length_size, 4);
    let expected: [&[u8]; 3] = [&[0x40, 1, 5], &[0x42, 1], &[0x42, 1, 6]];
    assert_eq!(read.units, expected);
    for end in 0..record.len() {
        assert_eq!(
            HevcRecord::read(&record.slice(..end)),
            Err(Error::Truncated)
        );
    }
}

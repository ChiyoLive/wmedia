//! Access units of a byte stream without a container.
use crate::nal::Header;
use wmedia_core::Bytes;
use wmedia_h264::nal::start_code;

/// Splits an Annex B byte stream into access units, each of which holds the
/// data of one picture (clause 7.4.2.4.4). Input can arrive in pieces of any
/// size.
#[derive(Default)]
pub struct AccessUnits {
    data: Vec<u8>,
    // Start code of the last unit.
    unit: Option<usize>,
    scanned: usize,
    // Whether the current access unit has a slice.
    slice: bool,
}

impl AccessUnits {
    /// Add data and pass on the access units that are complete.
    pub fn push(&mut self, data: &[u8], mut output: impl FnMut(Bytes)) {
        self.data.extend_from_slice(data);
        while let Some(found) = self.next_start_code() {
            if let Some(start) = self.unit.replace(found) {
                self.end_unit(start, found, &mut output);
            }
        }
    }

    /// Pass on the last access unit and start over.
    pub fn finish(&mut self, mut output: impl FnMut(Bytes)) {
        if let Some(start) = self.unit.take() {
            self.end_unit(start, self.data.len(), &mut output);
        }
        if self.slice {
            output(Bytes::copy_from_slice(&self.data));
        }
        *self = Self::default();
    }

    fn next_start_code(&mut self) -> Option<usize> {
        let from = self.scanned;
        let found = start_code(&self.data[from..]).map(|i| from + i);
        self.scanned = match found {
            Some(at) => at + 3,
            None => from.max(self.data.len().saturating_sub(2)),
        };
        found
    }

    // The unit is complete. It can be the first one of the next access unit.
    fn end_unit(&mut self, start: usize, end: usize, output: &mut impl FnMut(Bytes)) {
        let unit = &self.data[start + 3..end];
        let Some(header) = Header::read(unit).filter(|header| header.layer == 0) else {
            return;
        };
        let begins = match header.kind {
            // first_slice_segment_in_pic_flag.
            0..=31 => unit.get(2).is_some_and(|b| b & 0x80 != 0),
            32..=35 | 39 | 41..=44 | 48..=55 => true,
            _ => false,
        } && self.slice;
        self.slice = header.kind < 32 || self.slice && !begins;
        if begins {
            // A fourth byte of the start code belongs to this unit.
            let first = start - usize::from(start > 0 && self.data[start - 1] == 0);
            output(Bytes::copy_from_slice(&self.data[..first]));
            self.data.drain(..first);
            self.scanned -= first;
            self.unit = self.unit.map(|i| i - first);
        }
    }
}

#[test]
fn units_are_joined_by_picture_for_any_piece_size() {
    let sets = [
        0, 0, 0, 1, 0x40, 1, 9, 0, 0, 0, 1, 0x42, 1, 9, 0, 0, 1, 0x44, 1, 9,
    ];
    let first = [0, 0, 1, 0x26, 1, 0x80, 7];
    let second = [0, 0, 1, 0x26, 1, 0x40, 7];
    let suffix = [0, 0, 1, 0x50, 1, 0x80];
    // The slice of another layer does not begin a picture.
    let layer = [0, 0, 1, 0x26, 9, 0x80, 7];
    let expected = [
        [&sets[..], &first, &second, &suffix].concat(),
        [&[0][..], &first, &layer].concat(),
        first.to_vec(),
        [&sets[..], &first].concat(),
    ];
    let stream = expected.concat();
    for size in [1, 2, 3, 7, stream.len()] {
        let mut units = AccessUnits::default();
        let mut found = Vec::new();
        for piece in stream.chunks(size) {
            units.push(piece, |unit| found.push(unit));
        }
        units.finish(|unit| found.push(unit));
        assert_eq!(found, expected, "{size}");
    }
}

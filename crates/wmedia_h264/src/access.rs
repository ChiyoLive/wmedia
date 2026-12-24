//! Access units of a byte stream without a container.
use crate::{ParameterStore, SliceHeader, bits::BitReader, nal};
use wmedia_core::Bytes;

/// Splits an Annex B byte stream into access units, each of which holds the
/// data of one picture (clause 7.4.1.2.3). Input can arrive in pieces of any
/// size.
#[derive(Default)]
pub struct AccessUnits {
    sets: ParameterStore,
    data: Vec<u8>,
    // Start code of the unit that is not complete yet, and the position up
    // to which no other start code was found.
    unit: Option<usize>,
    scanned: usize,
    slice: Option<Slice>,
    raw: Vec<u8>,
}

struct Slice {
    header: Option<SliceHeader>,
}

impl AccessUnits {
    /// Add data and pass each access unit that is now complete to `output`.
    pub fn push(&mut self, data: &[u8], mut output: impl FnMut(Bytes)) {
        self.data.extend_from_slice(data);
        while let Some(found) = self.next_start_code() {
            if let Some(start) = self.unit.replace(found) {
                self.end_unit(start, found, &mut output);
            }
        }
    }

    /// End the stream and pass the last access unit to `output`.
    pub fn finish(&mut self, mut output: impl FnMut(Bytes)) {
        if let Some(start) = self.unit.take() {
            self.end_unit(start, self.data.len(), &mut output);
        }
        if self.slice.is_some() {
            output(Bytes::copy_from_slice(&self.data));
        }
        *self = Self::default();
    }

    fn next_start_code(&mut self) -> Option<usize> {
        let from = self.scanned;
        match nal::start_code(&self.data[from..]) {
            Some(i) => {
                self.scanned = from + i + 3;
                Some(from + i)
            }
            None => {
                self.scanned = from.max(self.data.len().saturating_sub(2));
                None
            }
        }
    }

    // The unit from its start code at `start` to `end` is complete.
    fn end_unit(&mut self, start: usize, end: usize, output: &mut impl FnMut(Bytes)) {
        let unit = &self.data[start + 3..end];
        let Some((&header, payload)) = unit.split_first() else {
            return;
        };
        let begins = match header & 31 {
            1 | 2 | 5 => {
                // Only the header is of interest.
                nal::unescape_into(&payload[..payload.len().min(256)], &mut self.raw);
                let read = SliceHeader::read(header, &mut BitReader::new(&self.raw), |id| {
                    self.sets.get(id).ok().map(|(sps, pps)| (&**sps, &**pps))
                });
                let read = read.ok();
                let begins = match (&self.slice, &read) {
                    (None, _) => false,
                    (Some(Slice { header: Some(old) }), Some(new)) => new.starts_picture(old),
                    // Every picture has a slice that starts at macroblock 0,
                    // and that is written as a single one bit.
                    _ => payload.first().is_some_and(|b| b & 0x80 != 0),
                };
                self.slice = Some(Slice { header: read });
                begins
            }
            6..=9 | 14..=18 => self.slice.take().is_some(),
            _ => false,
        };
        if matches!(header & 31, 7 | 8) {
            // A damaged set shows when a slice refers to it.
            let _ = self.sets.insert(unit);
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ParameterSets, PictureOrder, Pps, Sps, bits::BitWriter};
    use wmedia_core::Codec;

    #[test]
    fn units_are_joined_by_picture_for_any_piece_size() {
        let sps = Sps {
            width_mbs: 2,
            order: PictureOrder::Explicit { bits: 4 },
            ..Sps::default()
        };
        let sets = ParameterSets::new(sps.clone(), Pps::default()).unwrap();
        let mut expected = Vec::new();
        for picture in 0..4u16 {
            let mut data = Vec::new();
            if picture % 2 == 0 {
                data.extend_from_slice(&crate::H264::describe(&sets).2);
            }
            for first_mb in 0..2 {
                let header = SliceHeader {
                    reference: true,
                    frame_num: picture,
                    active: [1; 2],
                    first_mb,
                    ..SliceHeader::default()
                };
                let mut w = BitWriter::default();
                header.write(&mut w, &sps, sets.pps()).unwrap();
                w.bits(0, 24).unwrap();
                nal::append_annex_b(&mut data, 0x61, &w.finish_rbsp()).unwrap();
            }
            expected.push(data);
        }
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
}

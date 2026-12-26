//! The structures that all formats of DXVA share.

/// Little-endian fields without padding.
#[derive(Default)]
pub(super) struct Fields(pub Vec<u8>);

impl Fields {
    pub fn u8(&mut self, value: u8) {
        self.0.push(value);
    }
    pub fn i8(&mut self, value: i8) {
        self.0.push(value as u8);
    }
    pub fn u16(&mut self, value: u16) {
        self.0.extend(value.to_le_bytes());
    }
    pub fn u32(&mut self, value: u32) {
        self.0.extend(value.to_le_bytes());
    }
    pub fn i32(&mut self, value: i32) {
        self.0.extend(value.to_le_bytes());
    }
}

/// A bit field, from the lowest bit.
pub(super) fn flags<const N: usize>(bits: [bool; N]) -> u32 {
    let set = bits.iter().enumerate().filter(|(_, bit)| **bit);
    set.fold(0, |all, (at, _)| all | 1 << at)
}

/// Drivers read the bitstream in blocks of this size.
const BLOCK: usize = 128;

/// The data with zeros at the end.
pub(super) fn padded(mut data: Vec<u8>) -> Vec<u8> {
    data.resize(data.len().next_multiple_of(BLOCK), 0);
    data
}

/// Size of DXVA_Slice_H264_Short and DXVA_Slice_HEVC_Short, which have the
/// same fields.
const SLICE_BYTES: usize = 10;

/// The slices of a picture as the driver reads them.
#[derive(Default)]
pub(super) struct Slices {
    /// Position and size of each slice.
    pub control: Vec<u8>,
    /// Units with start codes.
    pub bitstream: Vec<u8>,
}

impl Slices {
    pub fn clear(&mut self) {
        self.control.clear();
        self.bitstream.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.control.is_empty()
    }

    pub fn push(&mut self, unit: &[u8]) {
        const START_CODE: [u8; 3] = [0, 0, 1];
        let first = self.bitstream.len() as u32;
        let size = (START_CODE.len() + unit.len()) as u32;
        self.control.extend(first.to_le_bytes());
        self.control.extend(size.to_le_bytes());
        // The buffer has the whole slice.
        self.control.extend(0u16.to_le_bytes());
        self.bitstream.extend(START_CODE);
        self.bitstream.extend(unit);
    }

    /// Fill the end with zeros. They count as part of the last slice.
    pub fn pad(&mut self) {
        let length = self.bitstream.len();
        let padded = length.next_multiple_of(BLOCK);
        self.bitstream.resize(padded, 0);
        let Some(last) = self.control.len().checked_sub(SLICE_BYTES) else {
            return;
        };
        let mut size = [0; 4];
        size.copy_from_slice(&self.control[last + 4..last + 8]);
        let size = u32::from_le_bytes(size) + (padded - length) as u32;
        self.control[last + 4..last + 8].copy_from_slice(&size.to_le_bytes());
    }
}

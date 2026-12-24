//! MSB-first syntax elements. Readers operate on unescaped RBSP bytes.
use crate::Error;

/// A bitstream writer with a partial-byte accumulator.
#[derive(Default)]
pub struct BitWriter {
    bytes: Vec<u8>,
    pending: u64,
    used: u8,
}

impl BitWriter {
    /// Start a new payload with an optional capacity estimate in bytes.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(capacity),
            ..Self::default()
        }
    }

    /// Reuse the allocation returned by a previous [Self::finish_rbsp].
    pub fn with_buffer(mut bytes: Vec<u8>) -> Self {
        bytes.clear();
        Self {
            bytes,
            ..Self::default()
        }
    }

    /// Bits written so far, including the partial byte and excluding trailing bits.
    pub fn bit_len(&self) -> usize {
        self.bytes.len() * 8 + usize::from(self.used)
    }

    /// Payload size if terminated here, including the stop bit and padding.
    /// Emulation prevention may increase this when forming a NAL.
    pub fn rbsp_len(&self) -> usize {
        self.bytes.len() + 1
    }

    // The accumulator has at most 7 live bits on entry. A combined
    // Exp-Golomb code therefore has up to 57 bits.
    #[inline]
    fn put(&mut self, value: u64, width: u8) {
        self.pending = (self.pending << width) | value;
        self.used += width;
        while self.used >= 8 {
            self.used -= 8;
            self.bytes.push((self.pending >> self.used) as u8);
        }
    }

    /// Pad with one bits for cabac_alignment_one_bit.
    pub fn align_one(&mut self) {
        while self.used != 0 {
            self.flag(true);
        }
    }

    /// Pad with zeroes up to the next byte boundary (for I_PCM).
    pub fn align_zero(&mut self) {
        if self.used != 0 {
            self.put(0, 8 - self.used);
        }
    }

    /// Borrow the bytes written since a bit position, provided both ends are byte aligned.
    /// Returns `None` if the start is past the end or either position is unaligned.
    pub fn aligned_suffix(&self, start: usize) -> Option<&[u8]> {
        if self.used != 0 || !start.is_multiple_of(8) {
            return None;
        }
        self.bytes.get(start / 8..)
    }

    /// Append bytes without padding. Returns an error if the writer is unaligned.
    pub fn append_aligned(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if self.used != 0 {
            return Err(Error::Range);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    /// Keep an append-only trial encoding only when accepted and within its bit budget.
    /// On rejection or error, restore the previous bit position and partial byte.
    pub fn try_bounded(
        &mut self,
        budget: usize,
        encode: impl FnOnce(&mut Self) -> Result<bool, Error>,
    ) -> Result<bool, Error> {
        let (len, pending, used) = (self.bytes.len(), self.pending, self.used);
        let result = encode(self);
        let length = self
            .bytes
            .len()
            .checked_sub(len)
            .and_then(|added| added.checked_mul(8))
            .and_then(|added| (added + usize::from(self.used)).checked_sub(usize::from(used)))
            .ok_or(Error::Range)?;
        if result == Ok(true) && length <= budget {
            return Ok(true);
        }
        self.bytes.truncate(len);
        self.pending = pending;
        self.used = used;
        result.map(|_| false)
    }

    /// Write a flag.
    #[inline]
    pub fn flag(&mut self, value: bool) {
        self.put(value as u64, 1);
    }

    /// Write an unsigned fixed field. Rejects out-of-range values and widths over 32.
    #[inline]
    pub fn bits(&mut self, value: u32, width: u8) -> Result<(), Error> {
        if width > 32 || u64::from(value) >= 1u64 << width {
            return Err(Error::Range);
        }
        self.put(u64::from(value), width);
        Ok(())
    }

    #[inline]
    fn golomb(&mut self, code: u64) {
        let suffix = code + 1;
        let zeros = suffix.ilog2() as u8;
        // The leading zeroes are already implicit in the suffix. Only
        // unusually large values need two writes to fit the accumulator.
        if zeros <= 28 {
            self.put(suffix, zeros * 2 + 1);
        } else {
            self.put(0, zeros);
            self.put(suffix, zeros + 1);
        }
    }

    /// Write an unsigned Exp-Golomb value.
    #[inline]
    pub fn ue(&mut self, value: u32) {
        self.golomb(value.into());
    }

    /// Write a signed Exp-Golomb value.
    #[inline]
    pub fn se(&mut self, value: i32) {
        self.golomb(u64::from(value.unsigned_abs()) * 2 - u64::from(value > 0));
    }

    /// Append rbsp_trailing_bits and return byte-aligned data.
    pub fn finish_rbsp(mut self) -> Vec<u8> {
        self.flag(true);
        if self.used != 0 {
            self.put(0, 8 - self.used);
        }
        self.bytes
    }
}

/// Bounded bit reader. A syntax error invalidates the current parse.
pub struct BitReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}
impl<'a> BitReader<'a> {
    /// Start at bit zero.
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    /// Bits read so far.
    pub fn position(&self) -> usize {
        self.offset
    }

    /// Whether syntax is left before the RBSP trailing bits.
    pub fn more_data(&self) -> bool {
        let Some(last) = self.bytes.iter().rposition(|&b| b != 0) else {
            return false;
        };
        self.offset < 8 * last + 7 - self.bytes[last].trailing_zeros() as usize
    }

    // At least 57 bits from the current position, first bit highest. Bits
    // after the end are zero.
    #[inline]
    fn window(&self) -> u64 {
        let first = self.offset / 8;
        let bytes = match self.bytes.get(first..) {
            Some(rest) => match rest.first_chunk::<8>() {
                Some(chunk) => u64::from_be_bytes(*chunk),
                None => {
                    let mut chunk = [0; 8];
                    chunk[..rest.len()].copy_from_slice(rest);
                    u64::from_be_bytes(chunk)
                }
            },
            None => 0,
        };
        bytes << (self.offset % 8)
    }

    /// The next 32 bits without consuming them. Zeros follow the end.
    #[inline]
    pub fn peek(&self) -> u32 {
        (self.window() >> 32) as u32
    }

    /// Consume bits that [Self::peek] returned.
    #[inline]
    pub fn skip(&mut self, count: usize) -> Result<(), Error> {
        let end = self.offset.checked_add(count).ok_or(Error::Range)?;
        if end > 8 * self.bytes.len() {
            return Err(Error::Truncated);
        }
        self.offset = end;
        Ok(())
    }

    /// Borrow whole bytes at a byte boundary and continue behind them.
    pub fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        if !self.offset.is_multiple_of(8) {
            return Err(Error::Range);
        }
        let first = self.offset / 8;
        self.skip(count.checked_mul(8).ok_or(Error::Range)?)?;
        Ok(&self.bytes[first..first + count])
    }

    /// The bytes behind a byte boundary.
    pub fn rest(&self) -> Option<&'a [u8]> {
        if !self.offset.is_multiple_of(8) {
            return None;
        }
        self.bytes.get(self.offset / 8..)
    }

    /// Skip the zero bits before the next byte boundary, as before I_PCM.
    pub fn align_zero(&mut self) -> Result<(), Error> {
        while !self.offset.is_multiple_of(8) {
            if self.flag()? {
                return Err(Error::Range);
            }
        }
        Ok(())
    }

    /// Skip the one bits before the next byte boundary, as in CABAC slices.
    pub fn align_one(&mut self) -> Result<(), Error> {
        while !self.offset.is_multiple_of(8) {
            if !self.flag()? {
                return Err(Error::Range);
            }
        }
        Ok(())
    }

    /// Read one flag.
    #[inline]
    pub fn flag(&mut self) -> Result<bool, Error> {
        let b = *self.bytes.get(self.offset / 8).ok_or(Error::Truncated)?;
        let bit = b & (128 >> (self.offset % 8)) != 0;
        self.offset += 1;
        Ok(bit)
    }

    /// Read a fixed field of at most 32 bits.
    #[inline]
    pub fn bits(&mut self, width: u8) -> Result<u32, Error> {
        if width > 32 {
            return Err(Error::Range);
        }
        let value = (self.window() >> 32) >> (32 - width);
        self.skip(width.into())?;
        Ok(value as u32)
    }

    #[inline]
    fn golomb(&mut self) -> Result<u64, Error> {
        let window = self.window();
        let zeros = window.leading_zeros() as usize;
        // The whole code is in the window.
        if zeros <= 28 {
            self.skip(2 * zeros + 1)?;
            return Ok((window >> (63 - 2 * zeros)) - 1);
        }
        self.long_golomb()
    }

    #[cold]
    fn long_golomb(&mut self) -> Result<u64, Error> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 32 {
                return Err(Error::Range);
            }
        }
        Ok((1u64 << zeros) - 1 + u64::from(self.bits(zeros)?))
    }

    /// Read an unsigned Exp-Golomb value.
    #[inline]
    pub fn ue(&mut self) -> Result<u32, Error> {
        self.golomb()?.try_into().map_err(|_| Error::Range)
    }

    /// Read a signed Exp-Golomb value.
    #[inline]
    pub fn se(&mut self) -> Result<i32, Error> {
        let code = self.golomb()? as i64;
        let value = if code & 1 != 0 {
            (code + 1) / 2
        } else {
            -(code / 2)
        };
        value.try_into().map_err(|_| Error::Range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn golomb_and_alignment() {
        let mut w = BitWriter::default();
        for v in [0, 1, 2] {
            w.ue(v);
        }
        assert_eq!(w.finish_rbsp(), [0b10100111]);
        let mut w = BitWriter::default();
        w.bits(0x567, 11).unwrap();
        for v in [0, 1, 42, u32::MAX] {
            w.ue(v);
        }
        for v in [0, 1, -1, i32::MAX, i32::MIN] {
            w.se(v);
        }
        let bytes = w.finish_rbsp();
        let mut r = BitReader::new(&bytes);
        assert_eq!(r.bits(11), Ok(0x567));
        for v in [0, 1, 42, u32::MAX] {
            assert_eq!(r.ue(), Ok(v));
        }
        for v in [0, 1, -1, i32::MAX, i32::MIN] {
            assert_eq!(r.se(), Ok(v));
        }
        assert_eq!(r.flag(), Ok(true));
    }

    #[test]
    fn golomb_codes_cross_the_accumulator_boundary_at_any_offset() {
        for used in 0..8 {
            for zeros in 0..=32 {
                let v = ((1u64 << zeros) - 1) as u32;
                let mut w = BitWriter::default();
                w.bits((1 << used) - 1, used).unwrap();
                w.ue(v);
                assert_eq!(w.bit_len(), usize::from(used) + 2 * zeros + 1);
                let bytes = w.finish_rbsp();
                let mut r = BitReader::new(&bytes);
                assert_eq!(r.bits(used), Ok((1 << used) - 1));
                assert_eq!(r.ue(), Ok(v));
                assert_eq!(r.flag(), Ok(true));
            }
        }
    }

    #[test]
    fn aligned_suffix_survives_trial_rollback() {
        let mut out = BitWriter::default();
        out.bits(0x5a, 8).unwrap();
        let mut saved = vec![];
        assert!(
            !out.try_bounded(32, |w| {
                w.bits(0x23ad, 16)?;
                saved.extend_from_slice(w.aligned_suffix(8).unwrap());
                Ok(false)
            })
            .unwrap()
        );
        assert_eq!(out.aligned_suffix(0), Some(&[0x5a][..]));
        assert_eq!(out.aligned_suffix(1), None);
        assert_eq!(out.aligned_suffix(16), None);
        assert_eq!(out.aligned_suffix(8), Some(&[][..]));
        out.append_aligned(&saved).unwrap();
        out.flag(false);
        assert_eq!(out.aligned_suffix(0), None);
        assert_eq!(out.append_aligned(&[7]), Err(crate::Error::Range));
        out.bits(3, 7).unwrap();
        assert_eq!(out.finish_rbsp(), [0x5a, 0x23, 0xad, 3, 0x80]);
    }

    #[test]
    fn bounded_trials_restore_partial_bytes() {
        let mut w = BitWriter::default();
        w.bits(5, 3).unwrap();
        assert!(
            !w.try_bounded(4, |w| {
                w.ue(1337);
                Ok(true)
            })
            .unwrap()
        );
        assert!(
            !w.try_bounded(10, |w| {
                w.flag(true);
                Ok(false)
            })
            .unwrap()
        );
        assert_eq!(
            w.try_bounded(99, |w| {
                w.ue(15);
                Err(Error::Range)
            }),
            Err(Error::Range)
        );
        assert!(
            w.try_bounded(4, |w| {
                w.bits(6, 4)?;
                Ok(true)
            })
            .unwrap()
        );
        assert_eq!(w.finish_rbsp(), [0b10101101]);
    }

    #[test]
    fn reusable_payload_length_includes_stop_bit() {
        let mut buf = Vec::with_capacity(16);
        for bits in 0..=32 {
            let mut w = BitWriter::with_buffer(buf);
            w.bits(0, bits).unwrap();
            let len = w.rbsp_len();
            buf = w.finish_rbsp();
            assert_eq!(len, buf.len());
            assert_eq!(buf.len(), 1 + usize::from(bits) / 8);
            assert_eq!(buf.last(), Some(&(128 >> (bits % 8))));
        }
    }

    #[test]
    fn trailing_bits_are_not_data() {
        for (bytes, bits) in [(&[0xb0, 0, 0][..], 3), (&[0x80], 0), (&[1, 0x80], 8)] {
            let mut r = BitReader::new(bytes);
            for _ in 0..bits {
                assert!(r.more_data());
                r.flag().unwrap();
            }
            assert!(!r.more_data());
        }
        assert!(!BitReader::new(&[0, 0]).more_data());
        let mut r = BitReader::new(&[0x7f, 0x5f]);
        assert_eq!(r.align_one(), Ok(()));
        assert_eq!(
            (r.flag(), r.align_one(), r.position()),
            (Ok(false), Ok(()), 8)
        );
        r.flag().unwrap();
        assert_eq!(r.align_one(), Err(Error::Range));
    }

    #[test]
    fn whole_bytes_and_peeking() {
        let mut r = BitReader::new(&[0x12, 0x34, 0x56]);
        assert_eq!(r.peek(), 0x1234_5600);
        r.skip(4).unwrap();
        assert_eq!(r.peek(), 0x2345_6000);
        assert_eq!((r.take(1), r.rest()), (Err(Error::Range), None));
        r.skip(4).unwrap();
        assert_eq!(r.take(1), Ok(&[0x34][..]));
        assert_eq!(r.rest(), Some(&[0x56][..]));
        assert_eq!(r.take(2), Err(Error::Truncated));
        assert_eq!(r.skip(9), Err(Error::Truncated));
        r.skip(8).unwrap();
        assert_eq!((r.peek(), r.rest()), (0, Some(&[][..])));
        let mut r = BitReader::new(&[0xc0, 0x10]);
        r.skip(2).unwrap();
        r.align_zero().unwrap();
        assert_eq!(r.position(), 8);
        r.skip(1).unwrap();
        assert_eq!(r.align_zero(), Err(Error::Range));
    }

    #[test]
    fn malformed_syntax() {
        assert_eq!(BitReader::new(&[0]).ue(), Err(Error::Truncated));
        assert_eq!(BitReader::new(&[0; 5]).ue(), Err(Error::Range));
        assert_eq!(BitWriter::default().bits(8, 3), Err(Error::Range));
    }
    #[test]
    fn word_flush_alignment_and_rollback() {
        for offset in 0..64 {
            let mut w = BitWriter::default();
            for _ in 0..offset {
                w.flag(false);
            }
            assert!(
                !w.try_bounded(12, |w| {
                    w.bits(u32::MAX, 32)?;
                    w.se(i32::MIN);
                    Ok(true)
                })
                .unwrap()
            );
            assert_eq!(w.bit_len(), offset);
            w.ue(u32::MAX);
            let pos = w.bit_len();
            w.align_one();
            w.bits(0xb3, 8).unwrap();
            w.bits(5, 3).unwrap();
            w.align_zero();
            let size = w.rbsp_len();
            let bytes = w.finish_rbsp();
            assert_eq!(bytes.len(), size);
            let mut r = BitReader::new(&bytes);
            for _ in 0..offset {
                assert!(!r.flag().unwrap());
            }
            assert_eq!(r.ue(), Ok(u32::MAX));
            for _ in pos..pos.next_multiple_of(8) {
                assert!(r.flag().unwrap());
            }
            assert_eq!(r.bits(24), Ok(0xb3a080));
        }
    }
    #[test]
    fn consecutive_maximum_codes_at_word_boundary() {
        let mut w = BitWriter::default();
        w.bits(0x7fff_ffff, 31).unwrap();
        w.ue(u32::MAX);
        w.se(i32::MIN);
        w.ue(u32::MAX);
        let data = w.finish_rbsp();
        let mut reader = BitReader::new(&data);
        assert_eq!(reader.bits(31), Ok(0x7fff_ffff));
        assert_eq!(reader.ue(), Ok(u32::MAX));
        assert_eq!(reader.se(), Ok(i32::MIN));
        assert_eq!(reader.ue(), Ok(u32::MAX));
        assert_eq!(reader.flag(), Ok(true));
    }
}

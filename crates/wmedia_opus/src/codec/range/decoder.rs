// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
use std::ops::Range;

use super::{
    CODE_BOTTOM, CODE_EXTRA, CODE_TOP, MAX_RAW_BITS, SYMBOL_BITS, State, UINT_BITS, ilog, low_mask,
};

/// Reads range-coded symbols from the front and raw bits from the back of a frame.
pub(crate) struct Decoder<'a> {
    buf: &'a [u8],
    front: usize,
    back: usize,
    raw: u32,
    raw_bits: u32,
    state: State,
    /// Distance from the top of the current interval to the input value, minus one.
    value: u32,
    previous: u8,
}

impl<'a> Decoder<'a> {
    /// Start decoding a frame, reading missing bytes as zeros per RFC 6716.
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        let mut decoder = Self {
            buf,
            front: 0,
            back: buf.len(),
            raw: 0,
            raw_bits: 0,
            state: State {
                width: 1 << CODE_EXTRA,
                // Compensate for the bytes normalization will read during initialization.
                whole_bits: u32::BITS + 1 - (u32::BITS - CODE_EXTRA) / SYMBOL_BITS * SYMBOL_BITS,
            },
            value: 0,
            previous: 0,
        };
        decoder.previous = decoder.read_front();
        decoder.value =
            decoder.state.width - 1 - (u32::from(decoder.previous) >> (SYMBOL_BITS - CODE_EXTRA));
        decoder.normalize();
        decoder
    }

    fn read_front(&mut self) -> u8 {
        let Some(&byte) = self.buf.get(self.front) else {
            return 0;
        };
        self.front += 1;
        byte
    }

    fn read_back(&mut self) -> u8 {
        let Some(index) = self.back.checked_sub(1) else {
            return 0;
        };
        self.back = index;
        self.buf[index]
    }

    fn normalize(&mut self) {
        while self.state.width <= CODE_BOTTOM {
            self.state.rescale();
            let byte = self.read_front();
            let symbol = u16::from_be_bytes([self.previous, byte]) >> (SYMBOL_BITS - CODE_EXTRA);
            self.previous = byte;
            self.value =
                ((self.value << SYMBOL_BITS) | u32::from(!(symbol as u8))) & (CODE_TOP - 1);
        }
    }

    /// Locate the next symbol in a distribution with the given total frequency.
    pub(crate) fn decode(&mut self, total: u32) -> Symbol<'_, 'a> {
        let unit = self.state.width / total;
        assert_ne!(unit, 0, "frequency total exceeds the coding interval");
        let index = total - (self.value / unit + 1).min(total);
        Symbol {
            decoder: self,
            total,
            unit,
            index,
        }
    }

    /// Locate the next symbol in a distribution with a power-of-two total frequency.
    pub(crate) fn decode_bin(&mut self, bits: u32) -> Symbol<'_, 'a> {
        assert!(bits < u32::BITS);
        self.decode(1 << bits)
    }

    /// Decode a bit whose probability of being set is 2 to the power of `-logp`.
    pub(crate) fn bit_logp(&mut self, logp: u32) -> bool {
        assert!(logp < u32::BITS);
        let split = self.state.width >> logp;
        let bit = self.value < split;
        if bit {
            self.state.width = split;
        } else {
            self.value -= split;
            self.state.width -= split;
        }
        self.normalize();
        bit
    }

    /// Decode from a descending inverse CDF ending in zero, in units of 2 to the power of `-bits`.
    pub(crate) fn icdf(&mut self, table: &[impl Copy + Into<u32>], bits: u32) -> usize {
        assert!(bits < u32::BITS);
        let unit = self.state.width >> bits;
        let mut upper = self.state.width;
        for (index, &entry) in table.iter().enumerate() {
            let lower = unit * entry.into();
            if self.value >= lower {
                self.value -= lower;
                self.state.width = upper - lower;
                self.normalize();
                return index;
            }
            upper = lower;
        }
        unreachable!("an inverse CDF ends in zero");
    }

    /// Decode a uniform integer below `total`, clamping an invalid codeword to `total - 1`.
    pub(crate) fn uint(&mut self, total: u32) -> u32 {
        assert!(total > 1);
        let raw_bits = ilog(total - 1).saturating_sub(UINT_BITS);
        let symbol = self.decode(((total - 1) >> raw_bits) + 1);
        let high = symbol.index();
        symbol.update(high..high + 1);
        let value = (high << raw_bits) | self.bits(raw_bits);
        value.min(total - 1)
    }

    /// Return up to 25 raw bits from the back of the frame, low bit first.
    pub(crate) fn bits(&mut self, count: u32) -> u32 {
        assert!(count <= MAX_RAW_BITS);
        if self.raw_bits < count {
            while self.raw_bits <= u32::BITS - SYMBOL_BITS {
                self.raw |= u32::from(self.read_back()) << self.raw_bits;
                self.raw_bits += SYMBOL_BITS;
            }
        }
        let value = self.raw & low_mask(count);
        self.raw >>= count;
        self.raw_bits -= count;
        self.state.whole_bits += count;
        value
    }

    /// The frame length in bytes.
    pub(crate) fn len(&self) -> usize {
        self.buf.len()
    }

    /// Exclude trailing redundancy from the byte budget, keeping the decoded SILK symbols.
    pub(crate) fn truncate(&mut self, len: usize) {
        self.back = self.back.saturating_sub(self.buf.len() - len);
        self.buf = &self.buf[..len];
    }

    /// The current range width, reported as the final range after decoding.
    pub(crate) fn range(&self) -> u32 {
        self.state.width
    }

    /// Bits consumed so far, rounded up.
    pub(crate) fn tell(&self) -> u32 {
        self.state.tell()
    }

    /// Bits consumed so far in eighth-bit units, rounded up.
    pub(crate) fn tell_frac(&self) -> u32 {
        self.state.tell_frac()
    }

    /// Count the whole frame as read, as a silent CELT frame does without reading it.
    pub(crate) fn skip_to_end(&mut self) {
        self.state.whole_bits = ilog(self.state.width) + 8 * self.buf.len() as u32;
    }
}

/// A located symbol, borrowing the decoder until its coding bounds are applied.
pub(crate) struct Symbol<'d, 'a> {
    decoder: &'d mut Decoder<'a>,
    total: u32,
    unit: u32,
    index: u32,
}

impl Symbol<'_, '_> {
    /// The frequency index inside the symbol's interval.
    pub(crate) fn index(&self) -> u32 {
        self.index
    }

    /// Apply the cumulative frequency bounds of the located symbol.
    pub(crate) fn update(self, bounds: Range<u32>) {
        assert!(bounds.contains(&self.index) && bounds.end <= self.total);
        let skip = self.unit * (self.total - bounds.end);
        let decoder = self.decoder;
        decoder.value -= skip;
        decoder.state.width = if bounds.start > 0 {
            self.unit * (bounds.end - bounds.start)
        } else {
            decoder.state.width - skip
        };
        decoder.normalize();
    }
}

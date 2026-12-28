//! Bit reader and Huffman decoding.
use crate::aac::tables::{BOOKS, Book, SCALE_BITS, SCALE_CODE};
use std::sync::LazyLock;

/// Reads beyond the end give zeros. Check [`over`](Self::over) after a run
/// of reads, instead of after each one.
#[derive(Clone, Copy)]
pub struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    end: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            at: 0,
            end: 8 * data.len(),
        }
    }

    // The next bits from the top down. At least 57 are valid.
    #[inline(always)]
    fn window(&self) -> u64 {
        let byte = self.at / 8;
        let word = match self.data.get(byte..byte + 8) {
            Some(b) => u64::from_be_bytes(b.try_into().unwrap_or_default()),
            None => self.last_word(byte),
        };
        word << (self.at % 8)
    }

    #[cold]
    fn last_word(&self, byte: usize) -> u64 {
        let mut word = [0; 8];
        let rest = self.data.get(byte..).unwrap_or_default();
        word[..rest.len()].copy_from_slice(rest);
        u64::from_be_bytes(word)
    }

    /// Read `n` bits, at most 32.
    #[inline(always)]
    pub fn get(&mut self, n: u32) -> u32 {
        let value = (self.window() >> 1 >> (63 - n)) as u32;
        self.at += n as usize;
        value
    }

    pub fn flag(&mut self) -> bool {
        self.get(1) != 0
    }

    pub fn skip(&mut self, n: usize) {
        self.at += n;
    }

    /// Move to the next byte of the data.
    pub fn align(&mut self) {
        self.at = self.at.next_multiple_of(8);
    }

    /// Bits before the end, or `None` beyond it.
    #[cfg(any(feature = "he_aac_dec", all(test, feature = "aac_enc")))]
    pub fn left(&self) -> Option<usize> {
        self.end.checked_sub(self.at)
    }

    pub fn over(&self) -> bool {
        self.at > self.end
    }

    /// Take the next `n` bits as a reader of their own.
    #[cfg(feature = "he_aac_dec")]
    pub fn split(&mut self, n: usize) -> Self {
        let part = Self {
            end: (self.at + n).min(self.end),
            ..*self
        };
        self.at += n;
        part
    }

    /// Walk a binary code tree. Negative entries are the complement of a
    /// symbol.
    #[cfg(feature = "he_aac_dec")]
    pub fn tree(&mut self, tree: &[[i16; 2]]) -> i32 {
        let mut node = 0;
        while node >= 0 {
            node = tree[node as usize][self.get(1) as usize];
        }
        i32::from(!node)
    }
}

// Codes up to this length need one lookup.
const FIRST: u32 = 9;

// Lookup by the next bits. Entries are the symbol and code length, or the
// place and size of a second table for longer codes.
struct Lookup {
    entries: Vec<u16>,
}

const LENGTH: u32 = 5;
const LONG: u16 = 31;

impl Lookup {
    fn new(codes: impl Iterator<Item = (u32, u32)> + Clone) -> Self {
        let mut entries = vec![0u16; 1 << FIRST];
        let longest = codes.clone().map(|(bits, _)| bits).max().unwrap_or(0);
        let rest = longest.saturating_sub(FIRST);
        for (symbol, (bits, code)) in codes.enumerate() {
            let entry = (symbol as u16) << LENGTH | bits as u16;
            if bits <= FIRST {
                let start = (code << (FIRST - bits)) as usize;
                entries[start..start + (1 << (FIRST - bits))].fill(entry);
                continue;
            }
            let prefix = (code >> (bits - FIRST)) as usize;
            if entries[prefix] == 0 {
                // Second tables follow the first in units of their size.
                let place = (entries.len() - (1 << FIRST)) >> rest;
                entries[prefix] = (place as u16) << LENGTH | LONG;
                entries.resize(entries.len() + (1 << rest), 0);
            }
            let table = (1 << FIRST) + (usize::from(entries[prefix] >> LENGTH) << rest);
            let tail = code & ((1 << (bits - FIRST)) - 1);
            let start = table + (tail << (longest - bits)) as usize;
            entries[start..start + (1 << (longest - bits))].fill(entry);
        }
        Self { entries }
    }
}

// Second tables of a codebook have the size for its longest code.
struct Code {
    lookup: Lookup,
    rest: u32,
}

impl Code {
    fn new(codes: impl Iterator<Item = (u32, u32)> + Clone) -> Self {
        let longest = codes.clone().map(|(bits, _)| bits).max().unwrap_or(0);
        Self {
            lookup: Lookup::new(codes),
            rest: longest.saturating_sub(FIRST),
        }
    }

    /// Symbol and length of the code at the top of the window.
    #[inline(always)]
    fn decode(&self, window: u64) -> (usize, u32) {
        let mut entry = self.lookup.entries[(window >> (64 - FIRST)) as usize];
        if entry & LONG == LONG {
            let table = (1 << FIRST) + (usize::from(entry >> LENGTH) << self.rest);
            let tail = (window << FIRST) >> 1 >> (63 - self.rest);
            entry = self.lookup.entries[table + tail as usize];
        }
        (usize::from(entry >> LENGTH), u32::from(entry & LONG))
    }
}

// A spectral codebook with the inverse quantized values of its tuples.
struct Spectral {
    code: Code,
    quads: Vec<[f32; 4]>,
    pairs: Vec<[f32; 2]>,
    signed: bool,
    escapes: bool,
}

/// Magnitudes from 0 to the largest that an escape can carry.
const LEVELS: usize = 8192;

struct Codebooks {
    spectral: Vec<Spectral>,
    scale: Code,
    power: Vec<f32>,
}

fn power(q: i32) -> f32 {
    let x = f64::from(q.abs()).powf(4. / 3.) as f32;
    if q < 0 { -x } else { x }
}

impl Spectral {
    // The 11 bits above the length hold a symbol and a sign count.
    // Pairs have up to 289 symbols and two signs, quads 81 and four.
    const fn symbol_bits(tuple: usize) -> u32 {
        if tuple == 4 { 8 } else { 9 }
    }

    fn new(book: &Book) -> Self {
        let offset = if book.signed { book.max } else { 0 };
        let radix = book.max + 1 + offset;
        let digit = |index: usize, place: u32| (index as i32 / radix.pow(place)) % radix - offset;
        let all = 0..book.bits.len();
        let (mut quads, mut pairs) = (Vec::new(), Vec::new());
        if book.tuple == 4 {
            quads.extend(all.map(|i| [3, 2, 1, 0].map(|p| power(digit(i, p)))));
        } else {
            pairs.extend(all.map(|i| [1, 0].map(|p| power(digit(i, p)))));
        }
        let codes = book.bits.iter().zip(book.codes);
        let mut code = Code::new(codes.map(|(&bits, &code)| (bits.into(), code.into())));
        if !book.signed {
            // Include sign bits in the length so the next lookup can start
            // before we fetch the tuple. Leave second-table links intact.
            let shift = Self::symbol_bits(book.tuple);
            for entry in &mut code.lookup.entries {
                let len = *entry & LONG;
                if len == LONG {
                    continue;
                }
                let symbol = *entry >> LENGTH;
                let values: &[f32] = if book.tuple == 4 {
                    &quads[usize::from(symbol)]
                } else {
                    &pairs[usize::from(symbol)]
                };
                let signs = values.iter().filter(|&&v| v != 0.).count() as u16;
                debug_assert!(symbol < 1 << shift && len + signs < LONG);
                *entry = ((symbol | signs << shift) << LENGTH) | (len + signs);
            }
        }
        Self {
            code,
            quads,
            pairs,
            signed: book.signed,
            escapes: book.max == 16,
        }
    }

    #[inline(always)]
    fn tuple<const N: usize>(&self, bits: &mut Bits, table: &[[f32; N]]) -> (usize, [f32; N]) {
        let window = bits.window();
        let (entry, length) = self.code.decode(window);
        bits.at += length as usize;
        let shift = Self::symbol_bits(N);
        let symbol = entry & ((1 << shift) - 1);
        let values = table[symbol];
        if self.signed {
            return (symbol, values);
        }
        let code = length - (entry >> shift) as u32;
        (symbol, signs(values, window << code))
    }
}

static CODEBOOKS: LazyLock<Codebooks> = LazyLock::new(|| {
    let scale = SCALE_BITS.iter().zip(&SCALE_CODE);
    Codebooks {
        spectral: BOOKS.iter().map(Spectral::new).collect(),
        scale: Code::new(scale.map(|(&bits, &code)| (bits.into(), code))),
        power: (0..LEVELS as i32).map(power).collect(),
    }
});

// Give each value that is not zero the sign of the next bit.
#[inline(always)]
fn signs<const N: usize>(values: [f32; N], mut window: u64) -> [f32; N] {
    values.map(|v| {
        let coded = u32::from(v != 0.);
        let sign = (window >> 63) as u32 & coded;
        window <<= coded;
        f32::from_bits(v.to_bits() ^ sign << 31)
    })
}

/// The codebooks, looked up once for each channel.
pub struct Coder(&'static Codebooks);

impl Coder {
    pub fn new() -> Self {
        Self(&CODEBOOKS)
    }

    /// Difference of two scalefactors, within ±60.
    pub fn scale(&self, bits: &mut Bits) -> i32 {
        let (symbol, length) = self.0.scale.decode(bits.window());
        bits.at += length as usize;
        symbol as i32 - 60
    }

    /// Decode coefficients with codebook 1 to 11 and multiply them. Returns
    /// `false` if an escape is too large.
    pub fn band(&self, bits: &mut Bits, book: u8, gain: f32, out: &mut [f32]) -> bool {
        let book = &self.0.spectral[usize::from(book) - 1];
        if !book.quads.is_empty() {
            for out in out.as_chunks_mut::<4>().0 {
                let (_, values) = book.tuple(bits, &book.quads);
                *out = values.map(|v| v * gain);
            }
            return true;
        }
        if !book.escapes {
            for out in out.as_chunks_mut::<2>().0 {
                let (_, values) = book.tuple(bits, &book.pairs);
                *out = values.map(|v| v * gain);
            }
            return true;
        }
        let mut good = true;
        for out in out.as_chunks_mut::<2>().0 {
            let (symbol, mut values) = book.tuple(bits, &book.pairs);
            // The tuple is a number with two digits from 0 to 16.
            if symbol >= 16 * 17 {
                good &= self.escape(bits, &mut values[0]);
            }
            if symbol % 17 == 16 {
                good &= self.escape(bits, &mut values[1]);
            }
            *out = values.map(|v| v * gain);
        }
        good
    }

    #[inline]
    fn escape(&self, bits: &mut Bits, value: &mut f32) -> bool {
        let window = bits.window();
        let extra = window.leading_ones();
        if extra > 8 {
            return false;
        }
        let count = extra + 4;
        let low = (window << (extra + 1)) >> (64 - count);
        bits.at += (extra + 1 + count) as usize;
        *value = self.0.power[(1 << count) + low as usize].copysign(*value);
        true
    }

    /// Add to the magnitude of a coefficient before the inverse
    /// quantization.
    pub fn pulse(&self, value: &mut f32, amount: u32, gain: f32) {
        if gain <= 0. {
            return;
        }
        let level = f64::from(value.abs() / gain).powf(0.75).round() as usize;
        let level = (level + amount as usize).min(LEVELS - 1);
        *value = (self.0.power[level] * gain).copysign(if *value > 0. { 1. } else { -1. });
    }
}

#[cfg(all(test, feature = "aac_enc"))]
mod tests {
    use super::*;
    use crate::aac::enc::bits::{Writer, put_band, put_scale};

    #[test]
    fn every_codeword_comes_back() {
        let coder = Coder::new();
        for (index, book) in BOOKS.iter().enumerate() {
            let radix = book.max + 1 + if book.signed { book.max } else { 0 };
            for symbol in 0..book.bits.len() as i32 {
                let q: Vec<i32> = (0..book.tuple as u32)
                    .rev()
                    .map(|place| {
                        let digit = symbol / radix.pow(place) % radix;
                        match (book.signed, digit, place % 2) {
                            (true, ..) => digit - book.max,
                            // Values from the escape range and both signs.
                            (_, 16, 0) => -8191,
                            (_, 16, _) => 4000 + symbol,
                            (_, _, 0) => digit,
                            _ => -digit,
                        }
                    })
                    .collect();
                let mut w = Writer::default();
                w.put(1, 3);
                put_band(&mut w, &q, index + 1);
                let used = w.bits();
                let data = w.finish();
                let mut bits = Bits::new(&data);
                bits.skip(3);
                let mut out = vec![0.; q.len()];
                assert!(coder.band(&mut bits, index as u8 + 1, 0.5, &mut out));
                assert_eq!(bits.at, used);
                let wanted: Vec<f32> = q.iter().map(|&q| 0.5 * power(q)).collect();
                assert_eq!(out, wanted, "book {}", index + 1);
            }
        }
        for delta in -60..=60 {
            let mut w = Writer::default();
            put_scale(&mut w, delta);
            let used = w.bits();
            let data = w.finish();
            let mut bits = Bits::new(&data);
            assert_eq!((coder.scale(&mut bits), bits.at), (delta, used));
        }
    }

    #[test]
    fn reading_beyond_the_end_gives_zeros() {
        let mut bits = Bits::new(&[0xff; 5]);
        assert_eq!((bits.get(7), bits.get(32)), (0x7f, u32::MAX));
        assert!(!bits.over());
        assert_eq!((bits.get(8), bits.get(32)), (0x80, 0));
        assert!(bits.over() && bits.left().is_none());
        bits.skip(1000);
        assert_eq!(bits.get(32), 0);
    }

    #[test]
    fn pulses_change_the_quantized_level() {
        let coder = Coder::new();
        for (level, amount) in [(0, 1), (1, 15), (-7, 3), (8000, 15)] {
            let mut value = power(level) * 0.37;
            coder.pulse(&mut value, amount, 0.37);
            let sign = if level > 0 { 1 } else { -1 };
            let wanted = power(level + sign * amount as i32) * 0.37;
            assert!((value / wanted - 1.).abs() < 1e-6, "{level} {amount}");
        }
    }
}

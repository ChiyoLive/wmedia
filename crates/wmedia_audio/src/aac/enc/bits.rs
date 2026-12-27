//! Huffman coding, sectioning and the bit writer.
use crate::aac::tables::{BOOKS, SCALE_BITS, SCALE_CODE};

/// Largest magnitude the escape code can carry.
pub const MAX_LEVEL: i32 = 8191;

/// Big-endian bit writer over a reused buffer.
#[derive(Default)]
pub struct Writer {
    bytes: Vec<u8>,
    pending: u64,
    count: u32,
}

impl Writer {
    /// Append the low `n` bits of `value`, at most 32.
    pub fn put(&mut self, value: u32, n: u32) {
        debug_assert!(n == 32 || value >> n == 0);
        self.pending = self.pending << n | u64::from(value);
        self.count += n;
        while self.count >= 8 {
            self.count -= 8;
            self.bytes.push((self.pending >> self.count) as u8);
        }
    }

    /// Bits written so far.
    pub fn bits(&self) -> usize {
        self.bytes.len() * 8 + self.count as usize
    }

    /// Pad to a byte, take the result and start over.
    pub fn finish(&mut self) -> Vec<u8> {
        if self.count > 0 {
            self.put(0, 8 - self.count);
        }
        self.clear();
        std::mem::take(&mut self.bytes)
    }

    fn clear(&mut self) {
        self.pending = 0;
        self.count = 0;
    }
}

/// Price of a codebook that cannot represent a band.
pub const UNUSABLE: u32 = u32::MAX / 4;

/// Code length of a scalefactor difference within ±60.
pub fn scale_bits(delta: i32) -> u32 {
    SCALE_BITS[(delta + 60) as usize].into()
}

fn escape_bits(v: i32) -> u32 {
    if v < 16 { 0 } else { 2 * v.ilog2() - 3 }
}

/// Complete code lengths per tuple, with the two codebooks of equal range
/// packed into one word: the odd one in the low half.
pub struct Lengths {
    pair: [Vec<u32>; 6],
}

// Codebooks 2n+1 and 2n+2 share their tuple size and range.
fn radix(pair: usize) -> usize {
    [3, 3, 9, 8, 13, 17][pair]
}

impl Lengths {
    pub fn new() -> Self {
        let pack = |pair: usize| {
            let first = &BOOKS[2 * pair];
            (0..first.bits.len())
                .map(|index| {
                    let mut signs = 0;
                    let mut rest = index;
                    for _ in 0..first.tuple {
                        signs += u32::from(rest % radix(pair) != 0);
                        rest /= radix(pair);
                    }
                    let one = |b: usize| {
                        BOOKS.get(b).map_or(0, |b| {
                            u32::from(b.bits[index]) + if b.signed { 0 } else { signs }
                        })
                    };
                    one(2 * pair) | one(2 * pair + 1) << 16
                })
                .collect()
        };
        Self {
            pair: std::array::from_fn(pack),
        }
    }

    // Lengths for the codebooks 2 * pair + 1 and 2 * pair + 2.
    fn measure(&self, q: &[i32], pair: usize) -> [u32; 2] {
        let table = &self.pair[pair][..];
        let r = radix(pair) as i32;
        let mut sum = 0;
        match pair {
            0 => {
                for q in q.as_chunks::<4>().0 {
                    let i = (((q[0] + 1) * 3 + q[1] + 1) * 3 + q[2] + 1) * 3 + q[3] + 1;
                    sum += table[i as usize];
                }
            }
            1 => {
                for q in q.as_chunks::<4>().0 {
                    let i = ((q[0].abs() * 3 + q[1].abs()) * 3 + q[2].abs()) * 3 + q[3].abs();
                    sum += table[i as usize];
                }
            }
            2 => {
                for q in q.as_chunks::<2>().0 {
                    sum += table[((q[0] + 4) * r + q[1] + 4) as usize];
                }
            }
            3 | 4 => {
                for q in q.as_chunks::<2>().0 {
                    sum += table[(q[0].abs() * r + q[1].abs()) as usize];
                }
            }
            _ => {
                for q in q.as_chunks::<2>().0 {
                    let (a, b) = (q[0].abs(), q[1].abs());
                    sum += table[(a.min(16) * r + b.min(16)) as usize];
                    sum += escape_bits(a) + escape_bits(b);
                }
            }
        }
        [sum & 0xffff, sum >> 16]
    }

    /// Bits for one band with the smallest suitable codebook.
    pub fn tight(&self, q: &[i32], max: i32) -> u32 {
        let pair = tightest(max);
        let [a, b] = self.measure(q, pair);
        if pair == 5 { a } else { a.min(b) }
    }

    /// Bits for an all-zero band of `width` coefficients inside a section,
    /// including the repeated scalefactor. Codebook 0 takes none.
    pub fn zeros(&self, width: u32) -> [u32; 12] {
        std::array::from_fn(|c| match c {
            0 => 0,
            _ => {
                let book = &BOOKS[c - 1];
                let middle = if book.signed { book.bits.len() / 2 } else { 0 };
                1 + width / book.tuple as u32 * u32::from(book.bits[middle])
            }
        })
    }

    /// Bits for one band with every codebook 1 to 11, or [`UNUSABLE`].
    pub fn all(&self, q: &[i32], max: i32) -> [u32; 12] {
        let mut out = [UNUSABLE; 12];
        for pair in tightest(max)..6 {
            let [a, b] = self.measure(q, pair);
            out[2 * pair + 1] = a;
            if pair < 5 {
                out[2 * pair + 2] = b;
            }
        }
        out
    }
}

fn tightest(max: i32) -> usize {
    match max {
        0..=1 => 0,
        2 => 1,
        3..=4 => 2,
        5..=7 => 3,
        8..=12 => 4,
        _ => 5,
    }
}

/// Write one band. `book` is 1 to 11 and must cover the values.
pub fn put_band(w: &mut Writer, q: &[i32], book: usize) {
    let radix = radix((book - 1) / 2) as i32;
    let book = &BOOKS[book - 1];
    for q in q.chunks_exact(book.tuple) {
        let index = q.iter().fold(0, |i, &v| {
            i * radix
                + if book.signed {
                    v + book.max
                } else {
                    v.abs().min(book.max)
                }
        }) as usize;
        w.put(book.codes[index].into(), book.bits[index].into());
        if book.signed {
            continue;
        }
        for &v in q {
            if v != 0 {
                w.put((v < 0).into(), 1);
            }
        }
        if book.max == 16 {
            for v in q.iter().map(|v| v.abs()).filter(|&v| v >= 16) {
                let n = v.ilog2();
                w.put((1 << (n - 3)) - 2, n - 3);
                w.put(v as u32 - (1 << n), n);
            }
        }
    }
}

/// Write a scalefactor difference.
pub fn put_scale(w: &mut Writer, delta: i32) {
    let i = (delta + 60) as usize;
    w.put(SCALE_CODE[i], SCALE_BITS[i].into());
}

/// Assign codebooks to the bands of one window group so that sections and
/// coefficients take the fewest bits. `cost[b][0]` is the price of skipping
/// band `b`. Returns the bits used, including section headers.
pub fn sections(cost: &[[u32; 12]], short: bool, books: &mut [u8]) -> u32 {
    let (length_bits, escape) = if short { (3, 7) } else { (5, 31) };
    let mut from = [[0u8; 12]; 64];
    // Every state is a codebook and the band before continues or switches.
    let mut state = [UNUSABLE; 12];
    let mut best = 0;
    let mut best_book = 0;
    for (b, cost) in cost.iter().enumerate() {
        let open = best + 4 + length_bits;
        let mut next = [0; 12];
        for c in 0..12 {
            let stay = b > 0 && state[c] <= open;
            from[b][c] = if stay { c as u8 } else { best_book };
            next[c] = ((if stay { state[c] } else { open }) + cost[c]).min(UNUSABLE);
        }
        state = next;
        best_book = (0..12).min_by_key(|&c| state[c]).unwrap_or(0) as u8;
        best = state[usize::from(best_book)];
    }
    let mut book = best_book;
    for b in (0..cost.len()).rev() {
        books[b] = book;
        book = from[b][usize::from(book)];
    }
    // A long section needs extra length fields, which the search ignores.
    let runs = books[..cost.len()].chunk_by(|a, b| a == b);
    best + runs
        .map(|r| r.len() as u32 / escape * length_bits)
        .sum::<u32>()
}

/// Write the section headers of one window group.
pub fn put_sections(w: &mut Writer, books: &[u8], short: bool) {
    let (length_bits, escape) = if short { (3, 7) } else { (5, 31) };
    for run in books.chunk_by(|a, b| a == b) {
        w.put(run[0].into(), 4);
        let mut n = run.len() as u32;
        while n >= escape {
            w.put(escape, length_bits);
            n -= escape;
        }
        w.put(n, length_bits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codebooks_are_complete_prefix_codes() {
        let complete = |codes: &[(u32, u32)]| {
            let mut left: Vec<(u64, u64)> = codes
                .iter()
                .map(|&(bits, code)| {
                    assert!(code >> bits == 0);
                    let start = u64::from(code) << (32 - bits);
                    (start, start + (1 << (32 - bits)))
                })
                .collect();
            left.sort_unstable();
            // The codewords tile the whole range without overlap.
            assert_eq!((left[0].0, left[left.len() - 1].1), (0, 1 << 32));
            assert!(left.windows(2).all(|w| w[0].1 == w[1].0));
        };
        for b in &BOOKS {
            let codes = b.bits.iter().zip(b.codes);
            complete(
                &codes
                    .map(|(&n, &c)| (n.into(), c.into()))
                    .collect::<Vec<_>>(),
            );
        }
        let codes = SCALE_BITS.iter().zip(&SCALE_CODE);
        complete(&codes.map(|(&n, &c)| (n.into(), c)).collect::<Vec<_>>());
    }

    #[test]
    fn measured_lengths_equal_written_bits() {
        let lengths = Lengths::new();
        let mut s = 1u32;
        for range in [1, 2, 4, 7, 12, 15, 16, 17, 31, 32, 200, MAX_LEVEL] {
            let q: Vec<i32> = (0..32)
                .map(|_| {
                    s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                    (s >> 8) as i32 % (range + 1) * if s >> 31 == 0 { 1 } else { -1 }
                })
                .collect();
            let max = q.iter().map(|v| v.abs()).max().unwrap();
            let all = lengths.all(&q, max);
            for (book, &bits) in all.iter().enumerate().skip(1) {
                if bits < UNUSABLE {
                    let mut w = Writer::default();
                    put_band(&mut w, &q, book);
                    assert_eq!(w.bits(), bits as usize, "book {book}, range {range}");
                }
            }
            assert!(lengths.tight(&q, max) >= *all[1..].iter().min().unwrap());
        }
    }

    #[test]
    fn sections_are_optimal_and_cost_what_they_claim() {
        // Compare with an exhaustive search over two codebooks.
        let mut s = 7u32;
        for round in 0..200 {
            let n = 1 + round % 9;
            let cost: Vec<[u32; 12]> = (0..n)
                .map(|_| {
                    let mut c = [UNUSABLE; 12];
                    for v in &mut c[..2] {
                        s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                        *v = s >> 27;
                    }
                    c
                })
                .collect();
            let price = |books: &[u8]| {
                let coefficients: u32 = books
                    .iter()
                    .zip(&cost)
                    .map(|(&b, c)| c[usize::from(b)])
                    .sum();
                let mut w = Writer::default();
                put_sections(&mut w, books, false);
                coefficients + w.bits() as u32
            };
            let mut books = vec![0; n];
            let bits = sections(&cost, false, &mut books);
            assert_eq!(bits, price(&books));
            let best = (0..1u32 << n)
                .map(|m| price(&(0..n).map(|i| (m >> i & 1) as u8).collect::<Vec<_>>()))
                .min();
            assert_eq!(Some(bits), best);
        }
        let mut books = [0; 49];
        let bits = sections(&[[0; 12]; 49], false, &mut books);
        assert_eq!(bits, 4 + 5 + 5);
    }
}

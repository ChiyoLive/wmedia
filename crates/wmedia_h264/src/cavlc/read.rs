//! Reading of the syntax that the parent module writes. The lookup tables are
//! derived from the code tables at compile time.
use super::{INTER_CBP, tables};
use crate::{Error, bits::BitReader};

const fn inverse(code: [u8; 48]) -> [u8; 48] {
    let mut pattern = [0; 48];
    let mut i = 0;
    while i < 48 {
        pattern[code[i] as usize] = i as u8;
        i += 1;
    }
    pattern
}

fn pattern(r: &mut BitReader<'_>, table: &[u8; 48]) -> Result<u8, Error> {
    let code = r.ue()?;
    table.get(code as usize).copied().ok_or(Error::Range)
}

/// Read the coded block pattern of Intra4x4 and Intra8x8 macroblocks.
pub fn read_intra_pattern(r: &mut BitReader<'_>) -> Result<u8, Error> {
    const PATTERN: [u8; 48] = inverse(tables::INTRA_CBP);
    pattern(r, &PATTERN)
}

/// Read the coded block pattern of inter macroblocks.
pub fn read_inter_pattern(r: &mut BitReader<'_>) -> Result<u8, Error> {
    const PATTERN: [u8; 48] = inverse(INTER_CBP);
    pattern(r, &PATTERN)
}

/// Nonzero coefficients of one block, starting with the highest frequency.
#[derive(Clone, Copy, Debug, Default)]
pub struct Levels {
    /// Values, of which only the first ones up to the count are valid.
    pub level: [i32; 16],
    /// Scan position of each value.
    pub position: [u8; 16],
}

// A code is found by its leading zeros and the three bits behind the first
// one. No code has more bits than that. Entries hold the symbol and the
// length, which is zero for invalid codes.
const fn tokens(codes: &[(u8, u8)]) -> [(u8, u8); 128] {
    let mut table = [(0, 0); 128];
    let mut i = 0;
    while i < 128 {
        let bits = (8 | (i as u32 & 7)) << 28 >> (i >> 3);
        let mut symbol = 0;
        while symbol < codes.len() {
            let (code, length) = codes[symbol];
            if length > 0 && bits >> (32 - length) == code as u32 {
                table[i] = (symbol as u8, length);
            }
            symbol += 1;
        }
        i += 1;
    }
    table
}

const TOKEN: [[(u8, u8); 128]; 4] = [
    tokens(tables::TOKEN[0]),
    tokens(tables::TOKEN[1]),
    tokens(tables::TOKEN[2]),
    tokens(tables::TOKEN[4]),
];

// Direct lookup of codes with at most log2(N) bits.
const fn direct<const N: usize>(codes: &[(u8, u8)]) -> [(u8, u8); N] {
    let width = N.trailing_zeros();
    let mut table = [(0, 0); N];
    let mut symbol = 0;
    while symbol < codes.len() {
        let (code, length) = codes[symbol];
        let spare = width - length as u32;
        let mut i = 0;
        while i < 1 << spare {
            table[((code as usize) << spare) + i] = (symbol as u8, length);
            i += 1;
        }
        symbol += 1;
    }
    table
}

const FIRST_ZEROS: [(u8, u8); 512] = direct(tables::ZEROS[0]);
const ZEROS: [[(u8, u8); 64]; 14] = {
    let mut all = [[(0, 0); 64]; 14];
    let mut i = 0;
    while i < 14 {
        all[i] = direct(tables::ZEROS[i + 1]);
        i += 1;
    }
    all
};
const CHROMA_ZEROS: [[(u8, u8); 8]; 3] = [
    direct(tables::CHROMA_ZEROS[0]),
    direct(tables::CHROMA_ZEROS[1]),
    direct(tables::CHROMA_ZEROS[2]),
];
const RUN: [[(u8, u8); 8]; 6] = {
    let mut all = [[(0, 0); 8]; 6];
    let mut i = 0;
    while i < 6 {
        all[i] = direct(tables::RUN[i]);
        i += 1;
    }
    all
};

#[inline]
fn symbol(r: &mut BitReader<'_>, (symbol, length): (u8, u8)) -> Result<usize, Error> {
    if length == 0 {
        return Err(Error::Range);
    }
    r.skip(length.into())?;
    Ok(symbol.into())
}

/// Read 16 luma, 15 chroma AC or four chroma DC coefficients. `nc` is the
/// predicted nonzero count, ignored for chroma DC. Returns TotalCoeff.
#[inline]
pub fn read_residual(
    r: &mut BitReader<'_>,
    size: usize,
    nc: u8,
    out: &mut Levels,
) -> Result<u8, Error> {
    let bits = r.peek();
    let entry = |table: &[(u8, u8); 128]| {
        let zeros = (bits | 1).leading_zeros().min(15);
        table[(zeros * 8 + ((bits << zeros) >> 28 & 7)) as usize]
    };
    let token = match (size, nc) {
        (4, _) => entry(&TOKEN[3]),
        (_, 0..=1) => entry(&TOKEN[0]),
        (_, 2..=3) => entry(&TOKEN[1]),
        (_, 4..=7) => entry(&TOKEN[2]),
        _ => match (bits >> 26) as u8 {
            3 => (0, 6),
            code => (code + 4, 6),
        },
    };
    let token = symbol(r, token)?;
    if token == 0 {
        return Ok(0);
    }
    coefficients(r, size, token, out)
}

fn coefficients(
    r: &mut BitReader<'_>,
    size: usize,
    token: usize,
    out: &mut Levels,
) -> Result<u8, Error> {
    let (total, trailing) = (token / 4, token % 4);
    if total > size || trailing > total {
        return Err(Error::Range);
    }
    let signs = r.bits(trailing as u8)?;
    for (i, level) in out.level[..trailing].iter_mut().enumerate() {
        *level = 1 - 2 * (signs >> (trailing - 1 - i) & 1) as i32;
    }
    let mut suffix = u32::from(total > 10 && trailing < 3);
    for (i, level) in out.level[..total].iter_mut().enumerate().skip(trailing) {
        let bits = r.peek();
        let prefix = bits.leading_zeros();
        // Longer prefixes need more than 32 bits and exceed every level that
        // 8-bit video can have.
        if prefix > 17 {
            return Err(Error::Range);
        }
        let mut width = suffix;
        let mut code = prefix.min(15) << suffix;
        if prefix == 14 && suffix == 0 {
            width = 4;
        } else if prefix >= 15 {
            width = prefix - 3;
            if suffix == 0 {
                code += 15;
            }
            if prefix >= 16 {
                code += (1 << (prefix - 3)) - 4096;
            }
        }
        r.skip(prefix as usize + 1)?;
        code += r.bits(width as u8)?;
        if i == trailing && trailing < 3 {
            code += 2;
        }
        let magnitude = (code >> 1) + 1;
        *level = if code & 1 == 0 {
            magnitude as i32
        } else {
            -(magnitude as i32)
        };
        suffix = suffix.max(1);
        if suffix < 6 && magnitude > 3 << (suffix - 1) {
            suffix += 1;
        }
    }
    let mut left = if total == size {
        0
    } else {
        let bits = r.peek() as usize;
        let entry = match (size, total) {
            (4, _) => CHROMA_ZEROS[total - 1][bits >> 29],
            (_, 1) => FIRST_ZEROS[bits >> 23],
            _ => ZEROS[total - 2][bits >> 26],
        };
        symbol(r, entry)?
    };
    let mut position = total + left;
    if position > size {
        return Err(Error::Range);
    }
    for slot in &mut out.position[..total - 1] {
        position -= 1;
        *slot = position as u8;
        if left > 0 {
            let bits = r.peek();
            let run = match RUN.get(left - 1) {
                Some(table) => symbol(r, table[(bits >> 29) as usize])?,
                None if bits >> 29 != 0 => {
                    r.skip(3)?;
                    7 - (bits >> 29) as usize
                }
                None => {
                    let zeros = bits.leading_zeros() as usize;
                    r.skip(zeros + 1)?;
                    zeros + 4
                }
            };
            left = left.checked_sub(run).ok_or(Error::Range)?;
            position -= run;
        }
    }
    out.position[total - 1] = left as u8;
    Ok(total as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bits::BitWriter,
        cavlc::{inter_pattern, intra_pattern, residual},
    };

    #[test]
    fn every_token_is_found() {
        for (table, codes) in TOKEN.iter().zip([0, 1, 2, 4].map(|i| tables::TOKEN[i])) {
            for (symbol, &(code, length)) in codes.iter().enumerate().filter(|(_, c)| c.1 > 0) {
                let bits = u32::from(code) << (32 - length);
                for tail in [0, u32::MAX >> length] {
                    let bits = bits | tail;
                    let zeros = (bits | 1).leading_zeros().min(15);
                    let i = zeros * 8 + ((bits << zeros) >> 28 & 7);
                    // The all-zero code may continue with any number of zeros.
                    assert_eq!(table[i as usize], (symbol as u8, length));
                }
            }
        }
    }

    #[test]
    fn written_blocks_are_read_back() {
        let mut state = 7u32;
        let mut random = |n: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) % n
        };
        let mut levels = Levels::default();
        for round in 0..40_000 {
            let size = [16, 15, 4][round % 3];
            let nc = random(17) as u8;
            let density = 1 + random(16);
            let magnitude = [1, 2, 10, 300, 2063][random(5) as usize];
            let mut block = [0i32; 16];
            for v in &mut block[..size] {
                if random(16) < density {
                    let n = 1 + random(magnitude) as i32;
                    *v = if random(2) == 0 { n } else { -n };
                }
            }
            let mut w = BitWriter::default();
            let total = residual(&mut w, &block[..size], nc).unwrap();
            let length = w.bit_len();
            let bytes = w.finish_rbsp();
            let mut r = BitReader::new(&bytes);
            assert_eq!(read_residual(&mut r, size, nc, &mut levels), Ok(total));
            assert_eq!(r.position(), length);
            let mut read = [0; 16];
            for i in 0..usize::from(total) {
                read[usize::from(levels.position[i])] = levels.level[i];
            }
            assert_eq!(read, block);
        }
    }

    #[test]
    fn random_bits_never_leave_the_block() {
        let mut levels = Levels::default();
        let mut state = 1u64;
        for round in 0..200_000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let bytes = (state ^ state >> 31).to_be_bytes();
            let bytes = [bytes, state.to_le_bytes(), bytes].concat();
            let size = [16, 15, 4][round % 3];
            let mut r = BitReader::new(&bytes[..1 + round % 24]);
            if let Ok(total) = read_residual(&mut r, size, (round % 17) as u8, &mut levels) {
                let used = &levels.position[..usize::from(total)];
                assert!(used.iter().all(|&p| usize::from(p) < size));
                assert!(used.windows(2).all(|w| w[0] > w[1]));
            }
        }
    }

    #[test]
    fn patterns_are_read_back() {
        for pattern in 0..48 {
            let mut w = BitWriter::default();
            intra_pattern(&mut w, pattern).unwrap();
            inter_pattern(&mut w, pattern).unwrap();
            let bytes = w.finish_rbsp();
            let mut r = BitReader::new(&bytes);
            assert_eq!(read_intra_pattern(&mut r), Ok(pattern));
            assert_eq!(read_inter_pattern(&mut r), Ok(pattern));
        }
        let mut w = BitWriter::default();
        w.ue(48);
        let bytes = w.finish_rbsp();
        assert_eq!(
            read_inter_pattern(&mut BitReader::new(&bytes)),
            Err(Error::Range)
        );
    }
}

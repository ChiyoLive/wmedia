//! Intra and inter coded block patterns and residual syntax (ITU-T H.264 §9.2).
mod read;
mod tables;
use crate::{Error, bits::BitWriter};
pub use read::{Levels, read_inter_pattern, read_intra_pattern, read_residual};

/// Write the mapped Exp-Golomb value for an Intra4x4 coded block pattern.
pub fn intra_pattern(w: &mut BitWriter, pattern: u8) -> Result<(), Error> {
    let code = tables::INTRA_CBP
        .get(usize::from(pattern))
        .ok_or(Error::Range)?;
    w.ue((*code).into());
    Ok(())
}

// H.264 Table 9-4.
const INTER_CBP: [u8; 48] = [
    0, 2, 3, 7, 4, 8, 17, 13, 5, 18, 9, 14, 10, 15, 16, 11, 1, 32, 33, 36, 34, 37, 44, 40, 35, 45,
    38, 41, 39, 42, 43, 19, 6, 24, 25, 20, 26, 21, 46, 28, 27, 47, 22, 29, 23, 30, 31, 12,
];

/// Map an inter coded block pattern to codeNum (H.264 Table 9-4).
pub fn inter_pattern(w: &mut BitWriter, pattern: u8) -> Result<(), Error> {
    let code = INTER_CBP.get(usize::from(pattern)).ok_or(Error::Range)?;
    w.ue((*code).into());
    Ok(())
}

/// Encode 16 luma, 15 chroma AC or four chroma DC coefficients in scan order.
/// nC is the predicted nonzero count, ignored for chroma DC. Returns TotalCoeff.
/// A range error invalidates the partially written slice.
pub fn residual(w: &mut BitWriter, scan: &[i32], nc: u8) -> Result<u8, Error> {
    let context = match scan.len() {
        4 => 4,
        15 | 16 => match nc {
            0..=1 => 0,
            2..=3 => 1,
            4..=7 => 2,
            _ => 3,
        },
        _ => return Err(Error::Range),
    };
    // A zero block or a single ±1 at scan position zero needs no
    // position list, level code or run_before. Keep the lengths constant
    // so the compiler can compare each tail in a few loads.
    let first = scan[0];
    if first.unsigned_abs() <= 1
        && match scan.len() {
            4 => scan[1..] == [0; 3],
            15 => scan[1..] == [0; 14],
            _ => scan[1..] == [0; 15],
        }
    {
        if first == 0 {
            vlc(w, tables::TOKEN[context][0])?;
            return Ok(0);
        }
        // TotalCoeff = TrailingOnes = 1. Append the sign and the
        // total_zeros = 0 code to coeff_token in the same write.
        let (token, width) = tables::TOKEN[context][5];
        let (zeros, n) = if context == 4 {
            tables::CHROMA_ZEROS[0][0]
        } else {
            tables::ZEROS[0][0]
        };
        let signed = (u32::from(token) << 1) | u32::from(first < 0);
        w.bits((signed << n) | u32::from(zeros), width + 1 + n)?;
        return Ok(1);
    }
    let mut positions = [0u8; 16];
    let mut total = 0;
    for (i, &v) in scan.iter().enumerate() {
        // The input has at most 16 coefficients. Zeroes leave the slot
        // available for the next nonzero, without a data-dependent branch.
        positions[total] = i as u8;
        total += usize::from(v != 0);
    }
    let mut levels = positions[..total]
        .iter()
        .rev()
        .map(|&i| scan[usize::from(i)]);
    let trailing = levels
        .clone()
        .take(3)
        .take_while(|x| x.unsigned_abs() == 1)
        .count();
    vlc(w, tables::TOKEN[context][4 * total + trailing])?;
    if total == 0 {
        return Ok(0);
    }
    for v in levels.by_ref().take(trailing) {
        w.flag(v < 0);
    }
    let mut suffix = u8::from(total > 10 && trailing < 3);
    for (i, v) in levels.enumerate() {
        let magnitude = v.unsigned_abs();
        if magnitude > 2063 {
            return Err(Error::Range);
        }
        let mut code = 2 * (magnitude - 1) + u32::from(v < 0);
        if i == 0 && trailing < 3 {
            code -= 2;
        }
        level(w, code, suffix)?;
        suffix = suffix.max(1);
        if suffix < 6 && magnitude > (3 << (suffix - 1)) {
            suffix += 1;
        }
    }
    let mut left = usize::from(positions[total - 1]) + 1 - total;
    if total < scan.len() {
        let zeros = if scan.len() == 4 {
            &tables::CHROMA_ZEROS[..]
        } else {
            &tables::ZEROS[..]
        };
        vlc(w, zeros[total - 1][left])?;
    }
    for pair in positions[..total].windows(2).rev() {
        if left == 0 {
            break;
        }
        let run = usize::from(pair[1] - pair[0] - 1);
        vlc(w, tables::RUN[left.min(7) - 1][run])?;
        left -= run;
    }
    Ok(total as u8)
}

fn vlc(w: &mut BitWriter, (code, len): (u8, u8)) -> Result<(), Error> {
    w.bits(u32::from(code), len)
}

fn level(w: &mut BitWriter, code: u32, suffix: u8) -> Result<(), Error> {
    let prefix = code >> suffix;
    if prefix < 14 || (prefix == 14 && suffix != 0) {
        let marker = 1 << suffix;
        w.bits(marker | (code & (marker - 1)), prefix as u8 + 1 + suffix)
    } else if suffix == 0 && code < 30 {
        w.bits(16 | (code - 14), 19)
    } else {
        let offset = if suffix == 0 { 30 } else { 15 << suffix };
        let tail = code - offset;
        if tail >= 4096 {
            return Err(Error::Range);
        }
        w.bits(4096 + tail, 28)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn combined_level_matches_separate_prefix_and_suffix() {
        for suffix in 0..=6 {
            let mut actual = BitWriter::default();
            let mut expected = BitWriter::default();
            // Both signs through the largest accepted magnitude, 2063.
            for code in 0..=4125 {
                let prefix = code >> suffix;
                let (zeros, bits, tail) = if prefix < 14 || (prefix == 14 && suffix != 0) {
                    (prefix, suffix, code & ((1 << suffix) - 1))
                } else if suffix == 0 && code < 30 {
                    (14, 4, code - 14)
                } else {
                    (15, 12, code - if suffix == 0 { 30 } else { 15 << suffix })
                };
                expected.bits(1, zeros as u8 + 1).unwrap();
                expected.bits(tail, bits).unwrap();
                level(&mut actual, code, suffix).unwrap();
            }
            assert_eq!(actual.finish_rbsp(), expected.finish_rbsp());
        }
    }

    #[test]
    fn first_position_shortcut_matches_individual_syntax_elements() {
        for len in [4, 15, 16] {
            for (nc, group) in [(0, 0), (2, 1), (4, 2), (8, 3), (255, 3)] {
                let context = if len == 4 { 4 } else { group };
                let mut actual = BitWriter::default();
                let mut expected = BitWriter::default();
                for first in [0, 1, -1, 1, 0, -1] {
                    let mut block = [0; 16];
                    block[0] = first;
                    let total = u8::from(first != 0);
                    assert_eq!(residual(&mut actual, &block[..len], nc), Ok(total));
                    vlc(
                        &mut expected,
                        tables::TOKEN[context][5 * usize::from(total)],
                    )
                    .unwrap();
                    if first != 0 {
                        expected.flag(first < 0);
                        let code = if len == 4 {
                            tables::CHROMA_ZEROS[0][0]
                        } else {
                            tables::ZEROS[0][0]
                        };
                        vlc(&mut expected, code).unwrap();
                    }
                    assert_eq!(actual.bit_len(), expected.bit_len());
                }
                assert_eq!(actual.finish_rbsp(), expected.finish_rbsp());
            }
        }
    }

    #[test]
    fn empty_and_trailing_one() {
        let mut w = BitWriter::default();
        assert_eq!(residual(&mut w, &[0; 16], 0), Ok(0));
        let mut block = [0; 16];
        block[0] = -1;
        assert_eq!(residual(&mut w, &block, 0), Ok(1));
        assert_eq!(w.finish_rbsp(), [0b10111100]);
        assert_eq!(
            residual(&mut BitWriter::default(), &[i32::MIN; 4], 0),
            Err(Error::Range)
        );
    }
}

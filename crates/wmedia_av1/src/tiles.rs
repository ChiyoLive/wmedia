//! Tiles, clauses 5.9.15 and 5.11 of the specification.
use crate::{Bits, Error, below};
#[cfg(feature = "decode")]
use std::ops::RangeInclusive;

/// How a picture is divided into tiles.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Tiles {
    /// Width of each column in superblocks.
    pub widths: Vec<u16>,
    /// Height of each row in superblocks.
    pub heights: Vec<u16>,
    /// The tile whose probabilities later pictures can continue.
    pub context: u16,
    // Bits for the number of a tile.
    number_bits: u8,
    // Bytes for the size of a tile.
    size_bytes: usize,
}

/// Most columns and most rows.
const MOST: u32 = 64;

/// The smallest shift that makes `unit` at least as large as `target`.
fn shift(unit: u32, target: u32) -> u8 {
    let mut shift = 0;
    while unit << shift < target {
        shift += 1;
    }
    shift
}

impl Tiles {
    /// Read the division of a picture with this many columns and rows of
    /// superblocks.
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        [columns, rows]: [u32; 2],
        large_blocks: bool,
    ) -> Result<Self, Error> {
        // A tile has at most 4096 columns and 4096x2304 samples.
        let block = if large_blocks { 7 } else { 6 };
        let most_wide = 4096 >> block;
        let most_area = (4096 * 2304) >> (2 * block);
        let least_columns = shift(most_wide, columns);
        let least = least_columns.max(shift(most_area, rows * columns));
        let (widths, heights, shifts);
        if bits.flag()? {
            let (all, column_shift) = even(bits, columns, least_columns)?;
            widths = all;
            let least_rows = least.saturating_sub(column_shift);
            let (all, row_shift) = even(bits, rows, least_rows)?;
            heights = all;
            shifts = column_shift + row_shift;
        } else {
            widths = uneven(bits, columns, most_wide)?;
            let area = match least {
                0 => rows * columns,
                _ => (rows * columns) >> (least + 1),
            };
            let widest = widths.iter().copied().max().unwrap_or(1);
            heights = uneven(bits, rows, (area / u32::from(widest)).max(1))?;
            shifts = shift(1, widths.len() as u32) + shift(1, heights.len() as u32);
        }
        let mut tiles = Self {
            widths,
            heights,
            context: 0,
            number_bits: shifts,
            size_bytes: 0,
        };
        if shifts > 0 {
            tiles.context = bits.bits(shifts)? as u16;
            tiles.size_bytes = bits.bits(2)? as usize + 1;
            if usize::from(tiles.context) >= tiles.count() {
                return Err(Error::Range);
            }
        }
        Ok(tiles)
    }

    /// Number of tiles.
    pub fn count(&self) -> usize {
        self.widths.len() * self.heights.len()
    }

    #[cfg(feature = "decode")]
    /// Read a group of tiles. Returns their numbers and data.
    pub(crate) fn group<'a>(
        &self,
        data: &'a [u8],
    ) -> Result<(RangeInclusive<usize>, Vec<&'a [u8]>), Error> {
        let mut bits = Bits::new(data);
        let mut range = 0..=self.count() - 1;
        if self.count() > 1 && bits.flag()? {
            let first = bits.bits(self.number_bits)? as usize;
            let last = bits.bits(self.number_bits)? as usize;
            if first > last || last >= self.count() {
                return Err(Error::Range);
            }
            range = first..=last;
        }
        bits.align_zero()?;
        let mut rest = bits.rest().ok_or(Error::Truncated)?;
        let mut tiles = Vec::with_capacity(range.clone().count());
        // The last tile fills the rest.
        for _ in 1..range.clone().count() {
            let (size, behind) = rest
                .split_at_checked(self.size_bytes)
                .ok_or(Error::Truncated)?;
            // The lowest byte comes first.
            let size = size
                .iter()
                .rev()
                .fold(0, |all, &b| all << 8 | usize::from(b));
            let (tile, behind) = behind.split_at_checked(size + 1).ok_or(Error::Truncated)?;
            tiles.push(tile);
            rest = behind;
        }
        if rest.is_empty() {
            return Err(Error::Truncated);
        }
        tiles.push(rest);
        Ok((range, tiles))
    }
}

/// Tiles of the same size, except for the last one. Also returns the
/// logarithm of their number, which can be larger than what is needed.
fn even(bits: &mut Bits<'_>, blocks: u32, least: u8) -> Result<(Vec<u16>, u8), Error> {
    let most = shift(1, blocks.min(MOST));
    let mut count = least;
    while count < most && bits.flag()? {
        count += 1;
    }
    let size = (blocks + (1 << count) - 1) >> count;
    let starts = (0..blocks).step_by(size as usize);
    let sizes: Vec<_> = starts.map(|at| size.min(blocks - at) as u16).collect();
    if sizes.len() > MOST as usize {
        return Err(Error::Range);
    }
    Ok((sizes, count))
}

/// Tiles that each have a size.
fn uneven(bits: &mut Bits<'_>, blocks: u32, most: u32) -> Result<Vec<u16>, Error> {
    let mut sizes = Vec::new();
    let mut left = blocks;
    while left > 0 {
        if sizes.len() == MOST as usize {
            return Err(Error::Range);
        }
        let size = below(bits, left.min(most))? + 1;
        sizes.push(size as u16);
        left -= size;
    }
    Ok(sizes)
}

#[cfg(feature = "decode")]
#[test]
fn tiles_have_sizes_and_groups() {
    // 1920x1080 with blocks of 64 samples and two flags for more columns.
    let mut bits = Bits::new(&[0b1110_0010, 0b1000_0000]);
    let tiles = Tiles::read(&mut bits, [30, 17], false).unwrap();
    assert_eq!(tiles.widths, [8, 8, 8, 6]);
    assert_eq!(tiles.heights, [17]);
    assert_eq!((tiles.context, tiles.size_bytes), (1, 2));
    // Tiles 1 to 3, of which the last one has no size.
    let group = [0b1011_1000, 1, 0, 5, 6, 0, 0, 7, 8, 9];
    let (range, data) = tiles.group(&group).unwrap();
    assert_eq!(range, 1..=3);
    assert_eq!(data, [&[5, 6][..], &[7], &[8, 9]]);
    assert_eq!(tiles.group(&group[..6]), Err(Error::Truncated));
    // Columns of 1 and 2 blocks and one row.
    let mut bits = Bits::new(&[0b0010_0000]);
    let tiles = Tiles::read(&mut bits, [3, 1], false).unwrap();
    assert_eq!(
        (&tiles.widths[..], &tiles.heights[..]),
        (&[1, 2][..], &[1][..])
    );
}

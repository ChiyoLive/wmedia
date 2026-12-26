//! Scaling lists for the inverse quantization.
use crate::{Bits, Error, ue8};

/// Scaling factors in the order of the bitstream, up-right diagonally
/// (clause 7.4.5). Blocks of 16x16 and larger repeat them and have their own
/// factor for the average.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScalingLists {
    /// Lists for 4x4 blocks: intra Y, Cb, Cr, then inter.
    pub four: [[u8; 16]; 6],
    /// Lists for 8x8 blocks in the same order.
    pub eight: [[u8; 64]; 6],
    /// Lists for 16x16 blocks in the same order.
    pub sixteen: [[u8; 64]; 6],
    /// Lists for 32x32 blocks, intra and inter Y.
    pub thirty_two: [[u8; 64]; 2],
    /// First factors of the 16x16 blocks.
    pub sixteen_dc: [u8; 6],
    /// First factors of the 32x32 blocks.
    pub thirty_two_dc: [u8; 2],
}

// Table 7-6.
const INTRA: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 16, 17, 16, 17, 18, 17, 18, 18, 17, 18, 21, 19, 20,
    21, 20, 19, 21, 24, 22, 22, 24, 24, 22, 22, 24, 25, 25, 27, 30, 27, 25, 25, 29, 31, 35, 35, 31,
    29, 36, 41, 44, 41, 36, 47, 54, 54, 47, 65, 70, 65, 88, 88, 115,
];
const INTER: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 18, 18, 18, 18, 18, 18, 20, 20, 20,
    20, 20, 20, 20, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 28, 28, 28, 28, 28,
    28, 33, 33, 33, 33, 33, 41, 41, 41, 41, 54, 54, 54, 71, 71, 91,
];

impl Default for ScalingLists {
    fn default() -> Self {
        let eight = std::array::from_fn(|i| if i < 3 { INTRA } else { INTER });
        Self {
            four: [[16; 16]; 6],
            eight,
            sixteen: eight,
            thirty_two: [INTRA, INTER],
            sixteen_dc: [16; 6],
            thirty_two_dc: [16; 2],
        }
    }
}

impl ScalingLists {
    /// Read scaling_list_data (clause 7.3.4).
    pub(crate) fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        let mut lists = Self::default();
        let mut none = [0; 6];
        read(bits, &mut lists.four, &mut none, false)?;
        read(bits, &mut lists.eight, &mut none, false)?;
        read(bits, &mut lists.sixteen, &mut lists.sixteen_dc, true)?;
        read(bits, &mut lists.thirty_two, &mut lists.thirty_two_dc, true)?;
        Ok(lists)
    }
}

// All lists of one block size. They still have their default values.
fn read<const N: usize>(
    bits: &mut Bits<'_>,
    lists: &mut [[u8; N]],
    averages: &mut [u8],
    large: bool,
) -> Result<(), Error> {
    for i in 0..lists.len() {
        if !bits.flag()? {
            // Zero stands for the default values.
            let distance = usize::from(ue8(bits, i as u8)?);
            if distance > 0 {
                lists[i] = lists[i - distance];
                averages[i] = averages[i - distance];
            }
            continue;
        }
        let mut last = 8;
        if large {
            let average = bits.se()?;
            if !(-7..=247).contains(&average) {
                return Err(Error::Range);
            }
            last = (average + 8) as u8;
            averages[i] = last;
        }
        for factor in &mut lists[i] {
            // From -128 to 127.
            let change = i8::try_from(bits.se()?).map_err(|_| Error::Range)?;
            last = last.wrapping_add_signed(change);
            *factor = last;
        }
    }
    Ok(())
}

#[test]
fn lists_are_copied_and_changed() {
    use wmedia_h264::bits::BitWriter;
    let mut w = BitWriter::default();
    // The first list counts up from 9, and the second repeats it.
    w.flag(true);
    (0..16).for_each(|_| w.se(1));
    w.flag(false);
    w.ue(1);
    // All others keep their default values.
    for _ in 0..4 + 6 + 6 {
        w.flag(false);
        w.ue(0);
    }
    // Intra 32x32 is flat with another average.
    w.flag(true);
    w.se(4);
    (0..64).for_each(|_| w.se(0));
    w.flag(false);
    w.ue(1);
    let data = w.finish_rbsp();
    let lists = ScalingLists::read(&mut Bits::new(&data)).unwrap();
    let up: [u8; 16] = std::array::from_fn(|i| 9 + i as u8);
    assert_eq!(lists.four[..3], [up, up, [16; 16]]);
    assert_eq!((lists.eight[2], lists.eight[3]), (INTRA, INTER));
    assert_eq!(lists.thirty_two, [[12; 64]; 2]);
    assert_eq!(lists.thirty_two_dc, [12; 2]);
    assert!(ScalingLists::read(&mut Bits::new(&data[..5])).is_err());
}

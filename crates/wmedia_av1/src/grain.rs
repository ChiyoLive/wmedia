//! Film grain, clause 5.9.30 of the specification.
use crate::{Bits, Error, Sequence};

/// Parameters of the grain that is added to a picture for display.
///
/// Each point has a brightness and the strength of the grain there.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Grain {
    /// Start of the random numbers.
    pub seed: u16,
    /// Points for luma, at most 14.
    pub luma: Vec<[u8; 2]>,
    /// The grain of chroma uses the points of luma.
    pub chroma_from_luma: bool,
    /// Points for both chroma planes, at most 10 each.
    pub chroma: [Vec<[u8; 2]>; 2],
    /// Shift of the strength minus 8.
    pub scaling_shift: u8,
    /// Size of the filter, 0 to 3.
    pub lag: u8,
    /// Coefficients of the filter plus 128 for luma and both chroma planes.
    pub coefficients: [Vec<u8>; 3],
    /// Shift of the coefficients minus 6.
    pub coefficient_shift: u8,
    /// Shift of the random numbers.
    pub random_shift: u8,
    /// For both chroma planes, how chroma, luma and an offset make the
    /// brightness for the points.
    pub mix: [[u16; 3]; 2],
    /// Blocks of grain overlap.
    pub overlap: bool,
    /// The result stays in the limited range.
    pub limited: bool,
}

impl Grain {
    /// Read the parameters behind the seed.
    pub(crate) fn read(bits: &mut Bits<'_>, sequence: &Sequence, seed: u16) -> Result<Self, Error> {
        let shape = &sequence.shape;
        let mut grain = Self {
            seed,
            luma: points(bits, 14)?,
            ..Self::default()
        };
        grain.chroma_from_luma = !shape.monochrome && bits.flag()?;
        if !(shape.monochrome
            || grain.chroma_from_luma
            || shape.subsampling == [true; 2] && grain.luma.is_empty())
        {
            grain.chroma = [points(bits, 10)?, points(bits, 10)?];
        }
        grain.scaling_shift = bits.bits(2)? as u8;
        grain.lag = bits.bits(2)? as u8;
        let lag = usize::from(grain.lag);
        let count = 2 * lag * (lag + 1);
        let has_luma = !grain.luma.is_empty();
        let has_chroma = [0, 1].map(|i| grain.chroma_from_luma || !grain.chroma[i].is_empty());
        let counts = [
            (has_luma, count),
            (has_chroma[0], count + usize::from(has_luma)),
            (has_chroma[1], count + usize::from(has_luma)),
        ];
        for (all, (present, count)) in grain.coefficients.iter_mut().zip(counts) {
            for _ in 0..if present { count } else { 0 } {
                all.push(bits.bits(8)? as u8);
            }
        }
        grain.coefficient_shift = bits.bits(2)? as u8;
        grain.random_shift = bits.bits(2)? as u8;
        for (mix, points) in grain.mix.iter_mut().zip(&grain.chroma) {
            if !points.is_empty() {
                *mix = [bits.bits(8)?, bits.bits(8)?, bits.bits(9)?].map(|v| v as u16);
            }
        }
        grain.overlap = bits.flag()?;
        grain.limited = bits.flag()?;
        Ok(grain)
    }
}

fn points(bits: &mut Bits<'_>, most: u32) -> Result<Vec<[u8; 2]>, Error> {
    let count = bits.bits(4)?;
    let mut points: Vec<[u8; 2]> = Vec::new();
    for _ in 0..count {
        points.push([bits.bits(8)? as u8, bits.bits(8)? as u8]);
    }
    if count > most || !points.is_sorted_by(|a, b| a[0] < b[0]) {
        return Err(Error::Range);
    }
    Ok(points)
}

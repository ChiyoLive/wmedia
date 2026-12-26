//! Motion of whole pictures, clauses 5.9.24 and 7.11.3.6 of the
//! specification.
use crate::{Bits, Error, below};

/// One in the fixed-point numbers of the matrix.
const ONE: i32 = 1 << 16;

/// Motion of a picture against a reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Motion {
    /// None, translation, rotation with zoom, or affine, from 0 to 3.
    pub kind: u8,
    /// Two values for the translation and four for the rest, with 16 bits
    /// behind the point.
    pub matrix: [i32; 6],
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            kind: 0,
            matrix: [0, 0, ONE, 0, 0, ONE],
        }
    }
}

impl Motion {
    /// Read the motion. The values are predicted from `last`.
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        last: &Self,
        high_precision: bool,
    ) -> Result<Self, Error> {
        let mut motion = Self::default();
        if !bits.flag()? {
            return Ok(motion);
        }
        motion.kind = if bits.flag()? {
            2
        } else if bits.flag()? {
            1
        } else {
            3
        };
        let kind = motion.kind;
        let mut read = |at: usize| {
            let (width, precision) = match (at, kind) {
                (0 | 1, 1) => (8 + u8::from(high_precision), 2 + u8::from(high_precision)),
                (0 | 1, _) => (12, 6),
                _ => (12, 15),
            };
            let shift = 16 - precision;
            let base = if at % 3 == 2 { ONE } else { 0 };
            let last = (last.matrix[at] >> shift) - (base >> shift);
            Ok::<_, Error>((near(bits, 1 << width, last)? << shift) + base)
        };
        if kind >= 2 {
            motion.matrix[2] = read(2)?;
            motion.matrix[3] = read(3)?;
            if kind == 3 {
                motion.matrix[4] = read(4)?;
                motion.matrix[5] = read(5)?;
            } else {
                motion.matrix[4] = -motion.matrix[3];
                motion.matrix[5] = motion.matrix[2];
            }
        }
        motion.matrix[0] = read(0)?;
        motion.matrix[1] = read(1)?;
        Ok(motion)
    }

    /// Whether blocks can be warped with it, as the specification defines.
    pub fn is_valid(&self) -> bool {
        let [_, _, a, b, c, d] = self.matrix.map(i64::from);
        if a <= 0 {
            return false;
        }
        let one = i64::from(ONE);
        let limited = |v: i64| v.clamp(i16::MIN.into(), i16::MAX.into());
        // Division by a value from 1 to 2 with 14 bits, as in the table of
        // the specification.
        let whole = a.ilog2();
        let rest = a - (1 << whole);
        let index = match whole {
            0..=8 => rest << (8 - whole),
            _ => rounded(rest, whole - 8),
        };
        let factor = ((1 << 22) + (256 + index) / 2) / (256 + index);
        let divided = |v: i64| rounded(v * factor, whole + 14);
        let alpha = limited(a - one);
        let beta = limited(b);
        let gamma = limited(divided(c * one));
        let delta = limited(d - divided(b * c) - one);
        let [alpha, beta, gamma, delta] =
            [alpha, beta, gamma, delta].map(|v| (rounded(v, 6) << 6).abs());
        4 * alpha + 7 * beta < one && 4 * gamma + 4 * delta < one
    }
}

/// Shift with rounding away from zero.
fn rounded(value: i64, shift: u32) -> i64 {
    let half = (1 << shift) >> 1;
    value.signum() * ((value.abs() + half) >> shift)
}

/// A value from `-most` to `most` that is probably near `last`.
fn near(bits: &mut Bits<'_>, most: i32, last: i32) -> Result<i32, Error> {
    let count = 2 * most + 1;
    let last = last + most;
    // The matrix of a reference is always in the range.
    let value = exponential(bits, count as u32)? as i32;
    let value = if 2 * last <= count {
        recentered(last, value)
    } else {
        count - 1 - recentered(count - 1 - last, value)
    };
    Ok(value - most)
}

/// decode_subexp() of the specification.
fn exponential(bits: &mut Bits<'_>, count: u32) -> Result<u32, Error> {
    let mut start = 0;
    let mut width = 3;
    loop {
        let size = 1 << width;
        if count <= start + 3 * size {
            return Ok(start + below(bits, count - start)?);
        }
        if !bits.flag()? {
            return Ok(start + bits.bits(width)?);
        }
        // The first two steps have the same size.
        width += u8::from(start > 0);
        start += size;
    }
}

fn recentered(center: i32, value: i32) -> i32 {
    if value > 2 * center {
        value
    } else if value & 1 != 0 {
        center - ((value + 1) >> 1)
    } else {
        center + (value >> 1)
    }
}

#[test]
fn motion_is_near_the_last_one() {
    let last = Motion::default();
    let read = |data: &[u8]| Motion::read(&mut Bits::new(data), &last, true).unwrap();
    assert_eq!(read(&[0]), last);
    // A translation with the values 2 and 1, which are coded as 4 and 1.
    let motion = read(&[0b1010_1000, 0b0010_0000]);
    assert_eq!(motion.kind, 1);
    assert_eq!(motion.matrix, [2 << 13, -(1 << 13), ONE, 0, 0, ONE]);
    assert!(motion.is_valid());
    let turned = |a, b| Motion {
        kind: 2,
        matrix: [0, 0, a, b, -b, a],
    };
    assert!(turned(ONE + 1000, 1000).is_valid());
    assert!(!turned(ONE, ONE / 4).is_valid());
    assert!(!turned(0, 0).is_valid());
}

use std::num::NonZeroU32;

/// Positive, reduced number of seconds per tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct TimeBase {
    num: NonZeroU32,
    den: NonZeroU32,
}

impl TimeBase {
    /// Rejects zero and normalizes equivalent ratios.
    pub fn new(num: u32, den: u32) -> Option<Self> {
        if num == 0 || den == 0 {
            return None;
        }
        let (mut a, mut b) = (num, den);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        Some(Self {
            num: NonZeroU32::new(num / a)?,
            den: NonZeroU32::new(den / a)?,
        })
    }

    /// One tick per sample frame.
    pub fn from_sample_rate(rate: NonZeroU32) -> Self {
        Self {
            num: NonZeroU32::MIN,
            den: rate,
        }
    }

    /// Numerator and denominator of seconds per tick.
    pub fn ratio(self) -> (u32, u32) {
        (self.num.get(), self.den.get())
    }

    /// Rescales signed ticks in one step. Returns None on output overflow.
    pub fn rescale(self, ticks: i64, target: Self, rounding: Rounding) -> Option<i64> {
        // i64 × u32 × u32 fits in i128, including i64::MIN.
        let n = i128::from(ticks) * i128::from(self.num.get()) * i128::from(target.den.get());
        let d = i128::from(self.den.get()) * i128::from(target.num.get());
        let q = n.div_euclid(d);
        let rem = n.rem_euclid(d);
        let up = match rounding {
            Rounding::Floor => false,
            Rounding::Ceil => rem != 0,
            Rounding::Nearest => rem * 2 > d || (rem * 2 == d && n >= 0),
        };
        i64::try_from(q + i128::from(up)).ok()
    }
}

/// Explicit policy when a destination tick falls between two integers.
#[derive(Clone, Copy, Debug)]
pub enum Rounding {
    /// Toward negative infinity.
    Floor,
    /// Toward positive infinity.
    Ceil,
    /// Nearest tick with ties away from zero.
    Nearest,
}

/// A media position relative to an application-defined origin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Timestamp {
    /// Signed offset in ticks, including preroll.
    pub ticks: i64,
    /// Seconds per tick.
    pub time_base: TimeBase,
}

impl Timestamp {
    /// Changes units without changing the origin.
    pub fn rescale(self, target: TimeBase, rounding: Rounding) -> Option<Self> {
        Some(Self {
            ticks: self.time_base.rescale(self.ticks, target, rounding)?,
            time_base: target,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_conversion_and_long_audio_clock() {
        let fps = TimeBase::new(1, 30).unwrap();
        assert_eq!(TimeBase::new(2, 60), Some(fps));
        assert_eq!(TimeBase::new(0, 1), None);
        assert_eq!(TimeBase::new(1, 0), None);
        let rtp = TimeBase::new(1, 90_000).unwrap();
        for pts in 23100..23400 {
            assert_eq!(fps.rescale(pts, rtp, Rounding::Nearest), Some(pts * 3000));
        }
        let pcm = TimeBase::from_sample_rate(NonZeroU32::new(48_000).unwrap());
        let ms = TimeBase::new(1, 1000).unwrap();
        assert_eq!(
            pcm.rescale(168_750 * 1024, ms, Rounding::Nearest),
            Some(3_600_000)
        );
    }

    #[test]
    fn negative_rounding_and_extremes() {
        let third = TimeBase::new(1, 3).unwrap();
        let sec = TimeBase::new(1, 1).unwrap();
        assert_eq!(third.rescale(-1, sec, Rounding::Floor), Some(-1));
        assert_eq!(third.rescale(-1, sec, Rounding::Ceil), Some(0));
        assert_eq!(third.rescale(-1, sec, Rounding::Nearest), Some(0));
        let half = TimeBase::new(1, 2).unwrap();
        for sign in [-1, 1] {
            assert_eq!(half.rescale(sign, sec, Rounding::Nearest), Some(sign));
        }
        let huge = TimeBase::new(u32::MAX, 1).unwrap();
        let tiny = TimeBase::new(1, u32::MAX).unwrap();
        assert_eq!(huge.rescale(i64::MIN, tiny, Rounding::Nearest), None);
        // i64::MAX / (u32::MAX)^2 is just greater than 1/2.
        assert_eq!(tiny.rescale(i64::MAX, huge, Rounding::Nearest), Some(1));
        assert_eq!(tiny.rescale(i64::MAX, huge, Rounding::Floor), Some(0));
    }
}

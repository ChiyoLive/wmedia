use crate::{Audio, Timestamp};
use std::sync::Arc;

/// Place of a channel, in the order that WAV files store channels.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[non_exhaustive]
#[allow(missing_docs)]
pub enum Speaker {
    FrontLeft,
    FrontRight,
    FrontCenter,
    LowFrequency,
    BackLeft,
    BackRight,
    FrontLeftOfCenter,
    FrontRightOfCenter,
    BackCenter,
    SideLeft,
    SideRight,
}

/// Immutable 32-bit float PCM, stored one channel after another. A clone
/// shares the samples but owns its position.
///
/// Full scale is ±1.0. Mono has one channel, stereo is left then right.
/// Other layouts follow the order of [`Speaker`]. The producer says which
/// speakers are present.
#[derive(Clone, Debug)]
pub struct PcmBlock {
    media: Audio,
    samples: Arc<[f32]>,
    /// Position of the first sample frame. `None` means it follows the
    /// previous block.
    pub pts: Option<Timestamp>,
}

impl PcmBlock {
    /// Copy one slice per channel. Returns `None` when the slice count does
    /// not match the channels or the lengths differ.
    pub fn from_planar(media: Audio, channels: &[&[f32]]) -> Option<Self> {
        let len = channels.first()?.len();
        if channels.len() != media.channels.get() as usize
            || channels.iter().any(|c| c.len() != len)
        {
            return None;
        }
        let samples = match channels {
            [one] => Arc::from(*one),
            _ => channels.concat().into(),
        };
        Some(Self {
            media,
            samples,
            pts: None,
        })
    }

    /// Copy interleaved samples. Returns `None` for a partial sample frame.
    pub fn from_interleaved(media: Audio, data: &[f32]) -> Option<Self> {
        let n = media.channels.get() as usize;
        if !data.len().is_multiple_of(n) {
            return None;
        }
        let samples = (0..n)
            .flat_map(|c| data[c.min(data.len())..].iter().step_by(n).copied())
            .collect();
        Some(Self {
            media,
            samples,
            pts: None,
        })
    }

    /// Rate and channel count.
    pub fn media(&self) -> Audio {
        self.media
    }

    /// Sample frames per channel.
    pub fn frames(&self) -> usize {
        self.samples.len() / self.media.channels.get() as usize
    }

    /// Samples of one channel, or `None` beyond the last.
    pub fn channel(&self, index: usize) -> Option<&[f32]> {
        let n = self.frames();
        let start = index.checked_mul(n)?;
        (index < self.media.channels.get() as usize).then(|| &self.samples[start..start + n])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_agree_and_malformed_input_is_rejected() {
        let media = |n: u32| Audio {
            sample_rate: 48_000.try_into().unwrap(),
            channels: n.try_into().unwrap(),
        };
        let a = PcmBlock::from_planar(media(2), &[&[1., 2., 3.], &[4., 5., 6.]]).unwrap();
        let b = PcmBlock::from_interleaved(media(2), &[1., 4., 2., 5., 3., 6.]).unwrap();
        for block in [&a, &b] {
            assert_eq!(block.frames(), 3);
            assert_eq!(block.channel(0), Some(&[1., 2., 3.][..]));
            assert_eq!(block.channel(1), Some(&[4., 5., 6.][..]));
            assert_eq!(block.channel(2), None);
        }
        assert!(PcmBlock::from_planar(media(2), &[&[1.], &[]]).is_none());
        assert!(PcmBlock::from_planar(media(2), &[&[1.]]).is_none());
        assert!(PcmBlock::from_planar(media(1), &[]).is_none());
        assert!(PcmBlock::from_interleaved(media(2), &[1.; 3]).is_none());
        let empty = PcmBlock::from_interleaved(media(2), &[]).unwrap();
        assert_eq!((empty.frames(), empty.channel(1)), (0, Some(&[][..])));
    }
}

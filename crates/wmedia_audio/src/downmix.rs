use std::f32::consts::FRAC_1_SQRT_2;
use wmedia_core::{Audio, PcmBlock, Speaker};

/// Mix a block with any speakers to stereo, for example with
/// [`AudioSpecificConfig::speakers`](wmedia_aac::AudioSpecificConfig::speakers).
/// Returns `None` when `speakers` does not match the channels.
///
/// The center and the surround channels go to their sides 3 dB quieter, as in
/// ITU-R BS.775. The low-frequency channel is left out, as is usual. A single
/// channel goes to both sides unchanged, and stereo stays as it is.
///
/// The front channels keep their level. If all channels are loud, the sum can
/// go beyond full scale, up to 2.4 times for 5.1. The samples still have the
/// right values there, so turn them down or limit them before they become
/// integers.
pub fn downmix_to_stereo(block: &PcmBlock, speakers: &[Speaker]) -> Option<PcmBlock> {
    use Speaker::*;
    let media = block.media();
    if speakers.len() != media.channels.get() as usize {
        return None;
    }
    if speakers == [FrontLeft, FrontRight] {
        return Some(block.clone());
    }
    let sides = |speaker: Speaker| match speaker {
        _ if speakers.len() == 1 => [1., 1.],
        FrontLeft | FrontLeftOfCenter => [1., 0.],
        FrontRight | FrontRightOfCenter => [0., 1.],
        FrontCenter => [FRAC_1_SQRT_2; 2],
        BackLeft | SideLeft => [FRAC_1_SQRT_2, 0.],
        BackRight | SideRight => [0., FRAC_1_SQRT_2],
        // Shared by both sides like the center, and a surround channel.
        BackCenter => [0.5; 2],
        _ => [0.; 2],
    };
    let mut out = [vec![0f32; block.frames()], vec![0f32; block.frames()]];
    for (c, &speaker) in speakers.iter().enumerate() {
        let samples = block.channel(c)?;
        for (out, gain) in out.iter_mut().zip(sides(speaker)) {
            if gain != 0. {
                for (sum, v) in out.iter_mut().zip(samples) {
                    *sum += gain * v;
                }
            }
        }
    }
    let stereo = Audio {
        channels: const { std::num::NonZeroU32::new(2).unwrap() },
        ..media
    };
    let mut mixed = PcmBlock::from_planar(stereo, &[&out[0], &out[1]])?;
    mixed.pts = block.pts;
    Some(mixed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Speaker::*;
    use wmedia_core::{TimeBase, Timestamp};

    #[test]
    fn every_speaker_goes_to_its_side() {
        let mix = |speakers: &[Speaker], samples: &[f32]| {
            let media = Audio {
                sample_rate: 48_000.try_into().unwrap(),
                channels: (samples.len() as u32).try_into().unwrap(),
            };
            let mut block = PcmBlock::from_interleaved(media, samples).unwrap();
            block.pts = Some(Timestamp {
                ticks: 7,
                time_base: TimeBase::from_sample_rate(media.sample_rate),
            });
            let mixed = downmix_to_stereo(&block, speakers)?;
            assert_eq!((mixed.pts, mixed.media().channels.get()), (block.pts, 2));
            Some([mixed.channel(0).unwrap()[0], mixed.channel(1).unwrap()[0]])
        };
        assert_eq!(
            mix(&[FrontLeft, FrontRight], &[0.25, 0.5]),
            Some([0.25, 0.5])
        );
        assert_eq!(mix(&[FrontCenter], &[0.25]), Some([0.25, 0.25]));
        let surround = [
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
        ];
        let r = FRAC_1_SQRT_2;
        for (i, wanted) in [[1., 0.], [0., 1.], [r, r], [0., 0.], [r, 0.], [0., r]]
            .into_iter()
            .enumerate()
        {
            let mut samples = [0.; 6];
            samples[i] = 1.;
            assert_eq!(mix(&surround, &samples), Some(wanted));
        }
        assert_eq!(mix(&surround[..5], &[0.; 6]), None);
    }
}

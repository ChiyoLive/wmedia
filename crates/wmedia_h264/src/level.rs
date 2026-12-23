//! Static level selection for progressive sequences, through Level 5.0.
use crate::Error;
use wmedia_core::TimeBase;

/// Bounds used when selecting a level. These do not add HRD syntax.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vbv {
    /// Maximum refill rate in bits per second.
    pub bitrate: u32,
    /// Buffer capacity in bits.
    pub buffer_bits: u32,
}

#[derive(Clone, Copy)]
pub(super) struct Level {
    idc: u32,
    max_mbps: u32,
    max_fs: u32,
    max_dpb_mbs: u32,
    max_br: u32,
    max_cpb: u32,
}

pub(super) const L5_FRAME_MBS: u32 = 22_080;

// ITU-T H.264 Tables A-1 and A-2. BR and CPB are in profile-dependent
// units. Use the High representation (9) for 1b until writing the SPS.
#[rustfmt::skip]
const LEVELS: &[Level] = &[
    //  idc   MaxMBPS   MaxFS  MaxDpbMbs  MaxBR  MaxCPB
    level(10,   1_485,     99,     396,     64,    175),
    level( 9,   1_485,     99,     396,    128,    350),
    level(11,   3_000,    396,     900,    192,    500),
    level(12,   6_000,    396,   2_376,    384,  1_000),
    level(13,  11_880,    396,   2_376,    768,  2_000),
    level(20,  11_880,    396,   2_376,  2_000,  2_000),
    level(21,  19_800,    792,   4_752,  4_000,  4_000),
    level(22,  20_250,  1_620,   8_100,  4_000,  4_000),
    level(30,  40_500,  1_620,   8_100, 10_000, 10_000),
    level(31, 108_000,  3_600,  18_000, 14_000, 14_000),
    level(32, 216_000,  5_120,  20_480, 20_000, 20_000),
    level(40, 245_760,  8_192,  32_768, 20_000, 25_000),
    level(41, 245_760,  8_192,  32_768, 50_000, 62_500),
    level(42, 522_240,  8_704,  34_816, 50_000, 62_500),
    level(50, 589_824, L5_FRAME_MBS, 110_400, 135_000, 135_000),
];

const fn level(
    idc: u32,
    max_mbps: u32,
    max_fs: u32,
    max_dpb_mbs: u32,
    max_br: u32,
    max_cpb: u32,
) -> Level {
    Level {
        idc,
        max_mbps,
        max_fs,
        max_dpb_mbs,
        max_br,
        max_cpb,
    }
}

fn vcl_factor(profile: u32) -> u32 {
    if profile == 100 { 1250 } else { 1000 }
}

impl Level {
    pub(super) fn select(
        cols: u32,
        rows: u32,
        interval: TimeBase,
        dpb_frames: u32,
        profile: u32,
        vbv: Option<Vbv>,
    ) -> Result<Self, Error> {
        let (num, den) = interval.ratio();
        let (num, den) = (u64::from(num), u64::from(den));
        let area = cols.checked_mul(rows).ok_or(Error::Range)?;
        let side = u64::from(cols.max(rows));
        // A.3.1/A.3.2 minimum frame interval, also for very small pictures.
        if den > 172 * num {
            return Err(Error::Range);
        }
        LEVELS
            .iter()
            .copied()
            .find(|l| {
                area <= l.max_fs
                    && side * side <= 8 * u64::from(l.max_fs)
                    && u64::from(area) * den <= u64::from(l.max_mbps) * num
                    && area * dpb_frames <= l.max_dpb_mbs
                    && vbv.is_none_or(|v| {
                        v.bitrate <= l.max_bitrate(profile)
                            && v.buffer_bits <= l.max_cpb * vcl_factor(profile)
                    })
            })
            .ok_or(Error::Range)
    }

    pub(super) fn max_bitrate(self, profile: u32) -> u32 {
        self.max_br * vcl_factor(profile)
    }

    pub(super) fn signalling(self, profile: u32) -> (u32, u32) {
        let flags = match profile {
            66 => 0xc0,
            77 => 0x40,
            _ => 0,
        };
        if self.idc == 9 && profile != 100 {
            (flags | 0x10, 11) // constraint_set3_flag distinguishes 1b from 1.1
        } else {
            (flags, self.idc)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Layout, ParameterSets, avc::AvcConfig};
    use wmedia_core::Video;

    fn size(width: u32, height: u32) -> Video {
        Video {
            width: width.try_into().unwrap(),
            height: height.try_into().unwrap(),
        }
    }

    #[test]
    fn common_sizes_crop_and_fractional_rates() {
        for (w, h, fps, scale, expected) in [
            (176, 144, 15, 1, 10),
            (320, 240, 10, 1, 11),
            (320, 240, 20, 1, 12),
            (352, 288, 30, 1, 13),
            (640, 480, 15, 1, 22),
            (720, 480, 30, 1, 30),
            (1280, 716, 30_000, 1001, 31),
            (1280, 720, 30, 1, 31),
            (1280, 720, 30_001, 1000, 32),
            (1280, 720, 60, 1, 32),
            (1920, 1080, 30, 1, 40),
            (1920, 1080, 60_000, 1001, 42),
            (1920, 1080, 60, 1, 42),
            (2340, 1080, 30, 1, 50),
        ] {
            let interval = TimeBase::new(scale, fps).unwrap();
            let sets = ParameterSets::high_reordered(size(w, h), interval).unwrap();
            let config = AvcConfig::new(&sets.data).unwrap();
            assert_eq!(
                config.info().level_idc,
                expected,
                "{w}×{h} at {fps}/{scale}"
            );
            assert_eq!(config.record()[3], expected);
        }
    }

    #[test]
    fn bound_frame_size_side_and_macroblock_rate_before_cropping() {
        let level = |w, h, fps| {
            Level::select(w, h, TimeBase::new(1, fps).unwrap(), 4, 100, None).map(|l| l.idc)
        };
        assert_eq!(level(120, 68, 60), Ok(42));
        assert_eq!(level(128, 72, 64), Ok(50));
        assert_eq!(level(128, 72, 65), Err(Error::Range));
        assert_eq!(level(420, 2, 30), Ok(50));
        assert_eq!(level(2, 421, 30), Err(Error::Range));
        assert_eq!(level(421, 2, 30), Err(Error::Range));
        assert_eq!(level(184, 120, 25), Ok(50));
        assert_eq!(level(184, 121, 25), Err(Error::Range));
        assert_eq!(level(1, 1, 172), Ok(10));
        assert_eq!(level(1, 1, 173), Err(Error::Range));
        let huge = size(u32::MAX - 1, u32::MAX - 1);
        assert!(ParameterSets::baseline(huge, TimeBase::new(1, 30).unwrap()).is_err());
    }

    #[test]
    fn check_rate_and_buffer_independently_in_profile_units() {
        let select = |profile, bitrate, buffer_bits| {
            let vbv = Vbv {
                bitrate,
                buffer_bits,
            };
            Level::select(80, 45, TimeBase::new(1, 30).unwrap(), 2, profile, Some(vbv))
                .map(|l| l.idc)
        };
        for (profile, unit) in [(66, 1000), (77, 1000), (100, 1250)] {
            let limit = 14_000 * unit;
            assert_eq!(select(profile, limit, limit), Ok(31));
            assert_eq!(select(profile, limit + 1, limit), Ok(32));
            assert_eq!(select(profile, limit, limit + 1), Ok(32));
            assert_eq!(select(profile, 20_000 * unit, 25_000 * unit), Ok(40));
            assert_eq!(select(profile, 20_000 * unit + 1, limit), Ok(41));
            assert_eq!(select(profile, limit, 25_000 * unit + 1), Ok(41));
            assert_eq!(select(profile, u32::MAX, limit), Err(Error::Range));
        }
    }

    #[test]
    fn level_1b_uses_profile_specific_sps_and_avcc_signalling() {
        let interval = TimeBase::new(1, 15).unwrap();
        for (layout, expected) in [
            (Layout::Baseline, [66, 0xd0, 11]),
            (Layout::Main, [77, 0x50, 11]),
            (Layout::High, [100, 0, 9]),
        ] {
            let vbv = Vbv {
                bitrate: 100_000,
                buffer_bits: 100_000,
            };
            let sets =
                ParameterSets::progressive(size(176, 144), interval, layout, Some(vbv)).unwrap();
            let config = AvcConfig::new(&sets.data).unwrap();
            assert_eq!(config.record()[1..4], expected);
        }
    }
}

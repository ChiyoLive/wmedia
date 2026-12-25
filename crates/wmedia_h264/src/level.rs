//! Static level selection for progressive sequences, through Level 5.0.
use crate::{Error, PictureOrder, Sps};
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
struct Level {
    idc: u8,
    max_mbps: u32,
    max_fs: u32,
    max_dpb_mbs: u32,
    max_br: u32,
    max_cpb: u32,
}

const L5_FRAME_MBS: u32 = 22_080;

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
    idc: u8,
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

fn vcl_factor(profile: u8) -> u32 {
    if profile == 100 { 1250 } else { 1000 }
}

// The other profiles have different factors, and nothing here writes them.
fn known(profile: u8) -> bool {
    matches!(profile, 66 | 77 | 100)
}

impl Level {
    fn select(
        cols: u32,
        rows: u32,
        interval: TimeBase,
        dpb_frames: u32,
        profile: u8,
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

    fn max_bitrate(self, profile: u8) -> u32 {
        self.max_br * vcl_factor(profile)
    }

    // Constraint flags and level_idc.
    fn signalling(self, profile: u8) -> (u8, u8) {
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

impl Sps {
    /// Set the constraint flags and the lowest level for the size, timing,
    /// reference frames and optional VBV bounds. Without VBV the caller
    /// remains responsible for actual bitrate and buffer usage.
    ///
    /// Covers progressive Constrained Baseline, Main and High streams through
    /// level 5.0. The timing is required.
    pub fn select_level(&mut self, vbv: Option<Vbv>) -> Result<(), Error> {
        if !known(self.profile) || !self.frame_only {
            return Err(Error::Range);
        }
        let level = Level::select(
            self.width_mbs,
            self.height_units,
            self.interval().ok_or(Error::Range)?,
            self.reference_frames.into(),
            self.profile,
            vbv,
        )?;
        (self.constraints, self.level) = level.signalling(self.profile);
        Ok(())
    }

    /// Frames that a decoder has to keep for reference and for reordering, up
    /// to 16 (clause A.3.1, item h, and max_dec_frame_buffering).
    pub fn buffered_frames(&self) -> usize {
        // Levels above 5.0 are not selected by encoders here.
        let mbs = match self.level {
            11 if self.constraints & 0x10 != 0 && self.profile < 100 => 396,
            51 | 52 => 184_320,
            60..=62 => 696_320,
            level => LEVELS
                .iter()
                .find(|l| l.idc == level)
                .map_or(696_320, |l| l.max_dpb_mbs),
        };
        let area = u64::from(self.width_mbs) * u64::from(self.height_mbs());
        let most = (u64::from(mbs) / area.max(1)).min(16) as usize;
        let signalled = match self.vui.as_ref().and_then(|v| v.restrictions) {
            Some(r) => r.buffered_frames.min(16) as usize,
            None if self.intra_only() => 0,
            None => most,
        };
        signalled.max(self.reference_frames.into())
    }

    /// Frames that can precede another one in decoding order and follow it in
    /// display order. Zero means that both orders are the same.
    pub fn reordered_frames(&self) -> usize {
        if self.order == PictureOrder::Decoding {
            return 0;
        }
        match self.vui.as_ref().and_then(|v| v.restrictions) {
            Some(r) => (r.reorder_frames as usize).min(self.buffered_frames()),
            None if self.intra_only() => 0,
            None => self.buffered_frames(),
        }
    }

    // Profiles in which constraint_set3_flag promises intra pictures only.
    fn intra_only(&self) -> bool {
        self.constraints & 0x10 != 0 && matches!(self.profile, 44 | 86 | 100 | 110 | 122 | 244)
    }

    /// VCL bitrate ceiling of the signalled profile and level, in bits per
    /// second. `None` for combinations that [Self::select_level] never sets.
    pub fn max_bitrate(&self) -> Option<u32> {
        // Constrained High (0x0c) shares High's level bitrate limits.
        let constraints = if self.profile == 100 && self.constraints == 0x0c {
            0
        } else {
            self.constraints
        };
        let level = LEVELS
            .iter()
            .find(|l| l.signalling(self.profile) == (constraints, self.level))?;
        known(self.profile).then(|| level.max_bitrate(self.profile))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Timing, Vui};

    fn sps(profile: u8, mbs: [u32; 2], rate: [u32; 2], reference_frames: u8) -> Sps {
        Sps {
            profile,
            width_mbs: mbs[0],
            height_units: mbs[1],
            reference_frames,
            vui: Some(Vui {
                timing: Some(Timing {
                    units: rate[1],
                    scale: 2 * rate[0],
                    fixed: false,
                }),
                ..Vui::default()
            }),
            ..Sps::default()
        }
    }

    #[test]
    fn common_sizes_and_fractional_rates() {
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
            let mbs = [w, h].map(|n: u32| n.div_ceil(16));
            let mut s = sps(100, mbs, [fps, scale], 2);
            s.select_level(None).unwrap();
            assert_eq!(s.level, expected, "{w}×{h} at {fps}/{scale}");
        }
    }

    #[test]
    fn bound_frame_size_side_and_macroblock_rate() {
        let level = |w, h, fps| {
            let mut s = sps(100, [w, h], [fps, 1], 4);
            s.select_level(None).map(|()| s.level)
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
        assert_eq!(level(u32::MAX, u32::MAX, 30), Err(Error::Range));
    }

    #[test]
    fn check_rate_and_buffer_independently_in_profile_units() {
        let select = |profile, bitrate, buffer_bits| {
            let mut s = sps(profile, [80, 45], [30, 1], 2);
            s.select_level(Some(Vbv {
                bitrate,
                buffer_bits,
            }))?;
            assert!(s.max_bitrate().unwrap() >= bitrate);
            Ok(s.level)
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
        assert_eq!(select(110, 1000, 1000), Err(Error::Range));
    }

    #[test]
    fn level_1b_uses_profile_specific_signalling() {
        for (profile, expected, limit) in [
            (66, (0xd0, 11), 128_000),
            (77, (0x50, 11), 128_000),
            (100, (0, 9), 160_000),
        ] {
            let mut s = sps(profile, [11, 9], [15, 1], 1);
            s.select_level(Some(Vbv {
                bitrate: 100_000,
                buffer_bits: 100_000,
            }))
            .unwrap();
            assert_eq!((s.constraints, s.level), expected);
            assert_eq!(s.max_bitrate(), Some(limit));
        }
    }
}

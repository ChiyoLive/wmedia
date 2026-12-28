//! What the header of a track says about the time of its sound.
use super::super::{clock::Clock, media::sound_before};
use super::track::Entry;

impl Entry {
    pub fn audio_start(&self, first: i64, padding: i64) -> i64 {
        // CodecDelay has already been subtracted from packet timestamps.
        // The first valid sample can also be later than the segment origin.
        let trim = self.delay.max(padding.min(0).unsigned_abs());
        first.saturating_add_unsigned(trim).max(0)
    }

    pub fn history(&self, scale: u64) -> i64 {
        // Skip::Sound excludes the boundary packet. Allow a full packet
        // covering the start of SeekPreRoll, plus timestamp rounding.
        let packet = match self.clock {
            Clock::Aac { samples, rate } => {
                (u64::from(samples) * 1_000_000_000).div_ceil(rate.into())
            }
            Clock::Opus => 120_000_000,
            Clock::Unknown => 0,
        };
        let declared = self.preroll.saturating_add(packet).saturating_add(scale);
        sound_before(&self.track).max(i64::try_from(declared).unwrap_or(i64::MAX))
    }
}

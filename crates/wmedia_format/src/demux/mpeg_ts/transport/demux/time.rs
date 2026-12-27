// Adapted from mpeg2 0.1.0, src/ts/demux/time.rs (MIT). See LICENSE-mpeg2.
//! MPEG system timestamps wrap at 2^33 ticks of the 90 kHz clock.
//! Unwrap by choosing the nearest epoch, allowing backwards PTS for B-pictures.
//! Explicit discontinuities are handled by the transport layer.

use super::super::{ClockReference, pes::PesHeader};

const PERIOD: i64 = 1 << 33;

fn nearest(raw: u64, anchor: Option<i64>) -> i64 {
    let raw = raw as i64;
    let Some(anchor) = anchor else { return raw };
    let delta = (raw - anchor.rem_euclid(PERIOD) + PERIOD / 2).rem_euclid(PERIOD) - PERIOD / 2;
    anchor.saturating_add(delta)
}

/// Shared epoch for the selected program. The first timestamp on any
/// track anchors the others until the first PCR becomes available.
#[derive(Default)]
pub(super) struct Timeline {
    pcr: Option<i64>,
    fallback: Option<i64>,
    jump: bool,
}

impl Timeline {
    /// Continue near this time, in ticks since the first one.
    pub(super) fn near(ticks: i64) -> Self {
        Self {
            fallback: Some(ticks),
            ..Self::default()
        }
    }

    // Keep an epoch hint but stop using the old PID's PCR as an ongoing
    // reference, particularly if the new map signals no clock at all.
    pub(super) fn change_source(&mut self) {
        self.fallback = self.fallback.or(self.pcr.take());
        self.jump = false;
    }

    pub(super) fn announce_jump(&mut self) {
        self.jump = true;
    }

    pub(super) fn clock(&mut self, pcr: ClockReference) -> i64 {
        if self.jump {
            *self = Self::default();
        }
        let base = nearest(pcr.base(), self.pcr.or(self.fallback));
        self.pcr = Some(base);
        base.saturating_mul(300)
            .saturating_add(i64::from(pcr.extension()))
    }

    // All tracks reference the same program clock. An infrequent track can
    // be silent for over half a wrap period, so prefer a fresh PCR to any
    // per-track history. DTS anchors PTS even when they straddle a wrap.
    pub(super) fn resolve(&mut self, header: PesHeader) -> (Option<i64>, Option<i64>) {
        let anchor = self.pcr.or(self.fallback);
        let dts = header.dts.map(|t| nearest(t, anchor));
        let pts = header.pts.map(|t| nearest(t, dts.or(anchor)));
        if let Some(t) = dts.or(pts) {
            self.fallback = Some(t);
        }
        (pts, dts)
    }
}

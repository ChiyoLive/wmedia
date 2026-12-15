//! Optional encoder policy. None of these values change the stream descriptor.
use super::{Error, H264Encoder};

/// Offsets from each picture's own nominal QP. Fixed QP ignores them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TemporalQp {
    /// Disposable B pictures following an odd-numbered paired P in decode order.
    pub b_after_odd: i8,
    /// Disposable B pictures following an even-numbered paired P.
    pub b_after_even: i8,
    /// Additional offset for pictures off the midpoint in a three-B group.
    pub outer_b_delta: i8,
    /// Moving GOP, Live ABR.
    pub live_idr: i8,
    /// Moving GOP, Recording CRF.
    pub recording_idr: i8,
    /// Moving GOP, paired Recording CRF references, odd then even.
    pub paired_p: [i8; 2],
    /// Single-frame scene flash.
    pub flash: i8,
    /// Last P before a requested or detected cut.
    pub before_cut: i8,
}

impl Default for TemporalQp {
    fn default() -> Self {
        Self {
            b_after_odd: 9,
            b_after_even: 9,
            outer_b_delta: 0,
            live_idr: -3,
            recording_idr: -5,
            paired_p: [4, -1],
            flash: 3,
            before_cut: 2,
        }
    }
}

impl TemporalQp {
    pub(crate) fn disposable(self, next_reference: u8, span: usize, remaining: usize) -> i8 {
        // The future anchor has already advanced frame_num. Parity survives wrap.
        let base = if next_reference.is_multiple_of(2) {
            self.b_after_odd
        } else {
            self.b_after_even
        };
        if span == 4 && remaining != 2 {
            base + self.outer_b_delta
        } else {
            base
        }
    }
}

/// Preview and group costs for adaptive picture scheduling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GroupTuning {
    /// Largest mean preview difference considered reusable.
    pub reuse_distance: u8,
    /// Minimum exclusive motion threshold for small-motion B groups.
    pub motion_floor: u8,
    /// Maximum controller QP for conventional and moving Live ABR pairs.
    pub pair_qp: [u8; 2],
    /// P costs in tenths for intervals of one through four, each 1..=255.
    pub anchor_tenths: [u8; 4],
    /// Divide the cheaper one-sided estimate by this nonzero value.
    pub b_cost_divisor: u8,
}

impl Default for GroupTuning {
    fn default() -> Self {
        Self {
            reuse_distance: 8,
            motion_floor: 1,
            pair_qp: [32, 40],
            anchor_tenths: [10, 11, 16, 23],
            b_cost_divisor: 3,
        }
    }
}

/// Codec-local tuning. Start from the measured defaults and override individual values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Tuning {
    /// Picture-level quantizer offsets.
    pub qp: TemporalQp,
    /// B-group scheduling policy.
    pub groups: GroupTuning,
}

impl H264Encoder {
    /// Current policy, retained across reset.
    pub fn tuning(&self) -> Tuning {
        self.tuning
    }

    /// Apply atomically before submission or after reset. QP offsets including
    /// combined B offsets must fit −51..=51. Rate control still enforces VBV.
    pub fn set_tuning(&mut self, tuning: Tuning) -> Result<(), Error> {
        let q = tuning.qp;
        let g = tuning.groups;
        if self.finished
            || self.last_qp.is_some()
            || self.in_flight() != 0
            || g.motion_floor > g.reuse_distance
            || g.pair_qp.iter().any(|&p| p > 51)
            || g.b_cost_divisor == 0
            || g.anchor_tenths.contains(&0)
            || [
                q.live_idr,
                q.recording_idr,
                q.flash,
                q.before_cut,
                q.paired_p[0],
                q.paired_p[1],
                q.b_after_even,
                q.b_after_odd,
                q.outer_b_delta,
            ]
            .iter()
            .any(|p| p.unsigned_abs() > 51)
            || [q.b_after_odd, q.b_after_even]
                .iter()
                .any(|&p| (i16::from(p) + i16::from(q.outer_b_delta)).unsigned_abs() > 51)
        {
            return Err(Error::Range);
        }
        self.tuning = tuning;
        Ok(())
    }
}

#[test]
fn temporal_positions_keep_parity_at_frame_num_wrap() {
    let qp = TemporalQp {
        b_after_odd: 5,
        b_after_even: 7,
        outer_b_delta: 3,
        ..Default::default()
    };
    assert_eq!(qp.disposable(0, 2, 1), 5);
    assert_eq!(qp.disposable(3, 3, 1), 7);
    assert_eq!([3, 2, 1].map(|n| qp.disposable(3, 4, n)), [10, 7, 10]);
}

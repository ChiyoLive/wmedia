//! Session-wide picture identities. Pixel storage is sharded by slice.
//! Only completed, budget-approved reference pictures advance the slots.
use super::{EncodingMode, Error, H264Encoder, Slice, Vbv};
use wmedia_core::ColorTags;

/// Maximum short-term P search depth. Independent of the disposable B limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PReferences {
    /// Four for reordered Recording CRF with RDO and flat B groups,
    /// two for other reordered Recording RDO, one elsewhere.
    #[default]
    Auto,
    /// Restrict P prediction to the last anchor.
    One,
    /// Advertise two slots, even without B pictures. RDO may search both.
    Two,
}

// Display position within the current GOP. Never use the wrapping bitstream
// POC or frame_num to index pixel storage or identify a lookahead entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct PictureId(pub u32);

/// One future anchor and the disposable pictures that precede it.
/// A flash can make the previous anchor farther away than the group size.
#[derive(Clone, Copy, Debug)]
pub(super) struct Group {
    past: PictureId,
    pub future: PictureId,
    pub count: usize,
}

impl Group {
    pub fn distances(self, index: usize) -> [usize; 2] {
        let right = self.count - index;
        [(self.future.0 - self.past.0) as usize - right, right]
    }
}

#[derive(Default)]
pub(super) struct Dpb {
    recent: Option<PictureId>,
    // Newest first. Retain a contiguous prefix of earlier P/IDR anchors.
    history: [Option<PictureId>; 3],
    // A reference midpoint advances frame_num without displacing either
    // P anchor. Remember gaps across wrap and consecutive pyramids.
    // QP parity counts only anchors, independent of frame_num.
    pub recent_even: bool,
    after_recent: bool,
    between: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum References {
    Intra,
    Recent,
    /// Number of active references preceding the recent anchor.
    History(usize),
    Bidirectional([usize; 2]),
}

impl Dpb {
    // Measured in display frames. POC and frame_num both wrap,
    // and a cut, a flash or a shorter B group can change the stride.
    // Limit extrapolation across large gaps. Missing slots are unused.
    pub fn anchor_spans(&self, current: PictureId) -> [u8; 4] {
        let [a, b, c] = self.history;
        [self.recent, a, b, c].map(|id| {
            id.map_or(1, |past| {
                current.0.saturating_sub(past.0).clamp(1, 64) as u8
            })
        })
    }

    pub fn plan_group(&self, first: u32, count: usize) -> Result<Group, Error> {
        let past = self.recent.ok_or(Error::Range)?;
        if first <= past.0 || !(1..=3).contains(&count) {
            return Err(Error::Range);
        }
        let future = PictureId(first.checked_add(count as u32).ok_or(Error::Range)?);
        Ok(Group {
            past,
            future,
            count,
        })
    }

    pub fn references(
        &self,
        kind: Slice,
        current: PictureId,
        dual: bool,
    ) -> Result<References, Error> {
        if matches!(kind, Slice::Idr(_)) {
            return Ok(References::Intra);
        }
        let recent = self.recent.ok_or(Error::Range)?;
        if matches!(kind, Slice::Bidirectional(_)) {
            let older = self.history[0].ok_or(Error::Range)?;
            if !(older < current && current < recent) {
                return Err(Error::Range);
            }
            return Ok(References::Bidirectional([
                (current.0 - older.0) as usize,
                (recent.0 - current.0) as usize,
            ]));
        }
        if current <= recent {
            return Err(Error::Range);
        }
        Ok(
            if dual && self.history[0].is_some() && matches!(kind, Slice::Predicted(_)) {
                References::History(self.history.iter().flatten().count())
            } else {
                References::Recent
            },
        )
    }

    pub fn pyramid_role(&self, kind: Slice, dual: bool) -> Option<wmedia_h264::PyramidRole> {
        matches!(kind, Slice::Predicted(_) | Slice::Disposable(_)).then_some(
            wmedia_h264::PyramidRole::Anchor {
                recent_gap: 1 + u8::from(self.after_recent),
                older_gap: dual.then_some(1 + u8::from(self.between)),
            },
        )
    }

    pub fn commit_middle(&mut self) {
        self.after_recent = true;
    }

    /// Return the number of earlier anchors to preserve in every band.
    pub fn commit(&mut self, id: PictureId, depth: usize) -> usize {
        self.recent_even = id.0 == 0 || !self.recent_even;
        self.between = depth != 0 && self.after_recent;
        self.after_recent = false;
        self.history.rotate_right(1);
        self.history[0] = self.recent;
        self.history[depth..].fill(None);
        self.recent = Some(id);
        self.history.iter().flatten().count()
    }
    pub fn retire_older(&mut self) {
        self.history.fill(None);
    }
}

impl H264Encoder {
    /// P prediction policy retained across resets and mode changes.
    pub fn p_references(&self) -> PReferences {
        self.p_references
    }

    /// Select P search depth on a fresh or reset High session. Obtain the
    /// stream snapshot after configuration. Two reserves decoder capacity
    /// independently of RDO. No change to input timestamps or queue depth.
    pub fn set_p_references(&mut self, policy: PReferences) -> Result<(), Error> {
        if self.finished || self.in_flight() != 0 || self.last_qp.is_some() || !self.bands[0].high()
        {
            return Err(Error::Range);
        }
        if !self.reordered
            && (self.p_references == PReferences::Two) != (policy == PReferences::Two)
        {
            self.publish_layout(false, false, policy)?;
        }
        self.p_references = policy;
        Ok(())
    }

    pub(super) fn dual_search(&self) -> bool {
        match self.p_references {
            PReferences::Auto => self.reordered && self.rdo == Some(EncodingMode::Recording),
            PReferences::One => false,
            PReferences::Two => self.rdo.is_some(),
        }
    }

    // The PPS and the slice writer must agree even when no exposure
    // correction is selected for any of the active references.
    pub(super) fn use_weights(&self, reordered: bool, pyramid: bool) -> bool {
        reordered
            && !pyramid
            && self.encoding_mode() == EncodingMode::Recording
            && self.rate.is_crf()
    }

    pub(super) fn publish_layout(
        &mut self,
        reordered: bool,
        pyramid: bool,
        policy: PReferences,
    ) -> Result<(), Error> {
        let weighted_p = self.use_weights(reordered, pyramid);
        let layout = if pyramid {
            super::Layout::HighPyramid
        } else if weighted_p {
            super::Layout::HighWeighted
        } else if reordered {
            super::Layout::HighReordered
        } else if policy == PReferences::Two {
            super::Layout::HighDual
        } else {
            super::Layout::High
        };
        self.publish(layout, self.color)?;
        self.reordered = reordered;
        self.pyramid = pyramid;
        self.weighted_p = weighted_p;
        self.dpb = Dpb::default();
        for band in &mut self.bands {
            band.clear_reorder()
        }
        Ok(())
    }

    /// Colour tags written to the VUI. `None`, the default, leaves the
    /// interpretation to the player.
    pub fn color(&self) -> Option<ColorTags> {
        self.color
    }

    /// Describe the colours of the input on a fresh or reset session. The
    /// samples are not converted. Obtain the stream snapshot afterwards.
    /// Reset and mode changes preserve the tags.
    pub fn set_color(&mut self, color: Option<ColorTags>) -> Result<(), Error> {
        if self.finished || self.in_flight() != 0 || self.last_qp.is_some() {
            return Err(Error::Range);
        }
        if color != self.color {
            self.publish(self.layout, color)?;
        }
        Ok(())
    }

    /// Allow an ABR session to exceed its target for a while, but never this
    /// limit. Without one, the target also bounds every burst beyond the
    /// ABR `vbv_buffer`. To benefit from a limit, choose a `vbv_buffer` of
    /// several seconds and a limit of about one second at the higher rate.
    ///
    /// Requires ABR and a fresh or reset session. The limit must be at least
    /// the target and hold one frame interval. It selects the published
    /// level, so obtain the stream snapshot afterwards. Reset preserves it.
    pub fn set_max_bitrate(&mut self, limit: Option<Vbv>) -> Result<(), Error> {
        if self.finished || self.in_flight() != 0 || self.last_qp.is_some() {
            return Err(Error::Range);
        }
        let next = self.lookahead.as_ref().and_then(|q| q.next_rate);
        if limit.is_some_and(|l| next.is_some_and(|n| n > l.bitrate)) {
            return Err(Error::Range);
        }
        let previous = self.rate;
        self.rate.set_peak(limit)?;
        let result = self.publish(self.layout, self.color);
        if result.is_err() {
            self.rate = previous;
        }
        result
    }

    fn publish(&mut self, layout: super::Layout, color: Option<ColorTags>) -> Result<(), Error> {
        // A fresh session can already have a rate request queued for its
        // first input. Reset can discard it, so cover both rates.
        let mut vbv = self.rate.vbv();
        if let (Some(v), Some(next)) = (&mut vbv, self.lookahead.as_ref().and_then(|q| q.next_rate))
        {
            v.bitrate = v.bitrate.max(next);
        }
        let sets =
            super::ParameterSets::tagged(self.stream.media, self.period, layout, vbv, color)?;
        self.level_max_bitrate = sets.max_bitrate();
        self.stream = super::StreamDesc::for_codec::<super::H264>(&sets, self.stream.time_base);
        self.layout = layout;
        self.color = color;
        Ok(())
    }
}

#[test]
fn planned_references_survive_wrap_retries_and_disposable_pictures() {
    let mut dpb = Dpb::default();
    dpb.commit(PictureId(126), 0);
    assert_eq!(
        dpb.references(Slice::Predicted(0), PictureId(130), true),
        Ok(References::Recent)
    );
    dpb.commit(PictureId(130), 1);
    for _ in 0..2 {
        assert_eq!(
            dpb.references(Slice::Bidirectional(1), PictureId(127), false),
            Ok(References::Bidirectional([1, 3]))
        );
        assert_eq!(
            dpb.references(Slice::Disposable(1), PictureId(131), true),
            Ok(References::Recent)
        );
        assert_eq!(
            dpb.references(Slice::Predicted(1), PictureId(132), true),
            Ok(References::History(1))
        );
    }
    dpb.retire_older();
    assert!(
        dpb.references(Slice::Bidirectional(1), PictureId(127), true)
            .is_err()
    );
    dpb.commit(PictureId(0), 0);
    assert_eq!(
        dpb.references(Slice::Predicted(1), PictureId(1), true),
        Ok(References::Recent)
    );
}

#[test]
fn deep_history_is_contiguous_across_wrap_and_empty_after_idr() {
    let mut dpb = Dpb::default();
    assert_eq!(dpb.commit(PictureId(0), 0), 0);
    for n in 1..=40 {
        let num = (n % 16) as u8;
        let next = PictureId(n * 4);
        let active = (n as usize - 1).min(3);
        for _ in 0..2 {
            assert_eq!(
                dpb.references(Slice::Predicted(num), next, true),
                Ok(if active == 0 {
                    References::Recent
                } else {
                    References::History(active)
                })
            );
        }
        assert_eq!(dpb.commit(next, 3), (n as usize).min(3));
        assert_eq!(
            dpb.references(Slice::Bidirectional(num), PictureId(next.0 - 1), false),
            Ok(References::Bidirectional([3, 1]))
        );
    }
    assert_eq!(dpb.history, [156, 152, 148].map(|n| Some(PictureId(n))));
    assert_eq!(dpb.commit(PictureId(0), 0), 0);
    assert_eq!(dpb.history, [None; 3]);
    assert_eq!(
        dpb.references(Slice::Predicted(1), PictureId(2), true),
        Ok(References::Recent)
    );
}

#[test]
fn anchor_distances_survive_wrap_and_reset_at_idr() {
    let mut dpb = Dpb::default();
    assert_eq!(dpb.anchor_spans(PictureId(0)), [1; 4]);
    for id in [0, 123, 126, 130] {
        dpb.commit(PictureId(id), 3);
    }
    assert_eq!(dpb.anchor_spans(PictureId(132)), [2, 6, 9, 64]);
    dpb.commit_middle();
    assert_eq!(dpb.anchor_spans(PictureId(134)), [4, 8, 11, 64]);
    dpb.commit(PictureId(0), 0);
    assert_eq!(dpb.anchor_spans(PictureId(3)), [3, 1, 1, 1]);
}

#[test]
fn selected_group_uses_the_committed_anchor_across_a_flash() {
    let mut dpb = Dpb::default();
    dpb.commit(PictureId(5), 0);
    let group = dpb.plan_group(7, 3).unwrap();
    assert_eq!(group.future, PictureId(10));
    assert!(dpb.plan_group(7, 0).is_err());
    assert!(dpb.plan_group(u32::MAX - 1, 2).is_err());
    dpb.commit(group.future, 1);
    for i in 0..3 {
        let expected = group.distances(i);
        let emitted = dpb
            .references(Slice::Bidirectional(2), PictureId(7 + i as u32), false)
            .unwrap();
        assert_eq!(emitted, References::Bidirectional(expected));
        assert_eq!(expected, [i + 2, 3 - i]);
    }
}

#[test]
fn consecutive_midpoints_advance_frame_num_but_not_anchor_parity() {
    let mut dpb = Dpb::default();
    dpb.commit(PictureId(0), 0);
    for i in 1..=35 {
        dpb.commit(PictureId(i * 4), 1);
        dpb.commit_middle();
        assert_eq!(dpb.recent_even, i % 2 == 0);
        if i >= 2 {
            assert!(matches!(
                dpb.pyramid_role(Slice::Predicted(1), true),
                Some(wmedia_h264::PyramidRole::Anchor {
                    recent_gap: 2,
                    older_gap: Some(2)
                })
            ));
        }
    }
    dpb.commit(PictureId(0), 0);
    assert!(dpb.recent_even);
}

//! Session-wide picture identities. Pixel storage is sharded by slice.
//! Only completed, budget-approved reference pictures advance the slots.
use super::{EncodingMode, Error, H264Encoder, Slice};

/// Maximum short-term P search depth. Independent of the disposable B limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PReferences {
    /// Two for reordered Recording RDO, one elsewhere.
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
    older: Option<PictureId>,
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
    Both,
    Bidirectional([usize; 2]),
}

impl Dpb {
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
            let older = self.older.ok_or(Error::Range)?;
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
            if dual && self.older.is_some() && matches!(kind, Slice::Predicted(_)) {
                References::Both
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

    pub fn commit(&mut self, id: PictureId, keep_previous: bool) {
        self.recent_even = id.0 == 0 || !self.recent_even;
        self.between = keep_previous && self.after_recent;
        self.after_recent = false;
        self.older = if keep_previous { self.recent } else { None };
        self.recent = Some(id);
    }
    pub fn retire_older(&mut self) {
        self.older = None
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

    pub(super) fn publish_layout(
        &mut self,
        reordered: bool,
        pyramid: bool,
        policy: PReferences,
    ) -> Result<(), Error> {
        let layout = if pyramid {
            super::Layout::HighPyramid
        } else if reordered {
            super::Layout::HighReordered
        } else if policy == PReferences::Two {
            super::Layout::HighDual
        } else {
            super::Layout::High
        };
        // A fresh session can already have a rate request queued for its
        // first input. Reset can discard it, so cover both rates.
        let mut vbv = self.rate.vbv();
        if let (Some(v), Some(next)) = (&mut vbv, self.lookahead.as_ref().and_then(|q| q.next_rate))
        {
            v.bitrate = v.bitrate.max(next);
        }
        let sets = super::ParameterSets::progressive(self.stream.media, self.period, layout, vbv)?;
        self.level_max_bitrate = sets.max_bitrate();
        self.stream = super::StreamDesc::for_codec::<super::H264>(&sets, self.stream.time_base);
        self.reordered = reordered;
        self.pyramid = pyramid;
        self.dpb = Dpb::default();
        for band in &mut self.bands {
            band.clear_reorder()
        }
        Ok(())
    }
}

#[test]
fn planned_references_survive_wrap_retries_and_disposable_pictures() {
    let mut dpb = Dpb::default();
    dpb.commit(PictureId(126), false);
    assert_eq!(
        dpb.references(Slice::Predicted(0), PictureId(130), true),
        Ok(References::Recent)
    );
    dpb.commit(PictureId(130), true);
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
            Ok(References::Both)
        );
    }
    dpb.retire_older();
    assert!(
        dpb.references(Slice::Bidirectional(1), PictureId(127), true)
            .is_err()
    );
    dpb.commit(PictureId(0), false);
    assert_eq!(
        dpb.references(Slice::Predicted(1), PictureId(1), true),
        Ok(References::Recent)
    );
}

#[test]
fn selected_group_uses_the_committed_anchor_across_a_flash() {
    let mut dpb = Dpb::default();
    dpb.commit(PictureId(5), false);
    let group = dpb.plan_group(7, 3).unwrap();
    assert_eq!(group.future, PictureId(10));
    assert!(dpb.plan_group(7, 0).is_err());
    assert!(dpb.plan_group(u32::MAX - 1, 2).is_err());
    dpb.commit(group.future, true);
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
    dpb.commit(PictureId(0), false);
    for i in 1..=35 {
        dpb.commit(PictureId(i * 4), true);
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
    dpb.commit(PictureId(0), false);
    assert!(dpb.recent_even);
}

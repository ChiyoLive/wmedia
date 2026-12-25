//! Parameter sets and slice headers of the streams this encoder produces.
use crate::{Branch, Error, References, picture::PredictionWeight, slices::Job};
use wmedia_core::{ColorTags, TimeBase, Video};
use wmedia_h264::{
    Deblocking, FilteredEdges, ListChange, Marking, ParameterSets, PictureOrder, Pps, Restrictions,
    SliceHeader, SliceKind, SliceOrder, Sps, Timing, Vbv, Vui, Weight, WeightedB, Weights,
    bits::BitWriter,
};

/// Profile and decoded picture buffer combinations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layout {
    /// Constrained Baseline with one reference.
    Baseline,
    /// Main with one reference.
    Main,
    /// High with one reference.
    High,
    /// High with two P references in display order.
    HighDual,
    /// High with two anchors and disposable B pictures.
    HighReordered,
    /// High with four decoder slots for explicitly weighted P pictures
    /// and implicit weights on disposable B pictures.
    HighWeighted,
    /// High with a reference B picture and four decoder slots.
    HighPyramid,
}

impl Layout {
    /// The nominal frame interval is independent of the packet time base.
    pub fn sets(
        self,
        size: Video,
        interval: TimeBase,
        vbv: Option<Vbv>,
        color: Option<ColorTags>,
    ) -> Result<ParameterSets, Error> {
        let (profile, reference_frames, reorder_frames) = match self {
            Self::Baseline => (66, 1, 0),
            Self::Main => (77, 1, 0),
            Self::High => (100, 1, 0),
            Self::HighDual => (100, 2, 0),
            Self::HighReordered => (100, 2, 1),
            Self::HighWeighted => (100, 4, 1),
            Self::HighPyramid => (100, 4, 2),
        };
        let (width, height) = (size.width.get(), size.height.get());
        if (width | height) & 1 != 0 {
            return Err(Error::Internal);
        }
        let (units, rate) = interval.ratio();
        let padding = |n: u32| (n.wrapping_neg() % 16) / 2;
        let mut sps = Sps {
            profile,
            constraints: if self == Self::High { 0x0c } else { 0xc0 },
            order: if reorder_frames > 0 {
                PictureOrder::Explicit { bits: 8 }
            } else {
                PictureOrder::Decoding
            },
            reference_frames,
            width_mbs: width.div_ceil(16),
            height_units: height.div_ceil(16),
            crop: [0, padding(width), 0, padding(height)],
            vui: Some(Vui {
                color,
                timing: Some(Timing {
                    units,
                    scale: rate.checked_mul(2).ok_or(Error::Internal)?,
                    // Permit capture gaps.
                    fixed: false,
                }),
                restrictions: (reference_frames > 1 || self == Self::High).then_some(
                    Restrictions {
                        motion_over_edges: true,
                        picture_bytes_denominator: 2,
                        macroblock_bits_denominator: 1,
                        log2_motion: [16; 2],
                        reorder_frames,
                        buffered_frames: reference_frames.into(),
                    },
                ),
                ..Vui::default()
            }),
            ..Sps::default()
        };
        sps.select_level(vbv)?;
        if self == Self::High {
            sps.constraints = 0x0c;
        }
        let weighted = self == Self::HighWeighted;
        let pps = Pps {
            cabac: profile != 66,
            weighted_p: weighted,
            weighted_b: if weighted {
                WeightedB::Implicit
            } else {
                WeightedB::Off
            },
            transform_8x8: profile == 100,
            ..Pps::default()
        };
        Ok(ParameterSets::new(sps, pps)?)
    }
}

/// Coded picture type with idr_pic_id or frame_num.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Slice {
    /// Random access, resets frame_num to zero.
    Idr(u16),
    /// Short-term reference.
    Predicted(u8),
    /// P picture that is not a reference. The next reference P picture
    /// repeats this frame_num.
    Disposable(u8),
    /// B picture between two reference anchors.
    Bidirectional(u8),
}

/// Distance in reference pictures from a P picture to the newest anchor and
/// from there to the second one, if active. Two if a reference B lies between.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AnchorGaps {
    pub recent: u8,
    pub older: Option<u8>,
}

// The references share one denominator per component group. Pure offsets
// use exponent zero.
fn weights(entries: &[[PredictionWeight; 3]]) -> Weights {
    let scaled = |group: std::ops::Range<usize>| {
        let changed = |w: &PredictionWeight| w.scale != PredictionWeight::IDENTITY.scale;
        entries.iter().any(|e| e[group.clone()].iter().any(changed))
    };
    let denominators = [scaled(0..1), scaled(1..3)].map(|scaled| if scaled { 6 } else { 0 });
    let list = entries
        .iter()
        .map(|entry| {
            std::array::from_fn(|i| Weight {
                scale: i16::from(entry[i].scale) >> (6 - denominators[i.min(1)]),
                offset: entry[i].offset,
            })
        })
        .collect();
    Weights {
        denominators,
        lists: [list, Vec::new()],
    }
}

impl Job {
    /// Write a slice header. The picture order count advances by two per
    /// display frame, modulo 256. Split pictures never filter across slices.
    pub fn header(
        &self,
        writer: &mut BitWriter,
        sets: &ParameterSets,
        first_mb: u32,
        qp: u8,
        weight: [PredictionWeight; 3],
    ) -> Result<(), Error> {
        let explicit = matches!(sets.sps().order, PictureOrder::Explicit { .. });
        let b = matches!(self.kind, Slice::Bidirectional(_));
        if (!self.split && first_mb != 0) || explicit != self.poc.is_some() || (b && !explicit) {
            return Err(Error::Internal);
        }
        let filtered = if b {
            self.b_prediction.deblock
        } else {
            self.split || self.filter
        };
        let mut header = SliceHeader {
            first_mb,
            order: SliceOrder {
                low_bits: self.poc.unwrap_or(0).into(),
                ..SliceOrder::default()
            },
            active: [1; 2],
            qp: qp.try_into().map_err(|_| Error::Internal)?,
            deblocking: Deblocking {
                edges: match (filtered, self.split) {
                    (false, _) => FilteredEdges::None,
                    (true, true) => FilteredEdges::WithinSlice,
                    (true, false) => FilteredEdges::All,
                },
                ..Deblocking::default()
            },
            ..SliceHeader::default()
        };
        match self.kind {
            Slice::Idr(id) => {
                header.kind = SliceKind::I;
                header.idr = Some(id);
                header.reference = true;
                header.marking = Marking::Idr {
                    discard_output: false,
                    long_term: false,
                };
            }
            Slice::Predicted(number) | Slice::Disposable(number) => {
                header.frame_num = number.into();
                header.reference = matches!(self.kind, Slice::Predicted(_));
                let older = match self.references {
                    References::History(count) => count,
                    _ => 0,
                };
                header.active[0] = 1 + older as u8;
                if let Some(gaps) = self.gaps
                    && (gaps.recent != 1 || gaps.older == Some(2))
                {
                    header.reorder[0] = [Some(gaps.recent), gaps.older]
                        .into_iter()
                        .flatten()
                        .map(|gap| ListChange::Back(gap.into()))
                        .collect();
                }
                if sets.pps().weighted_p {
                    // Only the most recent reference is weighted.
                    let mut entries = [[PredictionWeight::IDENTITY; 3]; 4];
                    entries[0] = weight;
                    header.weights = Some(weights(entries.get(..=older).ok_or(Error::Internal)?));
                }
            }
            Slice::Bidirectional(number) => {
                header.kind = SliceKind::B;
                header.frame_num = number.into();
                header.reference = self.branch == Branch::Middle;
                header.spatial_direct = self.temporal_scale().is_none();
            }
        }
        Ok(header.write(writer, sets.sps(), sets.pps())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUTS: [Layout; 7] = [
        Layout::Baseline,
        Layout::Main,
        Layout::High,
        Layout::HighDual,
        Layout::HighReordered,
        Layout::HighWeighted,
        Layout::HighPyramid,
    ];

    fn size(width: u32, height: u32) -> Video {
        Video::new(width, height).unwrap()
    }

    #[test]
    fn layouts_describe_size_rate_colour_and_reordering() {
        let interval = TimeBase::new(1001, 60_000).unwrap();
        for (layout, (references, reorder)) in
            LAYOUTS
                .into_iter()
                .zip([(1, 0), (1, 0), (1, 0), (2, 0), (2, 1), (4, 1), (4, 2)])
        {
            for color in [None, Some(ColorTags::BT709), Some(ColorTags::BT2020)] {
                let sets = layout
                    .sets(size(1920, 1080), interval, None, color)
                    .unwrap();
                let sps = sets.sps();
                assert_eq!(sps.size(), Some(size(1920, 1080)));
                assert_eq!(sps.interval(), Some(interval));
                assert_eq!((sps.color(), sps.level), (color, 42));
                assert_eq!(sps.reference_frames, references);
                let limits = sps.vui.as_ref().unwrap().restrictions;
                assert_eq!(limits.map_or(0, |l| l.reorder_frames), reorder);
                let ordered = matches!(sps.order, PictureOrder::Explicit { .. });
                assert_eq!(ordered, reorder != 0);
            }
            let bad = ColorTags {
                matrix: 0,
                ..ColorTags::BT709
            };
            assert!(
                layout
                    .sets(size(16, 16), interval, None, Some(bad))
                    .is_err()
            );
        }
    }

    #[test]
    fn levels_cover_wide_crops_and_refuse_odd_or_huge_sizes() {
        let fps = |f| TimeBase::new(1, f).unwrap();
        for layout in LAYOUTS {
            let level = |size, fps| layout.sets(size, fps, None, None).map(|s| s.sps().level);
            assert_eq!(level(size(2340, 1080), fps(30)), Ok(50));
            assert!(level(size(2340, 1080), fps(60)).is_err());
            assert!(level(size(15, 16), fps(30)).is_err());
            assert!(level(size(u32::MAX - 1, u32::MAX - 1), fps(30)).is_err());
        }
    }

    #[test]
    fn weights_share_a_denominator_only_where_something_is_scaled() {
        let same = PredictionWeight::IDENTITY;
        let offset = PredictionWeight { offset: -7, ..same };
        let contrast = PredictionWeight {
            scale: 96,
            offset: 3,
        };
        let w = weights(&[[contrast, same, offset], [same; 3]]);
        assert_eq!(w.denominators, [6, 0]);
        let expected = |scale, offset| Weight { scale, offset };
        assert_eq!(
            w.lists[0],
            [
                [expected(96, 3), expected(1, 0), expected(1, -7)],
                [expected(64, 0), expected(1, 0), expected(1, 0)]
            ]
        );
    }
}

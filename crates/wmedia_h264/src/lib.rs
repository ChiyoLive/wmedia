#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

pub mod avc;
pub mod bits;
pub mod cavlc;
mod color;
pub use color::ColorTags;
mod level;
pub use level::Vbv;
use level::{L5_FRAME_MBS, Level};
pub mod nal;
mod sps;
pub use sps::BaselineInfo;

use bits::BitWriter;
use wmedia_core::{Bytes, Codec, CodecId, FramingId, TimeBase, Video};

/// Errors for the progressive 8-bit 4:2:0 syntax subset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// Syntax element or configuration outside the supported range.
    Range,
    /// Even the maximum QP exceeded the available VBV budget.
    BufferExceeded,
    /// Unexpected end of bitstream.
    Truncated,
    /// Malformed Annex B framing or emulation prevention.
    InvalidNal,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Range => "unsupported H.264 syntax value or configuration",
            Self::BufferExceeded => "frame exceeds available VBV budget",
            Self::Truncated => "truncated H.264 syntax element",
            Self::InvalidNal => "invalid H.264 NAL unit",
        })
    }
}
impl std::error::Error for Error {}

/// H.264 video with one complete access unit per packet.
pub struct H264;

/// Validated Constrained Baseline, Main or High parameter sets in Annex B format.
pub struct ParameterSets {
    size: Video,
    data: Bytes,
    max_bitrate: u32,
}

impl Codec for H264 {
    type Media = Video;
    type Config = ParameterSets;
    const ID: CodecId = CodecId("h264");
    fn describe(config: &ParameterSets) -> (Video, FramingId, Bytes) {
        (config.size, FramingId("h264/annex-b"), config.data.clone())
    }
}

/// Supported profile and decoded picture buffer combinations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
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

impl ParameterSets {
    /// A progressive Constrained Baseline sequence. The nominal frame
    /// interval is independent of the application's packet time base.
    pub fn baseline(size: Video, interval: TimeBase) -> Result<Self, Error> {
        Self::progressive(size, interval, Layout::Baseline, None)
    }

    /// Main profile with CABAC and one progressive reference.
    pub fn main(size: Video, interval: TimeBase) -> Result<Self, Error> {
        Self::progressive(size, interval, Layout::Main, None)
    }

    /// High profile, 8-bit 4:2:0, CABAC, flat scaling and optional 8×8 transforms.
    pub fn high(size: Video, interval: TimeBase) -> Result<Self, Error> {
        Self::progressive(size, interval, Layout::High, None)
    }

    /// High profile with two short-term references, explicit eight-bit POC
    /// and one frame of display reordering. Use [reordered_header].
    pub fn high_reordered(size: Video, interval: TimeBase) -> Result<Self, Error> {
        Self::progressive(size, interval, Layout::HighReordered, None)
    }

    /// Same picture order as [Self::high_reordered], with up to four
    /// short-term references. P slices use explicit list 0 weights and
    /// B slices use implicit weights derived from picture order counts.
    /// Use [weighted_p_header] for P slices even for identity weights.
    pub fn high_weighted(size: Video, interval: TimeBase) -> Result<Self, Error> {
        Self::progressive(size, interval, Layout::HighWeighted, None)
    }

    /// High profile with a reference midpoint in three-B groups.
    /// Two pictures of reordering and up to four short-term references.
    pub fn high_pyramid(size: Video, interval: TimeBase) -> Result<Self, Error> {
        Self::progressive(size, interval, Layout::HighPyramid, None)
    }

    /// High profile with two short-term references, no B pictures and
    /// display order inferred from frame_num. No DTS shift is required.
    pub fn high_dual(size: Video, interval: TimeBase) -> Result<Self, Error> {
        Self::progressive(size, interval, Layout::HighDual, None)
    }

    /// VCL bitrate ceiling of the signalled profile and level, in bits per second.
    pub fn max_bitrate(&self) -> u32 {
        self.max_bitrate
    }

    /// Select the lowest supported level for coded geometry, nominal frame
    /// interval, decoder slots and optional VBV bounds. Without VBV the
    /// caller remains responsible for actual bitrate and buffer usage.
    pub fn progressive(
        size: Video,
        interval: TimeBase,
        layout: Layout,
        vbv: Option<Vbv>,
    ) -> Result<Self, Error> {
        Self::tagged(size, interval, layout, vbv, None)
    }

    /// Same as [Self::progressive], with colour tags in the VUI. `None`
    /// leaves the interpretation of the samples to the player.
    pub fn tagged(
        size: Video,
        interval: TimeBase,
        layout: Layout,
        vbv: Option<Vbv>,
        color: Option<ColorTags>,
    ) -> Result<Self, Error> {
        let (profile, dpb_frames) = match layout {
            Layout::Baseline => (66, 1),
            Layout::Main => (77, 1),
            Layout::High => (100, 1),
            Layout::HighDual | Layout::HighReordered => (100, 2),
            Layout::HighPyramid | Layout::HighWeighted => (100, 4),
        };
        let pyramid = layout == Layout::HighPyramid;
        let weighted = layout == Layout::HighWeighted;
        let reorder = pyramid || weighted || layout == Layout::HighReordered;
        let cabac = profile != 66;
        let (width, height) = (size.width.get(), size.height.get());
        let (cols, rows) = (width.div_ceil(16), height.div_ceil(16));
        let (num, den) = interval.ratio();
        let scale = den.checked_mul(2).ok_or(Error::Range)?;
        if (width | height) & 1 != 0 {
            return Err(Error::Range);
        }
        let level = Level::select(cols, rows, interval, dpb_frames, profile, vbv)?;
        let (constraints, level_idc) = level.signalling(profile);
        let mut data = Vec::new();
        let mut s = BitWriter::default();
        s.bits(profile, 8)?; // profile_idc
        s.bits(constraints, 8)?;
        s.bits(level_idc, 8)?;
        s.ue(0); // SPS
        if profile == 100 {
            s.ue(1); // chroma_format_idc
            s.ue(0); // bit_depth_luma_minus8
            s.ue(0); // bit_depth_chroma_minus8
            s.flag(false); // transform bypass
            s.flag(false); // no scaling list
        }
        s.ue(0); // four frame_num bits
        if reorder {
            s.ue(0);
            s.ue(4); // log2_max_pic_order_cnt_lsb_minus4
        } else {
            s.ue(2); // POC derived from frame_num
        }
        s.ue(dpb_frames); // max_num_ref_frames
        s.flag(false); // no frame_num gaps
        s.ue(cols - 1);
        s.ue(rows - 1);
        s.flag(true); // progressive
        s.flag(true); // direct_8x8_inference_flag
        let crop = (cols * 16 - width, rows * 16 - height);
        s.flag(crop != (0, 0));
        if crop != (0, 0) {
            for n in [0, crop.0 / 2, 0, crop.1 / 2] {
                s.ue(n);
            }
        }
        s.flag(true); // VUI
        s.bits(0, 2)?; // no aspect or overscan
        s.flag(color.is_some());
        if let Some(color) = color {
            color.write(&mut s)?;
        }
        s.flag(false); // no chroma location
        s.flag(true);
        s.bits(num, 32)?;
        s.bits(scale, 32)?;
        s.flag(false); // permit capture gaps
        s.bits(0, 3)?; // no HRD or pic_struct
        let restricted = dpb_frames > 1;
        s.flag(restricted);
        if restricted {
            s.flag(true); // motion_vectors_over_pic_boundaries_flag
            for n in [
                2,
                1,
                16,
                16,
                u32::from(reorder) + u32::from(pyramid),
                dpb_frames,
            ] {
                s.ue(n);
            }
        }
        nal::append_annex_b(&mut data, 0x67, &s.finish_rbsp())?;

        let mut p = BitWriter::default();
        p.ue(0); // PPS
        p.ue(0); // SPS
        p.flag(cabac); // entropy_coding_mode_flag
        p.flag(false); // no field POC
        p.ue(0); // one slice group
        p.ue(0);
        p.ue(0);
        p.flag(weighted); // weighted_pred_flag
        p.bits(if weighted { 2 } else { 0 }, 2)?; // weighted_bipred_idc
        p.se(0); // initial QP 26
        p.se(0);
        p.se(0); // chroma offset
        p.flag(true); // deblocking control
        p.flag(false);
        p.flag(false);
        if profile == 100 {
            p.flag(true); // transform_8x8_mode_flag
            p.flag(false); // pic_scaling_matrix_present_flag
            p.se(0); // second_chroma_qp_index_offset
        }
        nal::append_annex_b(&mut data, 0x68, &p.finish_rbsp())?;
        Ok(Self {
            size,
            data: data.into(),
            max_bitrate: level.max_bitrate(profile),
        })
    }
}

/// Start an IDR I-slice using PPS zero. Loop filtering is disabled in P0.
pub fn idr_header(w: &mut BitWriter, id: u16, qp: u8) -> Result<(), Error> {
    slice_header(w, Slice::Idr(id), qp, false)
}

/// Progressive slices. B pictures require [reordered_header].
#[derive(Clone, Copy, Debug)]
pub enum Slice {
    /// Random access, resets frame_num to zero.
    Idr(u16),
    /// Short-term reference, with a four-bit frame_num.
    Predicted(u8),
    /// Non-reference P picture. Use NAL ref_idc zero and repeat this
    /// frame_num on the next reference P picture with POC type 2.
    Disposable(u8),
    /// Non-reference B picture between two reference anchors.
    Bidirectional(u8),
}

/// Write the slice header for the baseline parameter sets, with zero filter offsets.
pub fn slice_header(w: &mut BitWriter, slice: Slice, qp: u8, filter: bool) -> Result<(), Error> {
    progressive_header(w, slice, qp, filter, false)
}

/// Write a progressive slice header matching the selected PPS. CABAC uses
/// initialization set zero and starts on a byte boundary.
pub fn progressive_header(
    w: &mut BitWriter,
    slice: Slice,
    qp: u8,
    filter: bool,
    cabac: bool,
) -> Result<(), Error> {
    write_header(w, slice, qp, u32::from(!filter), cabac, 0, Order::Inferred)
}

/// Start a row-aligned slice with filtering confined to the slice.
/// The caller supplies the raster address of the first macroblock.
pub fn independent_header(
    w: &mut BitWriter,
    slice: Slice,
    qp: u8,
    cabac: bool,
    first_mb: u32,
) -> Result<(), Error> {
    if first_mb >= L5_FRAME_MBS {
        return Err(Error::Range);
    }
    write_header(w, slice, qp, 2, cabac, first_mb, Order::Inferred)
}

/// Write a High slice with explicit display order. The picture order count
/// advances by two per display frame, wrapping modulo 256. B pictures are
/// disposable and use spatial direct prediction without in-loop filtering.
pub fn reordered_header(
    w: &mut BitWriter,
    slice: Slice,
    qp: u8,
    first_mb: u32,
    split: bool,
    poc: u8,
) -> Result<(), Error> {
    if first_mb >= L5_FRAME_MBS
        || (!split && first_mb != 0)
        || matches!(slice, Slice::Idr(_)) && poc != 0
    {
        return Err(Error::Range);
    }
    let deblock = if matches!(slice, Slice::Bidirectional(_)) {
        1
    } else if split {
        2
    } else {
        0
    };
    write_header(w, slice, qp, deblock, true, first_mb, Order::Explicit(poc))
}

/// High-profile B-slice prediction, reference marking and filtering.
/// The caller supplies the corresponding nal_ref_idc in the NAL header.
#[derive(Clone, Copy, Debug, Default)]
pub struct BSlice {
    /// Use temporal direct prediction from the collocated list 1 picture.
    pub temporal_direct: bool,
    /// Keep this picture in the DPB. Requires a nonzero nal_ref_idc.
    pub reference: bool,
    /// Filter reconstructed samples within each independent slice.
    pub deblock: bool,
}

impl BSlice {
    /// Write a B-slice header with one active entry in each reference list.
    pub fn header(
        self,
        w: &mut BitWriter,
        frame_num: u8,
        qp: u8,
        first_mb: u32,
        split: bool,
        poc: u8,
    ) -> Result<(), Error> {
        if first_mb >= L5_FRAME_MBS || (!split && first_mb != 0) {
            return Err(Error::Range);
        }
        let idc = if self.deblock {
            2 * u32::from(split)
        } else {
            1
        };
        write_header(
            w,
            Slice::Bidirectional(frame_num),
            qp,
            idc,
            true,
            first_mb,
            Order::B(poc, self),
        )
    }
}

/// A disposable spatial-direct B slice with deblocking at the signalled QP.
/// As for independent P slices, split pictures never filter across slices.
pub fn filtered_b_header(
    w: &mut BitWriter,
    frame_num: u8,
    qp: u8,
    first_mb: u32,
    split: bool,
    poc: u8,
) -> Result<(), Error> {
    BSlice {
        deblock: true,
        ..BSlice::default()
    }
    .header(w, frame_num, qp, first_mb, split, poc)
}

/// Disposable B slice using temporal direct prediction. The encoder must
/// derive direct vectors from the collocated picture in list 1. Filtering,
/// when enabled, stops at independent slice boundaries.
pub fn temporal_b_header(
    w: &mut BitWriter,
    frame_num: u8,
    qp: u8,
    first_mb: u32,
    split: bool,
    poc: u8,
    filter: bool,
) -> Result<(), Error> {
    BSlice {
        temporal_direct: true,
        reference: false,
        deblock: filter,
    }
    .header(w, frame_num, qp, first_mb, split, poc)
}

/// High-profile P slice with two active short-term list 0 entries.
/// Supply an explicit POC for reordered streams and None for [ParameterSets::high_dual].
/// Requires both anchors to be available and ref_idx_l0 for each inter partition.
pub fn two_reference_p_header(
    w: &mut BitWriter,
    frame_num: u8,
    qp: u8,
    first_mb: u32,
    split: bool,
    poc: impl Into<Option<u8>>,
) -> Result<(), Error> {
    if first_mb >= L5_FRAME_MBS || (!split && first_mb != 0) {
        return Err(Error::Range);
    }
    write_header(
        w,
        Slice::Predicted(frame_num),
        qp,
        if split { 2 } else { 0 },
        true,
        first_mb,
        Order::Dual(poc.into()),
    )
}

/// Explicit prediction for one component of an 8-bit P slice. Apply to
/// interpolated reference samples before adding the decoded residual.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PredictionWeight {
    /// Gain in units of 1/64.
    pub scale: i8,
    /// Signed adjustment after scaling and rounding.
    pub offset: i8,
}

impl PredictionWeight {
    /// Unweighted prediction.
    pub const IDENTITY: Self = Self {
        scale: 64,
        offset: 0,
    };

    /// Apply the specified gain, rounding and saturation (H.264 §8.4.2.3).
    #[inline]
    pub fn apply(self, sample: u8) -> u8 {
        let scaled = (i32::from(self.scale) * i32::from(sample) + 32) >> 6;
        (scaled + i32::from(self.offset)).clamp(0, 255) as u8
    }
}

/// Start a P slice for [ParameterSets::high_weighted]. Supply one Y, Cb,
/// Cr triplet per active reference, in list order. A disposable picture
/// uses only the most recent reference. A reference P can use up to four.
pub fn weighted_p_header(
    w: &mut BitWriter,
    slice: Slice,
    qp: u8,
    first_mb: u32,
    split: bool,
    poc: u8,
    weights: &[[PredictionWeight; 3]],
) -> Result<(), Error> {
    if first_mb >= L5_FRAME_MBS || (!split && first_mb != 0) {
        return Err(Error::Range);
    }
    if !matches!(
        (slice, weights.len()),
        (Slice::Predicted(_), 1..=4) | (Slice::Disposable(_), 1)
    ) {
        return Err(Error::Range);
    }
    let order = Order::Weighted(poc, weights);
    write_header(
        w,
        slice,
        qp,
        if split { 2 } else { 0 },
        true,
        first_mb,
        order,
    )
}

/// Reference-list syntax for a stream created with [ParameterSets::high_pyramid].
#[derive(Clone, Copy)]
pub enum PyramidRole {
    /// A reference B picture. Use a nonzero nal_ref_idc.
    Middle,
    /// P prediction skips intervening B references. Each backward gap
    /// counts reference pictures since the preceding list entry, starting
    /// from the current frame_num. Each gap must be one or two.
    Anchor {
        /// Distance to the newest P or IDR.
        recent_gap: u8,
        /// Distance from the newest anchor to the second one, if active.
        older_gap: Option<u8>,
    },
}

/// Encode the midpoint or explicitly select P anchors. Use [reordered_header]
/// for IDRs and disposable B pictures. Midpoints disable in-loop filtering.
pub fn pyramid_header(
    w: &mut BitWriter,
    slice: Slice,
    qp: u8,
    first_mb: u32,
    split: bool,
    poc: u8,
    role: PyramidRole,
) -> Result<(), Error> {
    if first_mb >= L5_FRAME_MBS || (!split && first_mb != 0) {
        return Err(Error::Range);
    }
    let filter = match (slice, role) {
        (Slice::Bidirectional(num), PyramidRole::Middle) => {
            return BSlice {
                reference: true,
                ..BSlice::default()
            }
            .header(w, num, qp, first_mb, split, poc);
        }
        (
            Slice::Predicted(_) | Slice::Disposable(_),
            PyramidRole::Anchor {
                recent_gap: 1..=2,
                older_gap: None | Some(1..=2),
            },
        ) => {
            if split {
                2
            } else {
                0
            }
        }
        _ => return Err(Error::Range),
    };
    write_header(
        w,
        slice,
        qp,
        filter,
        true,
        first_mb,
        Order::Pyramid(poc, role),
    )
}

enum Order<'a> {
    Inferred,
    Explicit(u8),
    B(u8, BSlice),
    Dual(Option<u8>),
    Weighted(u8, &'a [[PredictionWeight; 3]]),
    Pyramid(u8, PyramidRole),
}

fn write_header(
    w: &mut BitWriter,
    slice: Slice,
    qp: u8,
    deblock_idc: u32,
    cabac: bool,
    first_mb: u32,
    order: Order<'_>,
) -> Result<(), Error> {
    let (poc, additional) = match order {
        Order::Inferred => (None, 0),
        Order::Explicit(n) | Order::B(n, _) => (Some(n), 0),
        Order::Dual(n) => (n, 1),
        Order::Weighted(n, weights) => (Some(n), weights.len() as u32 - 1),
        Order::Pyramid(n, role) => (
            Some(n),
            u32::from(matches!(
                role,
                PyramidRole::Anchor {
                    older_gap: Some(_),
                    ..
                }
            )),
        ),
    };
    let b = matches!(slice, Slice::Bidirectional(_));
    if b && poc.is_none()
        || qp > 51
        || matches!(
            slice,
            Slice::Predicted(16..) | Slice::Disposable(16..) | Slice::Bidirectional(16..)
        )
    {
        return Err(Error::Range);
    }
    w.ue(first_mb);
    w.ue(if matches!(slice, Slice::Idr(_)) {
        2
    } else {
        u32::from(b)
    });
    w.ue(0);
    match slice {
        Slice::Idr(id) => {
            w.bits(0, 4)?;
            w.ue(id.into());
            if poc.is_some() {
                w.bits(0, 8)?;
            }
            w.bits(0, 2)?;
        }
        Slice::Predicted(num) | Slice::Disposable(num) | Slice::Bidirectional(num) => {
            w.bits(num.into(), 4)?;
            if let Some(n) = poc {
                w.bits(n.into(), 8)?;
            }
            if b {
                w.flag(!matches!(
                    order,
                    Order::B(
                        _,
                        BSlice {
                            temporal_direct: true,
                            ..
                        }
                    )
                ));
            } // direct_spatial_mv_pred_flag
            w.flag(additional != 0);
            if additional != 0 {
                w.ue(additional); // num_ref_idx_l0_active_minus1
            }
            if let Order::Pyramid(
                _,
                PyramidRole::Anchor {
                    recent_gap,
                    older_gap,
                },
            ) = order
                && (recent_gap != 1 || older_gap == Some(2))
            {
                w.flag(true);
                for gap in [Some(recent_gap), older_gap].into_iter().flatten() {
                    w.ue(0);
                    w.ue(u32::from(gap - 1));
                }
                w.ue(3);
            } else {
                w.flag(false);
            }
            if b {
                w.flag(false);
            } // list 1
            if let Order::Weighted(_, weights) = order {
                // All references share a luma denominator and a separate
                // chroma denominator. Pure offsets use exponent zero.
                let luma = weights.iter().any(|v| v[0].scale != 64);
                let chroma = weights.iter().any(|v| v[1].scale != 64 || v[2].scale != 64);
                w.ue(if luma { 6 } else { 0 });
                w.ue(if chroma { 6 } else { 0 });
                for entry in weights {
                    for (components, scaled) in [(&entry[..1], luma), (&entry[1..], chroma)] {
                        let active = components.iter().any(|&v| v != PredictionWeight::IDENTITY);
                        w.flag(active);
                        if active {
                            for weight in components {
                                w.se(if scaled { i32::from(weight.scale) } else { 1 });
                                w.se(i32::from(weight.offset));
                            }
                        }
                    }
                }
            }
            if matches!(slice, Slice::Predicted(_))
                || matches!(
                    order,
                    Order::B(
                        _,
                        BSlice {
                            reference: true,
                            ..
                        }
                    )
                )
            {
                w.flag(false);
            }
            if cabac {
                w.ue(0);
            }
        }
    }
    w.se(i32::from(qp) - 26);
    w.ue(deblock_idc);
    if deblock_idc != 1 {
        w.se(0);
        w.se(0);
    }
    if cabac {
        w.align_one();
    }
    Ok(())
}

#[cfg(test)]
mod reordered_tests {
    use super::*;
    #[test]
    fn progressive_levels_cover_wide_crops_and_bound_the_macroblock_rate() {
        let fps = |f| TimeBase::new(1, f).unwrap();
        let size = Video {
            width: 2340.try_into().unwrap(),
            height: 1080.try_into().unwrap(),
        };
        for build in [
            ParameterSets::baseline,
            ParameterSets::main,
            ParameterSets::high,
            ParameterSets::high_dual,
            ParameterSets::high_reordered,
            ParameterSets::high_weighted,
            ParameterSets::high_pyramid,
        ] {
            let sets = build(size, fps(30)).unwrap();
            let units = nal::split_annex_b(&sets.data).unwrap();
            assert_eq!(units[0][3], 50);
            assert!(build(size, fps(60)).is_err());
            let hd = Video {
                width: 1920.try_into().unwrap(),
                ..size
            };
            let hd_sets = build(hd, fps(60)).unwrap();
            assert_eq!(nal::split_annex_b(&hd_sets.data).unwrap()[0][3], 42);
        }
        let mut w = BitWriter::default();
        for cabac in [false, true] {
            for addr in [8_704, L5_FRAME_MBS - 1, L5_FRAME_MBS] {
                let result = independent_header(&mut w, Slice::Predicted(1), 22, cabac, addr);
                assert_eq!(result.is_ok(), addr < L5_FRAME_MBS);
            }
        }
        assert!(reordered_header(&mut w, Slice::Predicted(1), 22, 8800, true, 2).is_ok());
        assert!(reordered_header(&mut w, Slice::Predicted(1), 22, L5_FRAME_MBS, true, 2).is_err());
    }

    #[test]
    fn explicit_weights_preserve_component_and_reference_order_and_header_alignment() {
        use bits::{BitReader, BitWriter};
        let offset = PredictionWeight {
            scale: 64,
            offset: -7,
        };
        let contrast = PredictionWeight {
            scale: 96,
            offset: 3,
        };
        assert_eq!(offset.apply(4), 0);
        assert_eq!(contrast.apply(7), 14);
        assert_eq!(contrast.apply(210), 255);
        let mut w = BitWriter::default();
        for (kind, refs) in [
            (Slice::Bidirectional(1), 1),
            (Slice::Disposable(1), 2),
            (Slice::Predicted(1), 0),
            (Slice::Predicted(1), 5),
        ] {
            assert_eq!(
                weighted_p_header(&mut w, kind, 26, 0, true, 2, &[[offset; 3]; 5][..refs]),
                Err(Error::Range)
            );
        }
        assert_eq!(w.bit_len(), 0);
        let same = PredictionWeight::IDENTITY;
        let entries = [
            [offset, same, offset],
            [contrast, same, same],
            [same; 3],
            [offset, offset, same],
        ];
        weighted_p_header(&mut w, Slice::Predicted(3), 29, 7, true, 8, &entries).unwrap();
        let bytes = w.finish_rbsp();
        let mut r = BitReader::new(&bytes);
        assert_eq!([r.ue(), r.ue(), r.ue()], [Ok(7), Ok(0), Ok(0)]);
        assert_eq!([r.bits(4), r.bits(8)], [Ok(3), Ok(8)]);
        assert_eq!([r.bits(1), r.ue(), r.bits(1)], [Ok(1), Ok(3), Ok(0)]);
        assert_eq!([r.ue(), r.ue()], [Ok(6), Ok(0)]);
        for [y, u, v] in entries {
            assert_eq!(r.bits(1), Ok(u32::from(y != same)));
            if y != same {
                assert_eq!(r.se(), Ok(i32::from(y.scale)));
                assert_eq!(r.se(), Ok(i32::from(y.offset)));
            }
            assert_eq!(r.bits(1), Ok(u32::from([u, v] != [same; 2])));
            if [u, v] != [same; 2] {
                for uv in [u, v] {
                    assert_eq!(r.se(), Ok(1));
                    assert_eq!(r.se(), Ok(i32::from(uv.offset)));
                }
            }
        }
        assert_eq!([r.bits(1), r.ue()], [Ok(0), Ok(0)]);
        assert_eq!(r.se(), Ok(3));
        assert_eq!(r.ue(), Ok(2));
        assert_eq!([r.se(), r.se()], [Ok(0), Ok(0)]);
    }

    #[test]
    fn two_active_references_override_the_pps_only_for_p_slices() {
        let mut w = BitWriter::default();
        assert_eq!(
            two_reference_p_header(&mut w, 16, 26, 0, false, 8),
            Err(Error::Range)
        );
        assert_eq!(
            two_reference_p_header(&mut w, 1, 26, 1, false, 8),
            Err(Error::Range)
        );
        assert_eq!(w.bit_len(), 0);
        two_reference_p_header(&mut w, 0, 29, 7, true, 128).unwrap();
        let bytes = w.finish_rbsp();
        let mut r = bits::BitReader::new(&bytes);
        assert_eq!([r.ue(), r.ue(), r.ue()], [Ok(7), Ok(0), Ok(0)]);
        assert_eq!(r.bits(4), Ok(0));
        assert_eq!(r.bits(8), Ok(128));
        assert_eq!(r.bits(1), Ok(1));
        assert_eq!(r.ue(), Ok(1));
        assert_eq!(r.bits(2), Ok(0));
        assert_eq!(r.ue(), Ok(0));
        assert_eq!(r.se(), Ok(3));
        assert_eq!(r.ue(), Ok(2));
    }

    #[test]
    fn disposable_b_filter_stops_at_slice_boundaries() {
        let mut w = BitWriter::default();
        assert_eq!(
            filtered_b_header(&mut w, 1, 26, 1, false, 2),
            Err(Error::Range)
        );
        assert_eq!(
            filtered_b_header(&mut w, 16, 26, 0, true, 2),
            Err(Error::Range)
        );
        assert_eq!(w.bit_len(), 0);
        for (first, split, idc) in [(0, false, 0), (7, true, 2)] {
            let mut w = BitWriter::default();
            filtered_b_header(&mut w, 1, 31, first, split, 254).unwrap();
            let bytes = w.finish_rbsp();
            let mut r = bits::BitReader::new(&bytes);
            assert_eq!([r.ue(), r.ue(), r.ue()], [Ok(first), Ok(1), Ok(0)]);
            assert_eq!([r.bits(4), r.bits(8), r.bits(4)], [Ok(1), Ok(254), Ok(8)]);
            assert_eq!(r.ue(), Ok(0));
            assert_eq!(r.se(), Ok(5));
            assert_eq!(r.ue(), Ok(idc));
            assert_eq!([r.se(), r.se()], [Ok(0), Ok(0)]);
        }
    }

    #[test]
    fn reference_midpoint_signals_direct_mode_marking_and_filter() {
        for temporal_direct in [false, true] {
            for (split, first, deblock, idc) in
                [(false, 0, true, 0), (true, 8, true, 2), (true, 3, false, 1)]
            {
                let mut w = BitWriter::default();
                let syntax = BSlice {
                    reference: true,
                    temporal_direct,
                    deblock,
                };
                syntax.header(&mut w, 14, 30, first, split, 128).unwrap();
                let bytes = w.finish_rbsp();
                let mut r = bits::BitReader::new(&bytes);
                assert_eq!([r.ue(), r.ue(), r.ue()], [Ok(first), Ok(1), Ok(0)]);
                assert_eq!([r.bits(4), r.bits(8)], [Ok(14), Ok(128)]);
                assert_eq!(r.bits(1), Ok(u32::from(!temporal_direct)));
                // Active-reference override, both list changes and adaptive marking.
                assert_eq!(r.bits(4), Ok(0));
                assert_eq!(r.ue(), Ok(0));
                assert_eq!(r.se(), Ok(4));
                assert_eq!(r.ue(), Ok(idc));
                if deblock {
                    assert_eq!([r.se(), r.se()], [Ok(0), Ok(0)]);
                }
            }
        }
    }

    #[test]
    fn temporal_direct_changes_only_the_direct_prediction_flag() {
        for (first, split, filter) in [
            (0, false, false),
            (0, false, true),
            (9, true, true),
            (9, true, false),
        ] {
            let mut spatial = BitWriter::default();
            let mut temporal = BitWriter::default();
            if filter {
                filtered_b_header(&mut spatial, 2, 31, first, split, 254).unwrap();
            } else {
                reordered_header(&mut spatial, Slice::Bidirectional(2), 31, first, split, 254)
                    .unwrap();
            }
            temporal_b_header(&mut temporal, 2, 31, first, split, 254, filter).unwrap();
            let a = spatial.finish_rbsp();
            let b = temporal.finish_rbsp();
            let mut r = bits::BitReader::new(&b);
            assert_eq!([r.ue(), r.ue(), r.ue()], [Ok(first), Ok(1), Ok(0)]);
            assert_eq!([r.bits(4), r.bits(8), r.bits(1)], [Ok(2), Ok(254), Ok(0)]);
            assert_eq!(a.len(), b.len());
            assert_eq!(
                a.iter()
                    .zip(b)
                    .map(|(x, y)| (x ^ y).count_ones())
                    .sum::<u32>(),
                1
            );
        }
    }

    #[test]
    fn only_explicit_order_can_signal_a_b_slice() {
        let mut w = BitWriter::default();
        let b = Slice::Bidirectional(1);
        assert_eq!(
            progressive_header(&mut w, b, 26, true, true),
            Err(Error::Range)
        );
        assert_eq!(
            reordered_header(&mut w, Slice::Idr(0), 26, 0, true, 2),
            Err(Error::Range)
        );
        assert_eq!(
            reordered_header(&mut w, Slice::Bidirectional(16), 26, 0, true, 2),
            Err(Error::Range)
        );
        assert_eq!(
            reordered_header(&mut w, b, 26, 1, false, 2),
            Err(Error::Range)
        );
        reordered_header(&mut w, b, 26, 0, true, 254).unwrap();
        let bytes = w.finish_rbsp();
        let mut r = bits::BitReader::new(&bytes);
        assert_eq!([r.ue(), r.ue(), r.ue()], [Ok(0), Ok(1), Ok(0)]);
        assert_eq!(r.bits(4), Ok(1));
        assert_eq!(r.bits(8), Ok(254));
        assert_eq!(r.bits(4), Ok(8));
        assert_eq!(r.ue(), Ok(0));
        assert_eq!(r.se(), Ok(0));
        assert_eq!(r.ue(), Ok(1));
    }
}

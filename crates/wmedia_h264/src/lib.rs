#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

pub mod avc;
pub mod bits;
pub mod cavlc;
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
}

impl Codec for H264 {
    type Media = Video;
    type Config = ParameterSets;
    const ID: CodecId = CodecId("h264");
    fn describe(config: &ParameterSets) -> (Video, FramingId, Bytes) {
        (config.size, FramingId("h264/annex-b"), config.data.clone())
    }
}

impl ParameterSets {
    /// A single-slice progressive sequence at level 4.2. The nominal frame
    /// interval is independent of the application's packet time base.
    pub fn baseline(size: Video, interval: TimeBase) -> Result<Self, Error> {
        Self::progressive(size, interval, 66)
    }

    /// Main profile with CABAC and one progressive reference.
    pub fn main(size: Video, interval: TimeBase) -> Result<Self, Error> {
        Self::progressive(size, interval, 77)
    }

    /// High profile, 8-bit 4:2:0, CABAC, flat scaling and optional 8×8 transforms.
    pub fn high(size: Video, interval: TimeBase) -> Result<Self, Error> {
        Self::progressive(size, interval, 100)
    }

    fn progressive(size: Video, interval: TimeBase, profile: u32) -> Result<Self, Error> {
        let cabac = profile != 66;
        let (width, height) = (size.width.get(), size.height.get());
        let (cols, rows) = (width.div_ceil(16), height.div_ceil(16));
        let (num, den) = interval.ratio();
        let scale = den.checked_mul(2).ok_or(Error::Range)?;
        if (width | height) & 1 != 0
            || cols > 263
            || rows > 263
            || cols * rows > 8704
            || u64::from(cols * rows) * u64::from(den) > 522240 * u64::from(num)
        {
            return Err(Error::Range);
        }
        let mut data = Vec::new();
        let mut s = BitWriter::default();
        s.bits(profile, 8)?; // profile_idc
        s.bits(
            match profile {
                66 => 0xc0,
                77 => 0x40,
                _ => 0,
            },
            8,
        )?;
        s.bits(42, 8)?;
        s.ue(0); // SPS
        if profile == 100 {
            s.ue(1); // chroma_format_idc
            s.ue(0); // bit_depth_luma_minus8
            s.ue(0); // bit_depth_chroma_minus8
            s.flag(false); // transform bypass
            s.flag(false); // no scaling list
        }
        s.ue(0); // four frame_num bits
        s.ue(2); // POC derived from frame_num
        s.ue(1); // one reference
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
        s.bits(0, 4)?; // no aspect, overscan, video signal or chroma location
        s.flag(true);
        s.bits(num, 32)?;
        s.bits(scale, 32)?;
        s.flag(false); // permit capture gaps
        s.bits(0, 4)?; // no HRD, pic_struct or restrictions
        nal::append_annex_b(&mut data, 0x67, &s.finish_rbsp())?;

        let mut p = BitWriter::default();
        p.ue(0); // PPS
        p.ue(0); // SPS
        p.flag(cabac); // entropy_coding_mode_flag
        p.flag(false); // no field POC
        p.ue(0); // one slice group
        p.ue(0);
        p.ue(0);
        p.bits(0, 3)?; // no weighting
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
        })
    }
}

/// Start an IDR I-slice using PPS zero. Loop filtering is disabled in P0.
pub fn idr_header(w: &mut BitWriter, id: u16, qp: u8) -> Result<(), Error> {
    slice_header(w, Slice::Idr(id), qp, false)
}

/// Single-reference progressive pictures with POC type 2.
#[derive(Clone, Copy, Debug)]
pub enum Slice {
    /// Random access, resets frame_num to zero.
    Idr(u16),
    /// Short-term reference, with a four-bit frame_num.
    Predicted(u8),
    /// Non-reference P picture. Use NAL ref_idc zero and repeat this
    /// frame_num on the next reference P picture with POC type 2.
    Disposable(u8),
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
    write_header(w, slice, qp, u32::from(!filter), cabac, 0)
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
    if first_mb >= 8704 {
        return Err(Error::Range);
    }
    write_header(w, slice, qp, 2, cabac, first_mb)
}

fn write_header(
    w: &mut BitWriter,
    slice: Slice,
    qp: u8,
    deblock_idc: u32,
    cabac: bool,
    first_mb: u32,
) -> Result<(), Error> {
    if qp > 51 || matches!(slice, Slice::Predicted(16..) | Slice::Disposable(16..)) {
        return Err(Error::Range);
    }
    w.ue(first_mb);
    w.ue(if matches!(slice, Slice::Idr(_)) { 2 } else { 0 });
    w.ue(0);
    match slice {
        Slice::Idr(id) => {
            w.bits(0, 4)?;
            w.ue(id.into());
            w.bits(0, 2)?;
        }
        Slice::Predicted(num) | Slice::Disposable(num) => {
            w.bits(num.into(), 4)?;
            // Default reference count and no list modification. Only
            // reference pictures signal decoded reference marking.
            w.bits(0, 2)?;
            if matches!(slice, Slice::Predicted(_)) {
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

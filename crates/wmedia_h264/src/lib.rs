#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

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
    /// Unexpected end of bitstream.
    Truncated,
    /// Malformed Annex B framing or emulation prevention.
    InvalidNal,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Range => "unsupported H.264 syntax value or configuration",
            Self::Truncated => "truncated H.264 syntax element",
            Self::InvalidNal => "invalid H.264 NAL unit",
        })
    }
}
impl std::error::Error for Error {}

/// H.264 video with one complete access unit per packet.
pub struct H264;

/// Validated Constrained Baseline parameter sets in Annex B format.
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
        s.bits(66, 8)?; // profile_idc
        s.bits(0xc0, 8)?; // constraint sets 0 and 1
        s.bits(42, 8)?;
        s.ue(0); // SPS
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
        p.flag(false); // CAVLC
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
        nal::append_annex_b(&mut data, 0x68, &p.finish_rbsp())?;
        Ok(Self {
            size,
            data: data.into(),
        })
    }
}

/// Start an IDR I-slice using PPS zero. Loop filtering is disabled in P0.
pub fn idr_header(w: &mut BitWriter, id: u16, qp: u8) -> Result<(), Error> {
    if qp > 51 {
        return Err(Error::Range);
    }
    w.ue(0); // first macroblock
    w.ue(2); // I
    w.ue(0); // PPS
    w.bits(0, 4)?; // frame_num
    w.ue(id.into());
    w.bits(0, 2)?; // reference picture marking
    w.se(i32::from(qp) - 26);
    w.ue(1); // disable_deblocking_filter_idc
    Ok(())
}

//! H.264 settings, their translation and the tables of what they need.
use super::{ApiVersion, Capabilities, Error, sys};
use wmedia_h264::ColorTags;

/// Never insert pictures of this kind automatically.
pub const INFINITE: u32 = sys::NVENC_INFINITE_GOPLENGTH;

/// Enumeration with the same values as the driver interface.
macro_rules! choices {
    ($(#[$doc:meta])* $name:ident, $setting:literal { $($(#[$item:meta])* $variant:ident = $raw:ident,)+ }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
        pub enum $name { $($(#[$item])* $variant,)+ }

        impl $name {
            pub(crate) const fn raw(self) -> u32 {
                match self { $(Self::$variant => sys::$raw,)+ }
            }
            #[allow(dead_code)]
            pub(crate) fn read(raw: u32) -> Result<Self, Error> {
                match raw {
                    $(sys::$raw => Ok(Self::$variant),)+
                    _ => Err(Error::Invalid { setting: $setting, reason: "the driver returned an unknown value" }),
                }
            }
        }
    };
}
pub(super) use choices;

/// Trade between speed and quality. P1 is the fastest and P7 the best.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[allow(missing_docs)]
pub enum Preset {
    P1,
    P2,
    P3,
    P4,
    P5,
    P6,
    P7,
}

impl Preset {
    /// Every preset from fast to good.
    pub const ALL: [Self; 7] = [
        Self::P1,
        Self::P2,
        Self::P3,
        Self::P4,
        Self::P5,
        Self::P6,
        Self::P7,
    ];

    pub(crate) const fn guid(self) -> sys::GUID {
        match self {
            Self::P1 => sys::NV_ENC_PRESET_P1_GUID,
            Self::P2 => sys::NV_ENC_PRESET_P2_GUID,
            Self::P3 => sys::NV_ENC_PRESET_P3_GUID,
            Self::P4 => sys::NV_ENC_PRESET_P4_GUID,
            Self::P5 => sys::NV_ENC_PRESET_P5_GUID,
            Self::P6 => sys::NV_ENC_PRESET_P6_GUID,
            Self::P7 => sys::NV_ENC_PRESET_P7_GUID,
        }
    }
}

choices! {
    /// Purpose of the stream. Selects a family of preset settings.
    Tuning, "tuning" {
        /// Recording and other uses that tolerate delay.
        HighQuality = NV_ENC_TUNING_INFO_HIGH_QUALITY,
        /// Live streaming.
        LowLatency = NV_ENC_TUNING_INFO_LOW_LATENCY,
        /// Remote play and calls.
        UltraLowLatency = NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
        /// Exact reproduction of the input samples.
        Lossless = NV_ENC_TUNING_INFO_LOSSLESS,
        /// Slow, with long lookahead. Drivers may offer it only for other codecs.
        UltraHighQuality = NV_ENC_TUNING_INFO_ULTRA_HIGH_QUALITY,
    }
}

choices! {
    /// Rate control.
    RateMode, "rate mode" {
        /// Fixed quantizer.
        ConstantQp = NV_ENC_PARAMS_RC_CONSTQP,
        /// Average bitrate with a maximum, or a target quality.
        Variable = NV_ENC_PARAMS_RC_VBR,
        /// Constant bitrate.
        Constant = NV_ENC_PARAMS_RC_CBR,
    }
}

choices! {
    /// Analysis pass before coding each picture.
    Multipass, "multipass" {
        /// One pass.
        Disabled = NV_ENC_MULTI_PASS_DISABLED,
        /// First pass at a quarter of the size.
        Quarter = NV_ENC_TWO_PASS_QUARTER_RESOLUTION,
        /// First pass at full size.
        Full = NV_ENC_TWO_PASS_FULL_RESOLUTION,
    }
}

choices! {
    /// Effort spent on analysing the lookahead pictures.
    LookaheadLevel, "lookahead level" {
        /// Lowest effort.
        L0 = NV_ENC_LOOKAHEAD_LEVEL_0,
        /// More effort than L0.
        L1 = NV_ENC_LOOKAHEAD_LEVEL_1,
        /// More effort than L1.
        L2 = NV_ENC_LOOKAHEAD_LEVEL_2,
        /// Highest effort.
        L3 = NV_ENC_LOOKAHEAD_LEVEL_3,
        /// Chosen by the driver.
        Auto = NV_ENC_LOOKAHEAD_LEVEL_AUTOSELECT,
    }
}

choices! {
    /// Meaning of [PictureOptions::qp_map](super::PictureOptions::qp_map).
    QpMap, "QP map" {
        /// No map.
        Disabled = NV_ENC_QP_MAP_DISABLED,
        /// Emphasis levels from 0 to 5, where 5 lowers the QP most.
        Emphasis = NV_ENC_QP_MAP_EMPHASIS,
        /// Differences to the QP chosen by rate control.
        Delta = NV_ENC_QP_MAP_DELTA,
    }
}

choices! {
    /// B pictures as references.
    BReference, "B reference" {
        /// No B picture is a reference.
        Disabled = NV_ENC_BFRAME_REF_MODE_DISABLED,
        /// Every B picture is a reference.
        Each = NV_ENC_BFRAME_REF_MODE_EACH,
        /// The middle B picture is a reference.
        Middle = NV_ENC_BFRAME_REF_MODE_MIDDLE,
        /// All B pictures except the leaves of a binary tree. Needs NVENC 13.1.
        Hierarchical = NV_ENC_BFRAME_REF_MODE_HIERARCHICAL,
    }
}

choices! {
    /// Temporal noise filter before coding.
    TemporalFilter, "temporal filter" {
        /// No filter.
        Off = NV_ENC_TEMPORAL_FILTER_LEVEL_0,
        /// The only strength that the interface defines.
        Level4 = NV_ENC_TEMPORAL_FILTER_LEVEL_4,
    }
}

choices! {
    /// Entropy coding.
    Entropy, "entropy coding" {
        /// Chosen by the driver.
        Auto = NV_ENC_H264_ENTROPY_CODING_MODE_AUTOSELECT,
        /// Better compression.
        Cabac = NV_ENC_H264_ENTROPY_CODING_MODE_CABAC,
        /// Lower decoding cost.
        Cavlc = NV_ENC_H264_ENTROPY_CODING_MODE_CAVLC,
    }
}

choices! {
    /// Choice between 4×4 and 8×8 transforms.
    AdaptiveTransform, "adaptive transform" {
        /// Chosen by the driver.
        Auto = NV_ENC_H264_ADAPTIVE_TRANSFORM_AUTOSELECT,
        /// Only 4×4.
        Disabled = NV_ENC_H264_ADAPTIVE_TRANSFORM_DISABLE,
        /// Both sizes.
        Enabled = NV_ENC_H264_ADAPTIVE_TRANSFORM_ENABLE,
    }
}

choices! {
    /// Flexible macroblock ordering.
    MacroblockOrder, "macroblock ordering" {
        /// Chosen by the driver.
        Auto = NV_ENC_H264_FMO_AUTOSELECT,
        /// Flexible.
        Flexible = NV_ENC_H264_FMO_ENABLE,
        /// Raster order.
        Raster = NV_ENC_H264_FMO_DISABLE,
    }
}

choices! {
    /// Direct prediction in B pictures.
    DirectMode, "direct mode" {
        /// Chosen by the driver.
        Auto = NV_ENC_H264_BDIRECT_MODE_AUTOSELECT,
        /// None.
        Disabled = NV_ENC_H264_BDIRECT_MODE_DISABLE,
        /// Scaled from the colocated block.
        Temporal = NV_ENC_H264_BDIRECT_MODE_TEMPORAL,
        /// Predicted from neighbours.
        Spatial = NV_ENC_H264_BDIRECT_MODE_SPATIAL,
    }
}

choices! {
    /// Precision of motion vectors.
    MotionPrecision, "motion precision" {
        /// Chosen by the driver.
        Auto = NV_ENC_MV_PRECISION_DEFAULT,
        /// Whole pixels.
        Full = NV_ENC_MV_PRECISION_FULL_PEL,
        /// Half pixels.
        Half = NV_ENC_MV_PRECISION_HALF_PEL,
        /// Quarter pixels.
        Quarter = NV_ENC_MV_PRECISION_QUARTER_PEL,
    }
}

choices! {
    /// Bits per coded sample.
    BitDepth, "bit depth" {
        /// Eight bits.
        Eight = NV_ENC_BIT_DEPTH_8,
        /// Ten bits. Needs NVENC 13.0 and a GPU with H.264 High 10.
        Ten = NV_ENC_BIT_DEPTH_10,
    }
}

choices! {
    /// Two views packed into one picture, signalled in an SEI message.
    FramePacking, "frame packing" {
        /// No message.
        None = NV_ENC_STEREO_PACKING_MODE_NONE,
        /// Alternating pixels.
        Checkerboard = NV_ENC_STEREO_PACKING_MODE_CHECKERBOARD,
        /// Alternating columns.
        Columns = NV_ENC_STEREO_PACKING_MODE_COLINTERLEAVE,
        /// Alternating rows.
        Rows = NV_ENC_STEREO_PACKING_MODE_ROWINTERLEAVE,
        /// Left and right half.
        SideBySide = NV_ENC_STEREO_PACKING_MODE_SIDEBYSIDE,
        /// Upper and lower half.
        TopBottom = NV_ENC_STEREO_PACKING_MODE_TOPBOTTOM,
        /// Alternating pictures.
        Alternating = NV_ENC_STEREO_PACKING_MODE_FRAMESEQ,
    }
}

choices! {
    /// Origin of the picture, in the VUI.
    VideoFormat, "video format" {
        /// Component video.
        Component = NV_ENC_VUI_VIDEO_FORMAT_COMPONENT,
        /// PAL.
        Pal = NV_ENC_VUI_VIDEO_FORMAT_PAL,
        /// NTSC.
        Ntsc = NV_ENC_VUI_VIDEO_FORMAT_NTSC,
        /// SECAM.
        Secam = NV_ENC_VUI_VIDEO_FORMAT_SECAM,
        /// MAC.
        Mac = NV_ENC_VUI_VIDEO_FORMAT_MAC,
        /// Not specified.
        Unspecified = NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED,
    }
}

choices! {
    /// Statistics in [Report::statistics](super::Report::statistics).
    Statistics, "statistics" {
        /// None.
        Off = NV_ENC_OUTPUT_STATS_NONE,
        /// One entry per 16×16 block.
        Blocks = NV_ENC_OUTPUT_STATS_BLOCK_LEVEL,
        /// One entry per row of blocks.
        Rows = NV_ENC_OUTPUT_STATS_ROW_LEVEL,
    }
}

/// Memory layout of the input pictures.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Format {
    /// 8-bit 4:2:0, luma and interleaved chroma.
    Nv12,
    /// 8-bit 4:2:0 in three planes. CPU images only.
    Yuv420p,
    /// 10-bit 4:2:0, luma and interleaved chroma in the upper bits of 16.
    P010,
    /// 8-bit 4:2:2, luma and interleaved chroma. CPU images only.
    Nv16,
    /// 10-bit 4:2:2, luma and interleaved chroma in the upper bits of 16.
    P210,
    /// 8-bit 4:4:4 in three planes. CPU images only.
    Yuv444p,
    /// 10-bit 4:4:4 in three planes, upper bits of 16. CPU images only.
    Yuv444p10,
    /// Packed 4:4:4 with the bytes V, U, Y, A.
    Ayuv,
    /// Bytes B, G, R, A. The GPU converts to YUV.
    Bgra,
    /// Bytes R, G, B, A. The GPU converts to YUV.
    Rgba,
    /// 32-bit words with blue in the lowest ten bits.
    Bgr10A2,
    /// 32-bit words with red in the lowest ten bits.
    Rgb10A2,
}

impl Format {
    /// Every format.
    pub const ALL: [Self; 12] = [
        Self::Nv12,
        Self::Yuv420p,
        Self::P010,
        Self::Nv16,
        Self::P210,
        Self::Yuv444p,
        Self::Yuv444p10,
        Self::Ayuv,
        Self::Bgra,
        Self::Rgba,
        Self::Bgr10A2,
        Self::Rgb10A2,
    ];

    pub(crate) const fn raw(self) -> sys::NV_ENC_BUFFER_FORMAT {
        match self {
            Self::Nv12 => sys::NV_ENC_BUFFER_FORMAT_NV12,
            Self::Yuv420p => sys::NV_ENC_BUFFER_FORMAT_IYUV,
            Self::P010 => sys::NV_ENC_BUFFER_FORMAT_YUV420_10BIT,
            Self::Nv16 => sys::NV_ENC_BUFFER_FORMAT_NV16,
            Self::P210 => sys::NV_ENC_BUFFER_FORMAT_P210,
            Self::Yuv444p => sys::NV_ENC_BUFFER_FORMAT_YUV444,
            Self::Yuv444p10 => sys::NV_ENC_BUFFER_FORMAT_YUV444_10BIT,
            Self::Ayuv => sys::NV_ENC_BUFFER_FORMAT_AYUV,
            Self::Bgra => sys::NV_ENC_BUFFER_FORMAT_ARGB,
            Self::Rgba => sys::NV_ENC_BUFFER_FORMAT_ABGR,
            Self::Bgr10A2 => sys::NV_ENC_BUFFER_FORMAT_ARGB10,
            Self::Rgb10A2 => sys::NV_ENC_BUFFER_FORMAT_ABGR10,
        }
    }

    pub(crate) fn from_raw(raw: sys::NV_ENC_BUFFER_FORMAT) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.raw() == raw)
    }

    /// Chroma of a YUV format. RGB can be coded with 4:2:0 or 4:4:4.
    pub const fn chroma(self) -> Option<Chroma> {
        match self {
            Self::Nv12 | Self::Yuv420p | Self::P010 => Some(Chroma::Yuv420),
            Self::Nv16 | Self::P210 => Some(Chroma::Yuv422),
            Self::Yuv444p | Self::Yuv444p10 | Self::Ayuv => Some(Chroma::Yuv444),
            _ => None,
        }
    }

    /// Bits per input sample.
    pub const fn depth(self) -> BitDepth {
        match self {
            Self::P010 | Self::P210 | Self::Yuv444p10 | Self::Bgr10A2 | Self::Rgb10A2 => {
                BitDepth::Ten
            }
            _ => BitDepth::Eight,
        }
    }

    /// Bytes per row and number of rows of each plane.
    pub fn planes(self, width: u32, height: u32) -> Vec<(usize, usize)> {
        let (w, h) = (width as usize, height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        match self {
            Self::Nv12 => vec![(w, h), (cw * 2, ch)],
            Self::P010 => vec![(w * 2, h), (cw * 4, ch)],
            Self::Yuv420p => vec![(w, h), (cw, ch), (cw, ch)],
            Self::Nv16 => vec![(w, h), (cw * 2, h)],
            Self::P210 => vec![(w * 2, h), (cw * 4, h)],
            Self::Yuv444p => vec![(w, h); 3],
            Self::Yuv444p10 => vec![(w * 2, h); 3],
            Self::Ayuv | Self::Bgra | Self::Rgba | Self::Bgr10A2 | Self::Rgb10A2 => {
                vec![(w * 4, h)]
            }
        }
    }
}

/// Coded chroma resolution.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Chroma {
    /// Half width and half height.
    Yuv420,
    /// Half width. Needs NVENC 13.0.
    Yuv422,
    /// Full size.
    Yuv444,
}

/// H.264 profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Profile {
    /// Chosen by the driver from the other settings.
    Auto,
    /// Constrained Baseline.
    Baseline,
    /// Main.
    Main,
    /// High.
    High,
    /// High 10. Needs NVENC 13.0.
    High10,
    /// High 4:2:2. Needs NVENC 13.0.
    High422,
    /// High 4:4:4 Predictive.
    High444,
    /// Progressive High.
    ProgressiveHigh,
    /// Constrained High.
    ConstrainedHigh,
}

impl Profile {
    const ALL: [(Self, sys::GUID); 9] = [
        (Self::Auto, sys::NV_ENC_CODEC_PROFILE_AUTOSELECT_GUID),
        (Self::Baseline, sys::NV_ENC_H264_PROFILE_BASELINE_GUID),
        (Self::Main, sys::NV_ENC_H264_PROFILE_MAIN_GUID),
        (Self::High, sys::NV_ENC_H264_PROFILE_HIGH_GUID),
        (Self::High10, sys::NV_ENC_H264_PROFILE_HIGH_10_GUID),
        (Self::High422, sys::NV_ENC_H264_PROFILE_HIGH_422_GUID),
        (Self::High444, sys::NV_ENC_H264_PROFILE_HIGH_444_GUID),
        (
            Self::ProgressiveHigh,
            sys::NV_ENC_H264_PROFILE_PROGRESSIVE_HIGH_GUID,
        ),
        (
            Self::ConstrainedHigh,
            sys::NV_ENC_H264_PROFILE_CONSTRAINED_HIGH_GUID,
        ),
    ];

    fn guid(self) -> sys::GUID {
        Self::ALL[self as usize].1
    }

    pub(crate) fn from_guid(guid: sys::GUID) -> Option<Self> {
        Self::ALL.iter().find(|p| p.1 == guid).map(|p| p.0)
    }
}

/// Quantizers by picture type. High 10 also allows negative values.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Qp {
    /// Intra pictures.
    pub i: i32,
    /// P pictures.
    pub p: i32,
    /// B pictures.
    pub b: i32,
}

impl Qp {
    /// The same value for all picture types.
    pub const fn all(qp: i32) -> Self {
        Self {
            i: qp,
            p: qp,
            b: qp,
        }
    }

    fn read(raw: sys::NV_ENC_QP) -> Self {
        Self {
            i: raw.qpIntra as i32,
            p: raw.qpInterP as i32,
            b: raw.qpInterB as i32,
        }
    }

    fn raw(self) -> sys::NV_ENC_QP {
        sys::NV_ENC_QP {
            qpInterP: self.p as u32,
            qpInterB: self.b as u32,
            qpIntra: self.i as u32,
        }
    }
}

/// Bitrate, quality and analysis.
#[derive(Clone, Debug, PartialEq)]
pub struct RateControl {
    /// Rate control mode.
    pub mode: RateMode,
    /// Quantizers for [RateMode::ConstantQp].
    pub constant_qp: Qp,
    /// Average bitrate in bits per second.
    pub bitrate: u32,
    /// Maximum bitrate in bits per second for [RateMode::Variable].
    pub max_bitrate: u32,
    /// VBV size in bits. Zero selects the driver's size.
    pub vbv_size: u32,
    /// Initial VBV fullness in bits. Zero selects the driver's value.
    pub vbv_initial: u32,
    /// Lower QP limit.
    pub min_qp: Option<Qp>,
    /// Upper QP limit. Can exceed the bitrate.
    pub max_qp: Option<Qp>,
    /// Starting point for rate control.
    pub initial_qp: Option<Qp>,
    /// Target quality for [RateMode::Variable] from 0 to 51 in steps of 1/256.
    /// Zero leaves quality to the bitrate.
    pub target_quality: f32,
    /// Give smooth blocks a lower QP.
    pub spatial_aq: bool,
    /// Strength of spatial AQ from 1 to 15. Zero leaves it to the driver.
    pub spatial_aq_strength: u8,
    /// Give blocks that stay unchanged a lower QP.
    pub temporal_aq: bool,
    /// Pictures analysed ahead of coding. Each adds one picture of delay.
    pub lookahead: Option<u16>,
    /// Effort of the lookahead.
    pub lookahead_level: LookaheadLevel,
    /// Let the lookahead insert I pictures at scene cuts.
    pub adaptive_i: bool,
    /// Let the lookahead choose the number of B pictures.
    pub adaptive_b: bool,
    /// Analysis pass before coding.
    pub multipass: Multipass,
    /// No reordering delay.
    pub zero_reorder_delay: bool,
    /// Insert P pictures that are not references. No capability tells whether
    /// the GPU does it. An RTX 3060 accepts the setting without an effect.
    pub non_reference_p: bool,
    /// Keep the size of each GOP even.
    pub strict_gop: bool,
    /// Ratio of I to P picture bits with CBR and a VBV of one picture. Zero is the driver's value.
    pub low_delay_key_scale: u8,
    /// Meaning of the map given with each picture.
    pub qp_map: QpMap,
    /// chroma_qp_index_offset.
    pub cb_qp_offset: i8,
    /// second_chroma_qp_index_offset.
    pub cr_qp_offset: i8,
    /// QP per temporal layer for [RateMode::ConstantQp].
    pub temporal_layer_qp: [Option<u8>; 8],
}

/// Long-term references chosen by the application.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LongTerm {
    /// Largest number of long-term references.
    pub frames: u32,
    /// Mark the first pictures after each IDR automatically. NVIDIA discourages this mode.
    pub automatic: bool,
}

/// Periodic intra refresh, which needs an infinite GOP.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntraRefresh {
    /// Pictures from the start of one refresh to the next.
    pub period: u32,
    /// Pictures that one refresh takes. Smaller than the period.
    pub duration: u32,
}

/// Picture types and references.
#[derive(Clone, Debug, PartialEq)]
pub struct Structure {
    /// Pictures from one I picture to the next, or [INFINITE].
    pub gop_length: u32,
    /// Pictures from one IDR picture to the next, or [INFINITE]. Zero follows
    /// the GOP length. [H264Config::set_gop] sets both.
    pub idr_period: u32,
    /// Distance between P pictures. 0 codes only I, 1 no B, 3 two B pictures.
    pub anchor_distance: u32,
    /// B pictures as references.
    pub b_reference: BReference,
    /// Replace P pictures by B pictures with two past references.
    pub unidirectional_b: bool,
    /// Hierarchical P pictures.
    pub hierarchical_p: bool,
    /// Hierarchical B pictures.
    pub hierarchical_b: bool,
    /// Size of the decoded picture buffer. Zero leaves it to the driver.
    pub max_references: u32,
    /// References in list 0 from 1 to 7. Zero leaves it to the driver.
    pub references_l0: u32,
    /// References in list 1 from 1 to 7. Zero leaves it to the driver.
    pub references_l1: u32,
    /// Long-term references.
    pub long_term: Option<LongTerm>,
    /// Periodic intra refresh.
    pub intra_refresh: Option<IntraRefresh>,
    /// Keep one slice per picture during intra refresh.
    pub single_slice_intra_refresh: bool,
    /// Temporal scalability syntax.
    pub temporal_svc: bool,
    /// Temporal layers of a hierarchical structure.
    pub temporal_layers: u32,
    /// Upper limit for temporal layers. Zero leaves it to the driver.
    pub max_temporal_layers: u32,
    /// Weighted prediction. Not with B pictures.
    pub weighted_prediction: bool,
    /// Temporal noise filter.
    pub temporal_filter: TemporalFilter,
    /// The application gives the type of each picture in
    /// [PictureOptions::manual](super::PictureOptions::manual).
    pub manual_types: bool,
}

/// Division of a picture into slices.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Slices {
    /// Blocks per slice. Zero codes one slice per picture.
    Blocks(u32),
    /// Largest slice in bytes. The driver refuses it on some GPUs, and no
    /// capability tells in advance.
    Bytes(u32),
    /// Rows of blocks per slice.
    Rows(u32),
    /// Slices per picture.
    Count(u32),
}

impl Slices {
    pub(crate) fn raw(self) -> (u32, u32) {
        match self {
            Self::Blocks(n) => (0, n),
            Self::Bytes(n) => (1, n),
            Self::Rows(n) => (2, n),
            Self::Count(n) => (3, n),
        }
    }

    fn read(mode: u32, data: u32) -> Result<Self, Error> {
        Ok(match mode {
            0 => Self::Blocks(data),
            1 => Self::Bytes(data),
            2 => Self::Rows(data),
            3 => Self::Count(data),
            _ => return Err(unknown("slices")),
        })
    }
}

/// Loop filter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Deblocking {
    /// All edges.
    On,
    /// No edges.
    Off,
    /// All edges except those between slices.
    InsideSlices,
}

/// H.264 coding tools and sample format.
#[derive(Clone, Debug, PartialEq)]
pub struct Coding {
    /// Coded chroma resolution.
    pub chroma: Chroma,
    /// Coded bits per sample.
    pub depth: BitDepth,
    /// Entropy coding.
    pub entropy: Entropy,
    /// Transform size.
    pub adaptive_transform: AdaptiveTransform,
    /// Direct prediction.
    pub direct: DirectMode,
    /// Macroblock ordering.
    pub order: MacroblockOrder,
    /// Precision of motion vectors.
    pub motion_precision: MotionPrecision,
    /// Loop filter.
    pub deblocking: Deblocking,
    /// Division into slices.
    pub slices: Slices,
    /// Predict intra blocks only from intra blocks.
    pub constrained_intra: bool,
    /// Allow pictures with independent slices.
    pub constrained_encoding: bool,
    /// Exact coding. Needs constant QP 0 and High 4:4:4.
    pub lossless: bool,
    /// Code only luma.
    pub monochrome: bool,
}

/// Video usability information in the sequence parameter set.
#[derive(Clone, Debug, PartialEq)]
pub struct Vui {
    /// Colour description. For RGB input it also selects the matrix and range
    /// of the conversion. Without it the GPU converts to limited BT.601.
    pub color: Option<ColorTags>,
    /// Origin of the picture. Written together with the colour description.
    pub video_format: VideoFormat,
    /// Whether overscan is appropriate.
    pub overscan: Option<bool>,
    /// Chroma sample position of the top and bottom field.
    pub chroma_location: Option<(u32, u32)>,
    /// Limits on references and motion.
    pub bitstream_restriction: bool,
    /// Units per tick and ticks per second in place of the frame rate.
    pub timing: Option<(u32, u32)>,
}

/// Parameter sets and SEI messages.
#[derive(Clone, Debug, PartialEq)]
pub struct Headers {
    /// Write the parameter sets before every IDR picture.
    pub repeat_parameter_sets: bool,
    /// Never write the parameter sets into packets.
    pub omit_parameter_sets: bool,
    /// Sequence parameter set number.
    pub sps_id: u32,
    /// Picture parameter set number.
    pub pps_id: u32,
    /// Start each picture with an access unit delimiter.
    pub access_unit_delimiter: bool,
    /// Buffering period message.
    pub buffering_period: bool,
    /// Picture timing message.
    pub picture_timing: bool,
    /// Recovery point message.
    pub recovery_point: bool,
    /// Frame packing message.
    pub frame_packing: FramePacking,
    /// Time codes in the picture timing message. Not with Direct3D 12.
    pub time_code: bool,
    /// Announce a variable frame rate. Does not change rate control.
    pub variable_frame_rate: bool,
    /// Fill unused bitrate with filler data. Needs constant bitrate.
    pub filler: bool,
    /// Leave out the prefix units of temporal scalability.
    pub omit_svc_prefix: bool,
    /// Scalability information message.
    pub scalability_info: bool,
}

/// Largest number of motion hints for one 16×16 block and direction.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HintCounts {
    /// Hints for the whole block.
    pub b16x16: u8,
    /// Hints for each of two 16×8 parts.
    pub b16x8: u8,
    /// Hints for each of two 8×16 parts.
    pub b8x16: u8,
    /// Hints for each of four 8×8 parts.
    pub b8x8: u8,
}

impl HintCounts {
    pub(crate) fn raw(self) -> sys::NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE {
        let mut raw = sys::NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE::default();
        raw.set_numCandsPerBlk16x16(self.b16x16.into());
        raw.set_numCandsPerBlk16x8(self.b16x8.into());
        raw.set_numCandsPerBlk8x16(self.b8x16.into());
        raw.set_numCandsPerBlk8x8(self.b8x8.into());
        raw
    }

    pub(crate) fn fields(self) -> [u8; 4] {
        [self.b16x16, self.b16x8, self.b8x16, self.b8x8]
    }

    /// Hints for one block.
    pub(crate) fn total(self) -> usize {
        self.fields()
            .into_iter()
            .zip([1, 2, 2, 4])
            .map(|(n, parts)| usize::from(n) * parts)
            .sum()
    }
}

/// Settings of one H.264 encoder, filled from a preset by
/// [Nvenc::preset](super::Nvenc::preset).
///
/// Every field starts with the value that the driver uses for the preset.
#[derive(Clone)]
pub struct H264Config {
    preset: Preset,
    tuning: Tuning,
    // Keeps driver values that have no field here.
    base: Box<sys::NV_ENC_CONFIG>,
    /// Layout of the input pictures. See [Self::set_input].
    pub input: Format,
    /// Profile.
    pub profile: Profile,
    /// level_idc, with 9 for level 1b. `None` selects the lowest level that fits.
    pub level: Option<u32>,
    /// Bitrate, quality and analysis.
    pub rate: RateControl,
    /// Picture types and references.
    pub structure: Structure,
    /// Coding tools and sample format.
    pub coding: Coding,
    /// Video usability information.
    pub vui: Vui,
    /// Parameter sets and SEI messages.
    pub headers: Headers,
    /// Display aspect ratio. `None` means square pixels.
    pub display_aspect: Option<(u32, u32)>,
    /// Largest picture size for later changes of the size. `None` fixes the size.
    pub max_size: Option<(u32, u32)>,
    /// Largest number of motion hints per block for list 0 and list 1.
    pub motion_hints: Option<[HintCounts; 2]>,
    /// Statistics for each block or row.
    pub statistics: Statistics,
    /// Count intra and inter blocks and average the motion of each picture.
    pub motion_statistics: bool,
    /// Pictures that can be in the encoder beyond those that B pictures and
    /// lookahead hold back.
    pub queue: u32,
}

fn unknown(setting: &'static str) -> Error {
    Error::Invalid {
        setting,
        reason: "the driver returned an unknown value",
    }
}

fn present<T>(flag: u32, value: T) -> Option<T> {
    (flag != 0).then_some(value)
}

impl H264Config {
    /// Preset that filled this configuration.
    pub fn preset(&self) -> Preset {
        self.preset
    }

    /// Tuning that filled this configuration.
    pub fn tuning(&self) -> Tuning {
        self.tuning
    }

    /// Set the input format together with the coded chroma and bit depth
    /// that keep all of its information. RGB is coded as 4:2:0.
    pub fn set_input(&mut self, input: Format) {
        self.input = input;
        self.coding.chroma = input.chroma().unwrap_or(Chroma::Yuv420);
        self.coding.depth = input.depth();
    }

    /// Set the distance between IDR pictures, or [INFINITE].
    pub fn set_gop(&mut self, pictures: u32) {
        self.structure.gop_length = pictures;
        self.structure.idr_period = pictures;
    }

    pub(crate) fn read(
        preset: Preset,
        tuning: Tuning,
        raw: Box<sys::NV_ENC_CONFIG>,
    ) -> Result<Self, Error> {
        let rc = &raw.rcParams;
        // SAFETY: the driver filled this union for H.264, and all bit patterns are valid.
        let h = unsafe { &raw.encodeCodecConfig.h264Config };
        let v = &h.h264VUIParameters;
        let layers = |i: usize| present(rc.temporallayerIdxMask >> i & 1, rc.temporalLayerQP[i]);
        Ok(Self {
            preset,
            tuning,
            input: Format::Nv12,
            profile: if raw.profileGUID == sys::GUID::default() {
                // Presets leave the choice open.
                Profile::Auto
            } else {
                Profile::from_guid(raw.profileGUID).ok_or_else(|| unknown("profile"))?
            },
            level: present(h.level, h.level),
            rate: RateControl {
                mode: RateMode::read(rc.rateControlMode)?,
                constant_qp: Qp::read(rc.constQP),
                bitrate: rc.averageBitRate,
                max_bitrate: rc.maxBitRate,
                vbv_size: rc.vbvBufferSize,
                vbv_initial: rc.vbvInitialDelay,
                min_qp: present(rc.enableMinQP(), Qp::read(rc.minQP)),
                max_qp: present(rc.enableMaxQP(), Qp::read(rc.maxQP)),
                initial_qp: present(rc.enableInitialRCQP(), Qp::read(rc.initialRCQP)),
                target_quality: f32::from(rc.targetQuality)
                    + f32::from(rc.targetQualityLSB) / 256.0,
                spatial_aq: rc.enableAQ() != 0,
                spatial_aq_strength: rc.aqStrength() as u8,
                temporal_aq: rc.enableTemporalAQ() != 0,
                lookahead: present(rc.enableLookahead(), rc.lookaheadDepth),
                lookahead_level: LookaheadLevel::read(rc.lookaheadLevel)?,
                adaptive_i: rc.disableIadapt() == 0,
                adaptive_b: rc.disableBadapt() == 0,
                multipass: Multipass::read(rc.multiPass)?,
                zero_reorder_delay: rc.zeroReorderDelay() != 0,
                non_reference_p: rc.enableNonRefP() != 0,
                strict_gop: rc.strictGOPTarget() != 0,
                low_delay_key_scale: rc.lowDelayKeyFrameScale,
                qp_map: QpMap::read(rc.qpMapMode)?,
                cb_qp_offset: rc.cbQPIndexOffset,
                cr_qp_offset: rc.crQPIndexOffset,
                temporal_layer_qp: std::array::from_fn(layers),
            },
            structure: Structure {
                gop_length: raw.gopLength,
                idr_period: h.idrPeriod,
                anchor_distance: raw.frameIntervalP.max(0) as u32,
                b_reference: BReference::read(h.useBFramesAsRef)?,
                unidirectional_b: false,
                hierarchical_p: h.hierarchicalPFrames() != 0,
                hierarchical_b: h.hierarchicalBFrames() != 0,
                max_references: h.maxNumRefFrames,
                references_l0: h.numRefL0,
                references_l1: h.numRefL1,
                long_term: present(
                    h.enableLTR(),
                    LongTerm {
                        frames: h.ltrNumFrames,
                        automatic: h.ltrTrustMode != 0,
                    },
                ),
                intra_refresh: present(
                    h.enableIntraRefresh(),
                    IntraRefresh {
                        period: h.intraRefreshPeriod,
                        duration: h.intraRefreshCnt,
                    },
                ),
                single_slice_intra_refresh: h.singleSliceIntraRefresh() != 0,
                temporal_svc: h.enableTemporalSVC() != 0,
                temporal_layers: h.numTemporalLayers,
                max_temporal_layers: h.maxTemporalLayers,
                weighted_prediction: false,
                temporal_filter: TemporalFilter::read(h.tfLevel)?,
                manual_types: false,
            },
            coding: Coding {
                chroma: match h.chromaFormatIDC {
                    // The driver leaves zero for its default.
                    0 | 1 => Chroma::Yuv420,
                    2 => Chroma::Yuv422,
                    3 => Chroma::Yuv444,
                    _ => return Err(unknown("chroma")),
                },
                depth: match h.outputBitDepth {
                    0 => BitDepth::Eight,
                    n => BitDepth::read(n)?,
                },
                entropy: Entropy::read(h.entropyCodingMode)?,
                adaptive_transform: AdaptiveTransform::read(h.adaptiveTransformMode)?,
                direct: DirectMode::read(h.bdirectMode)?,
                order: MacroblockOrder::read(h.fmoMode)?,
                motion_precision: MotionPrecision::read(raw.mvPrecision)?,
                deblocking: match h.disableDeblockingFilterIDC {
                    0 => Deblocking::On,
                    1 => Deblocking::Off,
                    2 => Deblocking::InsideSlices,
                    _ => return Err(unknown("deblocking")),
                },
                slices: Slices::read(h.sliceMode, h.sliceModeData)?,
                constrained_intra: h.useConstrainedIntraPred() != 0,
                constrained_encoding: h.enableConstrainedEncoding() != 0,
                lossless: h.qpPrimeYZeroTransformBypassFlag() != 0,
                monochrome: raw.monoChromeEncoding != 0,
            },
            vui: Vui {
                color: present(
                    v.videoSignalTypePresentFlag,
                    if v.colourDescriptionPresentFlag != 0 {
                        ColorTags {
                            primaries: v.colourPrimaries as u8,
                            transfer: v.transferCharacteristics as u8,
                            matrix: v.colourMatrix as u8,
                            full_range: v.videoFullRangeFlag != 0,
                        }
                    } else {
                        ColorTags {
                            primaries: 2,
                            transfer: 2,
                            matrix: 2,
                            full_range: v.videoFullRangeFlag != 0,
                        }
                    },
                ),
                video_format: if v.videoSignalTypePresentFlag != 0 {
                    VideoFormat::read(v.videoFormat)?
                } else {
                    VideoFormat::Unspecified
                },
                overscan: present(v.overscanInfoPresentFlag, v.overscanInfo != 0),
                chroma_location: present(
                    v.chromaSampleLocationFlag,
                    (v.chromaSampleLocationTop, v.chromaSampleLocationBot),
                ),
                bitstream_restriction: v.bitstreamRestrictionFlag != 0,
                timing: present(v.timingInfoPresentFlag, (v.numUnitInTicks, v.timeScale)),
            },
            headers: Headers {
                repeat_parameter_sets: h.repeatSPSPPS() != 0,
                omit_parameter_sets: h.disableSPSPPS() != 0,
                sps_id: h.spsId,
                pps_id: h.ppsId,
                access_unit_delimiter: h.outputAUD() != 0,
                buffering_period: h.outputBufferingPeriodSEI() != 0,
                picture_timing: h.outputPictureTimingSEI() != 0,
                recovery_point: h.outputRecoveryPointSEI() != 0,
                frame_packing: if h.outputFramePackingSEI() != 0 {
                    FramePacking::read(h.stereoMode)?
                } else {
                    FramePacking::None
                },
                time_code: h.enableTimeCode() != 0,
                variable_frame_rate: h.enableVFR() != 0,
                filler: h.enableFillerDataInsertion() != 0,
                omit_svc_prefix: h.disableSVCPrefixNalu() != 0,
                scalability_info: h.enableScalabilityInfoSEI() != 0,
            },
            display_aspect: None,
            max_size: None,
            motion_hints: None,
            statistics: Statistics::Off,
            motion_statistics: false,
            queue: 4,
            base: raw,
        })
    }

    pub(crate) fn write(&self, api: ApiVersion) -> Box<sys::NV_ENC_CONFIG> {
        let mut raw = self.base.clone();
        raw.version = sys::NV_ENC_CONFIG_VER.of(api);
        raw.profileGUID = self.profile.guid();
        raw.gopLength = self.structure.gop_length;
        raw.frameIntervalP = self.structure.anchor_distance as i32;
        raw.mvPrecision = self.coding.motion_precision.raw();
        raw.monoChromeEncoding = self.coding.monochrome.into();

        let (rc, rate) = (&mut raw.rcParams, &self.rate);
        rc.rateControlMode = rate.mode.raw();
        rc.constQP = rate.constant_qp.raw();
        rc.averageBitRate = rate.bitrate;
        rc.maxBitRate = rate.max_bitrate;
        rc.vbvBufferSize = rate.vbv_size;
        rc.vbvInitialDelay = rate.vbv_initial;
        rc.set_enableMinQP(rate.min_qp.is_some().into());
        rc.set_enableMaxQP(rate.max_qp.is_some().into());
        rc.set_enableInitialRCQP(rate.initial_qp.is_some().into());
        if let Some(qp) = rate.min_qp {
            rc.minQP = qp.raw();
        }
        if let Some(qp) = rate.max_qp {
            rc.maxQP = qp.raw();
        }
        if let Some(qp) = rate.initial_qp {
            rc.initialRCQP = qp.raw();
        }
        let quality = (rate.target_quality * 256.0).round() as u16;
        rc.targetQuality = (quality >> 8) as u8;
        rc.targetQualityLSB = quality as u8;
        rc.set_enableAQ(rate.spatial_aq.into());
        rc.set_aqStrength(rate.spatial_aq_strength.into());
        rc.set_enableTemporalAQ(rate.temporal_aq.into());
        rc.set_enableLookahead(rate.lookahead.is_some().into());
        if let Some(depth) = rate.lookahead {
            rc.lookaheadDepth = depth;
        }
        rc.lookaheadLevel = rate.lookahead_level.raw();
        rc.set_disableIadapt((!rate.adaptive_i).into());
        rc.set_disableBadapt((!rate.adaptive_b).into());
        rc.multiPass = rate.multipass.raw();
        rc.set_zeroReorderDelay(rate.zero_reorder_delay.into());
        rc.set_enableNonRefP(rate.non_reference_p.into());
        rc.set_strictGOPTarget(rate.strict_gop.into());
        rc.lowDelayKeyFrameScale = rate.low_delay_key_scale;
        rc.qpMapMode = rate.qp_map.raw();
        rc.cbQPIndexOffset = rate.cb_qp_offset;
        rc.crQPIndexOffset = rate.cr_qp_offset;
        rc.temporallayerIdxMask = 0;
        for (i, qp) in rate.temporal_layer_qp.iter().enumerate() {
            if let Some(qp) = qp {
                rc.temporallayerIdxMask |= 1 << i;
                rc.temporalLayerQP[i] = *qp;
            }
        }

        // SAFETY: the union holds the H.264 member, and all bit patterns are valid.
        let h = unsafe { &mut raw.encodeCodecConfig.h264Config };
        let s = &self.structure;
        h.level = self.level.unwrap_or(sys::NV_ENC_LEVEL_AUTOSELECT);
        h.idrPeriod = s.idr_period;
        h.useBFramesAsRef = s.b_reference.raw();
        h.set_hierarchicalPFrames(s.hierarchical_p.into());
        h.set_hierarchicalBFrames(s.hierarchical_b.into());
        h.maxNumRefFrames = s.max_references;
        h.numRefL0 = s.references_l0;
        h.numRefL1 = s.references_l1;
        h.set_enableLTR(s.long_term.is_some().into());
        if let Some(long) = s.long_term {
            h.ltrNumFrames = long.frames;
            h.ltrTrustMode = long.automatic.into();
        }
        h.set_enableIntraRefresh(s.intra_refresh.is_some().into());
        if let Some(refresh) = s.intra_refresh {
            h.intraRefreshPeriod = refresh.period;
            h.intraRefreshCnt = refresh.duration;
        }
        h.set_singleSliceIntraRefresh(s.single_slice_intra_refresh.into());
        h.set_enableTemporalSVC(s.temporal_svc.into());
        h.numTemporalLayers = s.temporal_layers;
        h.maxTemporalLayers = s.max_temporal_layers;
        h.tfLevel = s.temporal_filter.raw();

        let c = &self.coding;
        h.chromaFormatIDC = match c.chroma {
            Chroma::Yuv420 => 1,
            Chroma::Yuv422 => 2,
            Chroma::Yuv444 => 3,
        };
        h.outputBitDepth = c.depth.raw();
        h.inputBitDepth = self.input.depth().raw();
        h.entropyCodingMode = c.entropy.raw();
        h.adaptiveTransformMode = c.adaptive_transform.raw();
        h.bdirectMode = c.direct.raw();
        h.fmoMode = c.order.raw();
        h.disableDeblockingFilterIDC = c.deblocking as u32;
        (h.sliceMode, h.sliceModeData) = c.slices.raw();
        h.set_useConstrainedIntraPred(c.constrained_intra.into());
        h.set_enableConstrainedEncoding(c.constrained_encoding.into());
        h.set_qpPrimeYZeroTransformBypassFlag(c.lossless.into());

        let (v, vui) = (&mut h.h264VUIParameters, &self.vui);
        v.videoSignalTypePresentFlag = vui.color.is_some().into();
        v.colourDescriptionPresentFlag = 0;
        if let Some(color) = vui.color {
            v.videoFormat = vui.video_format.raw();
            v.videoFullRangeFlag = color.full_range.into();
            let codes = [color.primaries, color.transfer, color.matrix];
            v.colourDescriptionPresentFlag = (codes != [2; 3]).into();
            v.colourPrimaries = color.primaries.into();
            v.transferCharacteristics = color.transfer.into();
            v.colourMatrix = color.matrix.into();
        }
        v.overscanInfoPresentFlag = vui.overscan.is_some().into();
        v.overscanInfo = vui.overscan.unwrap_or(false).into();
        v.chromaSampleLocationFlag = vui.chroma_location.is_some().into();
        if let Some((top, bottom)) = vui.chroma_location {
            (v.chromaSampleLocationTop, v.chromaSampleLocationBot) = (top, bottom);
        }
        v.bitstreamRestrictionFlag = vui.bitstream_restriction.into();
        v.timingInfoPresentFlag = vui.timing.is_some().into();
        if let Some((units, scale)) = vui.timing {
            (v.numUnitInTicks, v.timeScale) = (units, scale);
        }

        let n = &self.headers;
        h.set_repeatSPSPPS(n.repeat_parameter_sets.into());
        h.set_disableSPSPPS(n.omit_parameter_sets.into());
        h.spsId = n.sps_id;
        h.ppsId = n.pps_id;
        h.set_outputAUD(n.access_unit_delimiter.into());
        h.set_outputBufferingPeriodSEI(n.buffering_period.into());
        h.set_outputPictureTimingSEI(n.picture_timing.into());
        h.set_outputRecoveryPointSEI(n.recovery_point.into());
        h.set_outputFramePackingSEI((n.frame_packing != FramePacking::None).into());
        h.stereoMode = n.frame_packing.raw();
        h.set_enableTimeCode(n.time_code.into());
        h.set_enableVFR(n.variable_frame_rate.into());
        h.set_enableFillerDataInsertion(n.filler.into());
        h.set_disableSVCPrefixNalu(n.omit_svc_prefix.into());
        h.set_enableScalabilityInfoSEI(n.scalability_info.into());
        raw
    }

    /// Pictures that the encoder can hold before it returns the first packet.
    pub(crate) fn delay(&self) -> u32 {
        self.structure.anchor_distance.max(1) - 1
            + u32::from(self.rate.lookahead.unwrap_or(0))
            + self.filter_delay()
    }

    /// Pictures that the temporal filter reads ahead, as measured. The header
    /// does not mention them.
    fn filter_delay(&self) -> u32 {
        match self.structure.temporal_filter {
            TemporalFilter::Off => 0,
            TemporalFilter::Level4 => 2,
        }
    }

    /// Pictures that stay in the encoder after it reported that it codes.
    pub(crate) fn held(&self) -> u32 {
        match self.rate.lookahead {
            Some(_) => self.delay(),
            None => self.filter_delay(),
        }
    }

    /// Pictures by which decoding runs ahead of display.
    pub(crate) fn reorder(&self) -> u32 {
        let distance = self.structure.anchor_distance;
        if distance < 2 || self.structure.manual_types {
            return 0;
        }
        match self.structure.b_reference {
            BReference::Disabled | BReference::Each if !self.structure.hierarchical_b => 1,
            BReference::Middle if !self.structure.hierarchical_b => 1 + u32::from(distance > 2),
            _ => distance.next_power_of_two().ilog2(),
        }
    }

    /// Reject settings that the interface version or the GPU lacks, and
    /// combinations that the driver would ignore.
    pub(crate) fn check(&self, caps: &Capabilities, direct3d12: bool) -> Result<(), Error> {
        for (setting, needs, used) in SINCE {
            if used(self) && caps.api < *needs {
                return Err(Error::NeedsNewerApi {
                    setting,
                    needs: *needs,
                    using: caps.api,
                });
            }
        }
        for (setting, supported) in GPU {
            if !supported(self, caps) {
                return Err(Error::Unsupported { setting });
            }
        }
        for (setting, reason, wrong) in CONFLICTS {
            if wrong(self) {
                return Err(Error::Invalid { setting, reason });
            }
        }
        if direct3d12 && self.headers.time_code {
            return Err(Error::Invalid {
                setting: "time code",
                reason: "the driver ignores it with Direct3D 12",
            });
        }
        Ok(())
    }
}

type Used = fn(&H264Config) -> bool;
type Supported = fn(&H264Config, &Capabilities) -> bool;

/// Settings that are younger than the oldest supported interface version.
/// Settings of single pictures are checked when a picture is submitted.
const SINCE: &[(&str, ApiVersion, Used)] = &[
    ("High 10 profile", ApiVersion::V13_0, |c| {
        c.profile == Profile::High10
    }),
    ("High 4:2:2 profile", ApiVersion::V13_0, |c| {
        c.profile == Profile::High422
    }),
    ("10-bit H.264", ApiVersion::V13_0, |c| {
        c.coding.depth == BitDepth::Ten
    }),
    ("4:2:2 chroma", ApiVersion::V13_0, |c| {
        c.coding.chroma == Chroma::Yuv422
    }),
    ("4:2:2 input", ApiVersion::V13_0, |c| {
        matches!(c.input, Format::Nv16 | Format::P210)
    }),
    ("temporal filter", ApiVersion::V13_0, |c| {
        c.structure.temporal_filter != TemporalFilter::Off
    }),
    ("hierarchical B references", ApiVersion::V13_1, |c| {
        c.structure.b_reference == BReference::Hierarchical
    }),
];

/// Settings that not every GPU has.
const GPU: &[(&str, Supported)] = &[
    ("this input format", |c, g| g.formats.contains(&c.input)),
    ("this profile", |c, g| {
        c.profile == Profile::Auto || g.profiles.contains(&c.profile)
    }),
    ("10-bit H.264", |c, g| {
        c.coding.depth == BitDepth::Eight || g.ten_bit
    }),
    ("4:2:2 chroma", |c, g| {
        c.coding.chroma != Chroma::Yuv422 || g.yuv422
    }),
    ("4:4:4 chroma", |c, g| {
        c.coding.chroma != Chroma::Yuv444 || g.yuv444
    }),
    ("this level", |c, g| {
        c.level.is_none_or(|n| n == 9 || n <= g.max_level)
    }),
    ("this rate control mode", |c, g| {
        c.rate.mode == RateMode::ConstantQp || g.rate_modes & c.rate.mode.raw() != 0
    }),
    ("a custom VBV size", |c, g| {
        c.rate.vbv_size == 0 || g.custom_vbv
    }),
    ("lookahead", |c, g| {
        c.rate.lookahead.is_none() || g.lookahead
    }),
    ("this lookahead level", |c, g| {
        c.rate.lookahead_level == LookaheadLevel::Auto
            || c.rate.lookahead_level.raw() <= g.max_lookahead_level
    }),
    ("temporal AQ", |c, g| !c.rate.temporal_aq || g.temporal_aq),
    ("emphasis maps", |c, g| {
        c.rate.qp_map != QpMap::Emphasis || g.emphasis_map
    }),
    ("this number of B pictures", |c, g| {
        c.structure.anchor_distance <= g.max_b_frames + 1
    }),
    ("this B reference mode", |c, g| {
        c.structure.b_reference == BReference::Disabled
            || g.b_reference & c.structure.b_reference.raw() != 0
    }),
    ("unidirectional B pictures", |c, g| {
        !c.structure.unidirectional_b || g.unidirectional_b
    }),
    ("a choice of references per list", |c, g| {
        (c.structure.references_l0 | c.structure.references_l1) == 0 || g.multiple_references
    }),
    ("this number of long-term references", |c, g| {
        c.structure
            .long_term
            .is_none_or(|l| l.frames <= g.max_long_term)
    }),
    ("weighted prediction", |c, g| {
        !c.structure.weighted_prediction || g.weighted_prediction
    }),
    ("this number of temporal layers", |c, g| {
        c.structure
            .temporal_layers
            .max(c.structure.max_temporal_layers)
            <= g.max_temporal_layers.max(1)
    }),
    ("temporal scalability", |c, g| {
        !c.structure.temporal_svc || g.temporal_svc
    }),
    ("hierarchical P pictures", |c, g| {
        !c.structure.hierarchical_p || g.hierarchical_p
    }),
    ("hierarchical B pictures", |c, g| {
        !c.structure.hierarchical_b || g.hierarchical_b
    }),
    ("intra refresh", |c, g| {
        c.structure.intra_refresh.is_none() || g.intra_refresh
    }),
    ("single-slice intra refresh", |c, g| {
        !c.structure.single_slice_intra_refresh || g.single_slice_intra_refresh
    }),
    ("the temporal filter", |c, g| {
        c.structure.temporal_filter == TemporalFilter::Off || g.temporal_filter
    }),
    ("CABAC", |c, g| {
        c.coding.entropy != Entropy::Cabac || g.cabac
    }),
    ("the adaptive transform", |c, g| {
        c.coding.adaptive_transform != AdaptiveTransform::Enabled || g.adaptive_transform
    }),
    ("direct modes", |c, g| {
        !matches!(c.coding.direct, DirectMode::Temporal | DirectMode::Spatial) || g.direct_modes
    }),
    ("flexible macroblock ordering", |c, g| {
        c.coding.order != MacroblockOrder::Flexible || g.fmo
    }),
    ("quarter-pixel motion", |c, g| {
        c.coding.motion_precision != MotionPrecision::Quarter || g.quarter_pixel
    }),
    ("constrained encoding", |c, g| {
        !c.coding.constrained_encoding || g.constrained_encoding
    }),
    ("lossless coding", |c, g| !c.coding.lossless || g.lossless),
    ("monochrome coding", |c, g| {
        !c.coding.monochrome || g.monochrome
    }),
    ("block statistics", |c, g| {
        c.statistics != Statistics::Blocks || g.block_statistics
    }),
    ("row statistics", |c, g| {
        c.statistics != Statistics::Rows || g.row_statistics
    }),
    ("changing the picture size", |c, g| {
        c.max_size.is_none() || g.change_size
    }),
];

/// Combinations that nvEncodeAPI.h documents as ignored or unsupported.
const CONFLICTS: &[(&str, &str, Used)] = &[
    (
        "input format",
        "its chroma differs from the coded chroma",
        |c| c.input.chroma().is_some_and(|n| n != c.coding.chroma),
    ),
    ("target quality", "must be from 0 to 51", |c| {
        !(0.0..=51.0).contains(&c.rate.target_quality)
    }),
    ("target quality", "needs variable bitrate", |c| {
        c.rate.target_quality > 0.0 && c.rate.mode != RateMode::Variable
    }),
    ("spatial AQ strength", "must be from 0 to 15", |c| {
        c.rate.spatial_aq_strength > 15
    }),
    (
        "lookahead",
        "at most 31 minus the number of B pictures",
        |c| {
            c.rate
                .lookahead
                .is_some_and(|n| u32::from(n) + c.structure.anchor_distance.max(1) > 32)
        },
    ),
    ("emphasis map", "not with spatial or temporal AQ", |c| {
        c.rate.qp_map == QpMap::Emphasis && (c.rate.spatial_aq || c.rate.temporal_aq)
    }),
    ("filler data", "needs constant bitrate", |c| {
        c.headers.filler && c.rate.mode != RateMode::Constant
    }),
    ("lossless", "needs constant QP 0", |c| {
        c.coding.lossless
            && (c.rate.mode != RateMode::ConstantQp || c.rate.constant_qp != Qp::default())
    }),
    (
        "lossless",
        "needs the High 4:4:4 or automatic profile",
        |c| c.coding.lossless && !matches!(c.profile, Profile::High444 | Profile::Auto),
    ),
    ("intra refresh", "needs an infinite GOP", |c| {
        c.structure.intra_refresh.is_some() && c.structure.gop_length != INFINITE
    }),
    (
        "intra refresh",
        "the duration must be shorter than the period",
        |c| {
            c.structure
                .intra_refresh
                .is_some_and(|r| r.duration == 0 || r.duration >= r.period)
        },
    ),
    ("long-term references", "not with B pictures", |c| {
        c.structure.long_term.is_some() && c.structure.anchor_distance > 1
    }),
    ("weighted prediction", "not with B pictures", |c| {
        c.structure.weighted_prediction && c.structure.anchor_distance > 1
    }),
    ("temporal filter", "needs at least four B pictures", |c| {
        c.structure.temporal_filter != TemporalFilter::Off && c.structure.anchor_distance < 5
    }),
    ("temporal filter", "not with zero reorder delay", |c| {
        c.structure.temporal_filter != TemporalFilter::Off && c.rate.zero_reorder_delay
    }),
    (
        "hierarchical B references",
        "need an anchor distance of 2, 4, 8, 16 or 32, one pass, no adaptive I or B, no lookahead above level 0 and automatic picture types",
        |c| {
            let (s, r) = (&c.structure, &c.rate);
            s.b_reference == BReference::Hierarchical
                && (!s.anchor_distance.is_power_of_two()
                    || s.anchor_distance > 32
                    || s.manual_types
                    || r.adaptive_i
                    || r.adaptive_b
                    || r.multipass != Multipass::Disabled
                    || (r.lookahead.is_some() && r.lookahead_level != LookaheadLevel::L0))
        },
    ),
    ("references per list", "must be from 0 to 7", |c| {
        c.structure.references_l0.max(c.structure.references_l1) > 7
    }),
    ("motion hints", "at most 15 per part", |c| {
        c.motion_hints
            .is_some_and(|h| h.iter().any(|n| n.fields().iter().any(|&n| n > 15)))
    }),
    (
        "parameter sets",
        "cannot be both repeated and omitted",
        |c| c.headers.repeat_parameter_sets && c.headers.omit_parameter_sets,
    ),
    ("colour description", "zero and three are reserved", |c| {
        // Matrix zero is RGB, which 4:4:4 can carry.
        c.vui.color.is_some_and(|t| {
            [t.primaries, t.transfer].iter().any(|n| matches!(n, 0 | 3))
                || t.matrix == 3
                || (t.matrix == 0 && c.coding.chroma != Chroma::Yuv444)
        })
    }),
    ("queue", "must be from 1 to 64", |c| {
        !(1..=64).contains(&c.queue)
    }),
];

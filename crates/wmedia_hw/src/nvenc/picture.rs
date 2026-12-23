//! Input pictures, their settings and what the driver reports about them.
use super::{ApiVersion, Error, Format, HintCounts, Slices, config::choices, sys};
use std::fmt;
use windows::Win32::Graphics::{
    Direct3D11::ID3D11Texture2D,
    Direct3D12::{ID3D12Fence, ID3D12Resource},
};
use wmedia_core::{AnyFrame, Bgra, Bytes, Frame, Nv12, Rgba, Timestamp, Yuv420p};

/// One plane of a CPU image.
#[derive(Clone)]
pub struct HostPlane {
    /// Bytes from the first visible pixel. The last row may omit padding.
    pub data: Bytes,
    /// Bytes from one row to the next.
    pub stride: usize,
}

/// Pixels of one picture.
///
/// Textures are read without a copy, so they must keep their content until
/// [Encoder::uses_texture](super::Encoder::uses_texture) or
/// [Encoder::uses_resource](super::Encoder::uses_resource) reports that they
/// are free. Writing earlier changes the coded picture.
pub enum Image {
    /// CPU frame in one of the shared layouts.
    Frame(AnyFrame),
    /// CPU planes in the order given by [Format].
    Planes(Vec<HostPlane>),
    /// Texture of the Direct3D 11 device that the session was opened with.
    D3d11 {
        /// Texture with the size of the picture.
        texture: ID3D11Texture2D,
        /// Subresource index for texture arrays.
        subresource: u32,
    },
    /// Texture of the Direct3D 12 device that the session was opened with.
    /// It must be in the common state when the fence is reached.
    D3d12 {
        /// Texture with the size of the picture.
        texture: ID3D12Resource,
        /// Fence signalled by the queue that draws the texture.
        fence: ID3D12Fence,
        /// The encoder waits on the GPU until the fence reaches this value.
        value: u64,
    },
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Frame(_) => "Frame",
            Self::Planes(_) => "Planes",
            Self::D3d11 { .. } => "D3d11",
            Self::D3d12 { .. } => "D3d12",
        })
    }
}

/// One picture to encode.
#[derive(Debug)]
pub struct Picture {
    /// Pixels.
    pub image: Image,
    /// Presentation time. Required when the settings allow B pictures.
    pub pts: Option<Timestamp>,
    /// Duration in units of the stream time base, copied to the packet.
    pub duration: Option<u64>,
    /// Settings for this picture only.
    pub options: PictureOptions,
}

impl Picture {
    /// A picture with default settings.
    pub fn new(image: Image, pts: Option<Timestamp>) -> Self {
        Self {
            image,
            pts,
            duration: None,
            options: PictureOptions::default(),
        }
    }
}

macro_rules! from_frame {
    ($($layout:ident),+) => {$(
        impl From<Frame<$layout>> for Picture {
            fn from(frame: Frame<$layout>) -> Self {
                let pts = frame.pts;
                Self::new(Image::Frame(AnyFrame::$layout(frame)), pts)
            }
        }
    )+};
}
from_frame!(Yuv420p, Nv12, Bgra, Rgba);

choices! {
    /// Type of a coded picture.
    PictureKind, "picture type" {
        /// Predicted from the past.
        P = NV_ENC_PIC_TYPE_P,
        /// Predicted from two references.
        B = NV_ENC_PIC_TYPE_B,
        /// Intra picture that keeps earlier references.
        I = NV_ENC_PIC_TYPE_I,
        /// Intra picture that starts a new sequence.
        Idr = NV_ENC_PIC_TYPE_IDR,
        /// B picture with only intra blocks.
        IntraB = NV_ENC_PIC_TYPE_BI,
        /// Skipped picture.
        Skipped = NV_ENC_PIC_TYPE_SKIPPED,
        /// First picture of an intra refresh.
        IntraRefresh = NV_ENC_PIC_TYPE_INTRA_REFRESH,
        /// P picture that is not a reference.
        NonReferenceP = NV_ENC_PIC_TYPE_NONREF_P,
        /// AV1 switch frame.
        Switch = NV_ENC_PIC_TYPE_SWITCH,
        /// Not reported.
        Unknown = NV_ENC_PIC_TYPE_UNKNOWN,
    }
}

choices! {
    /// Meaning of the clocks in a [TimeCode].
    DisplayStructure, "display structure" {
        /// One progressive frame, one clock.
        Frame = NV_ENC_PIC_STRUCT_DISPLAY_FRAME,
        /// Top field first, two clocks.
        TopBottom = NV_ENC_PIC_STRUCT_DISPLAY_FIELD_TOP_BOTTOM,
        /// Bottom field first, two clocks.
        BottomTop = NV_ENC_PIC_STRUCT_DISPLAY_FIELD_BOTTOM_TOP,
        /// Frame shown twice, two clocks.
        Double = NV_ENC_PIC_STRUCT_DISPLAY_FRAME_DOUBLING,
        /// Frame shown three times, three clocks.
        Triple = NV_ENC_PIC_STRUCT_DISPLAY_FRAME_TRIPLING,
    }
}

/// Picture type to force while the driver chooses the others.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Force {
    /// Intra picture that keeps earlier references.
    Intra,
    /// Intra picture that starts a new sequence.
    Idr,
}

/// Supplemental enhancement information to insert before the picture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sei {
    /// payloadType.
    pub kind: u32,
    /// Payload without emulation prevention. Payloads made mostly of zero
    /// bytes are refused, because the driver would cut them off.
    pub payload: Vec<u8>,
}

impl Sei {
    /// The driver inserts the escape bytes but reserves room for only one per
    /// three payload bytes. It silently drops the end of longer messages.
    pub(crate) fn cut_off(&self) -> bool {
        let (mut zeros, mut escapes) = (0, 0);
        for &byte in &self.payload {
            if zeros == 2 && byte <= 3 {
                escapes += 1;
                zeros = 0;
            }
            zeros = if byte == 0 { zeros + 1 } else { 0 };
        }
        escapes > self.payload.len() / 3
    }
}

/// One clock of a [TimeCode].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Clock {
    /// Hours from 0 to 23.
    pub hours: u8,
    /// Minutes from 0 to 59.
    pub minutes: u8,
    /// Seconds from 0 to 59.
    pub seconds: u8,
    /// Frame number within the second.
    pub frame: u8,
    /// counting_type from 0 to 31. Values above 1 need NVENC 13.1.
    pub counting: u8,
    /// discontinuity_flag.
    pub discontinuity: bool,
    /// cnt_dropped_flag.
    pub dropped: bool,
    /// time_offset.
    pub offset: u32,
}

/// Time code of one picture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimeCode {
    /// Meaning of the clocks.
    pub display: DisplayStructure,
    /// Clocks for each displayed field or frame.
    pub clocks: [Clock; 3],
}

/// A motion vector suggested to the encoder.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MotionHint {
    /// Horizontal whole pixels from -2048 to 2047.
    pub x: i16,
    /// Vertical whole pixels from -512 to 511.
    pub y: i16,
    /// Marks an unused entry.
    pub invalid: bool,
    /// Refers to list 1 in place of list 0.
    pub list1: bool,
    /// Block shape. 0 is 16×16, 1 is 16×8, 2 is 8×16 and 3 is 8×8.
    pub shape: u8,
    /// Last hint of a part.
    pub last_of_part: bool,
    /// Last hint of a block.
    pub last_of_block: bool,
}

/// Motion hints of one picture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MotionHints {
    /// Hints per block for list 0 and list 1, within the limits of the settings.
    pub counts: [HintCounts; 2],
    /// Hints of all blocks in raster order.
    pub hints: Vec<MotionHint>,
    /// Distance in pictures to the reference of each list. Zero means one.
    pub distance: [u16; 2],
}

/// Type and order of a picture when the application decides.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Manual {
    /// Picture type.
    pub kind: PictureKind,
    /// Picture order count, twice the display position since the last IDR picture.
    pub order: u32,
    /// Keep the picture as a reference.
    pub reference: bool,
}

/// Settings for one picture.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PictureOptions {
    /// Force an intra picture.
    pub force: Option<Force>,
    /// Write the parameter sets before this picture. The driver does it only
    /// for a forced IDR picture.
    pub parameter_sets: bool,
    /// One value per 16×16 block in raster order, read according to
    /// [RateControl::qp_map](super::RateControl::qp_map).
    pub qp_map: Option<Vec<i8>>,
    /// Apply the lower QP limit before the map is added. Needs NVENC 13.1.
    pub min_qp_before_map: bool,
    /// Apply the upper QP limit before the map is added. Needs NVENC 13.1.
    pub max_qp_before_map: bool,
    /// Messages to insert.
    pub sei: Vec<Sei>,
    /// Keep this picture as the long-term reference with this index.
    pub mark_long_term: Option<u32>,
    /// Bit mask of the long-term references that this picture may use.
    pub use_long_term: Option<u32>,
    /// Start an intra refresh over this number of pictures.
    pub intra_refresh: Option<u32>,
    /// Code the slices of this picture independently.
    pub constrained: bool,
    /// Change the size of the slices. The kind of division cannot change.
    pub slices: Option<Slices>,
    /// Slices to code as intra, with [Slices::Count].
    pub intra_slices: Vec<u32>,
    /// Time code message.
    pub time_code: Option<TimeCode>,
    /// Motion hints.
    pub motion_hints: Option<MotionHints>,
    /// Distance in coding order to the most similar earlier picture, or zero.
    /// Needs NVENC 13.1.
    pub reference_distance: i32,
    /// Picture type with
    /// [Structure::manual_types](super::Structure::manual_types).
    pub manual: Option<Manual>,
}

impl PictureOptions {
    pub(crate) fn check(&self, api: ApiVersion) -> Result<(), Error> {
        let counting = self
            .time_code
            .is_some_and(|t| t.clocks.iter().any(|c| c.counting > 1));
        for (setting, used) in [
            (
                "QP limits before the QP map",
                self.min_qp_before_map || self.max_qp_before_map,
            ),
            ("reference distance", self.reference_distance != 0),
            ("time code counting type", counting),
        ] {
            if used && api < ApiVersion::V13_1 {
                return Err(Error::NeedsNewerApi {
                    setting,
                    needs: ApiVersion::V13_1,
                    using: api,
                });
            }
        }
        Ok(())
    }
}

/// Everything the driver reads through pointers for one picture. It stays
/// alive until the packet of that picture arrives.
#[derive(Default)]
pub(crate) struct Payload {
    qp_map: Vec<i8>,
    sei: Vec<Vec<u8>>,
    sei_table: Vec<sys::NV_ENC_SEI_PAYLOAD>,
    intra_slices: Vec<u32>,
    hints: Vec<sys::NVENC_EXTERNAL_ME_HINT>,
}

// SAFETY: the pointers in sei_table refer to the heap buffers in sei, which
// move together with this value.
unsafe impl Send for Payload {}

impl Payload {
    /// Move the picture's settings into driver parameters. Lengths were
    /// checked by the encoder.
    pub fn apply(options: PictureOptions, raw: &mut sys::NV_ENC_PIC_PARAMS) -> Self {
        let mut kept = Self::default();
        raw.encodePicFlags |= match options.force {
            None => 0,
            Some(Force::Intra) => sys::NV_ENC_PIC_FLAG_FORCEINTRA,
            Some(Force::Idr) => sys::NV_ENC_PIC_FLAG_FORCEIDR,
        };
        for (flag, set) in [
            (sys::NV_ENC_PIC_FLAG_OUTPUT_SPSPPS, options.parameter_sets),
            (
                sys::NV_ENC_PIC_FLAG_PREQPDELTAMINQP,
                options.min_qp_before_map,
            ),
            (
                sys::NV_ENC_PIC_FLAG_PREQPDELTAMAXQP,
                options.max_qp_before_map,
            ),
        ] {
            raw.encodePicFlags |= if set { flag } else { 0 };
        }
        raw.diffPicNumHint = options.reference_distance;
        if let Some(map) = options.qp_map {
            kept.qp_map = map;
            raw.qpDeltaMap = kept.qp_map.as_mut_ptr();
            raw.qpDeltaMapSize = kept.qp_map.len() as u32;
        }
        if let Some(motion) = options.motion_hints {
            kept.hints = motion.hints.iter().map(|h| h.raw()).collect();
            raw.meHintCountsPerBlock = motion.counts.map(HintCounts::raw);
            raw.meExternalHints = kept.hints.as_mut_ptr();
            raw.meHintRefPicDist = motion.distance;
        }
        // SAFETY: the caller zeroed the union, and all bit patterns of the
        // H.264 member are valid.
        let h = unsafe { &mut raw.codecPicParams.h264PicParams };
        if let Some(manual) = options.manual {
            raw.pictureType = manual.kind.raw();
            h.displayPOCSyntax = manual.order;
            h.refPicFlag = manual.reference.into();
        }
        kept.sei = options.sei.iter().map(|s| s.payload.clone()).collect();
        kept.sei_table = options
            .sei
            .iter()
            .zip(&mut kept.sei)
            .map(|(sei, bytes)| sys::NV_ENC_SEI_PAYLOAD {
                payloadSize: bytes.len() as u32,
                payloadType: sei.kind,
                payload: bytes.as_mut_ptr(),
            })
            .collect();
        if !kept.sei_table.is_empty() {
            h.seiPayloadArrayCnt = kept.sei_table.len() as u32;
            h.seiPayloadArray = kept.sei_table.as_mut_ptr();
        }
        if let Some(index) = options.mark_long_term {
            h.set_ltrMarkFrame(1);
            h.ltrMarkFrameIdx = index;
        }
        if let Some(mask) = options.use_long_term {
            h.set_ltrUseFrames(1);
            h.ltrUseFrameBitmap = mask;
        }
        h.forceIntraRefreshWithFrameCnt = options.intra_refresh.unwrap_or(0);
        h.set_constrainedFrame(options.constrained.into());
        if let Some(slices) = options.slices {
            h.set_sliceModeDataUpdate(1);
            (h.sliceMode, h.sliceModeData) = slices.raw();
        }
        if !options.intra_slices.is_empty() {
            kept.intra_slices = options.intra_slices;
            h.forceIntraSliceCount = kept.intra_slices.len() as u32;
            h.forceIntraSliceIdx = kept.intra_slices.as_mut_ptr();
        }
        match options.time_code {
            None => h.timeCode.skipClockTimestampInsertion = 1,
            Some(code) => {
                h.timeCode.displayPicStruct = code.display.raw();
                h.timeCode.clockTimestamp = code.clocks.map(|c| c.raw());
            }
        }
        kept
    }
}

impl Clock {
    fn raw(&self) -> sys::NV_ENC_CLOCK_TIMESTAMP_SET {
        let mut raw = sys::NV_ENC_CLOCK_TIMESTAMP_SET::default();
        raw.set_countingTypeLSB((self.counting & 1).into());
        raw.set_countingTypeMSB((self.counting >> 1).into());
        raw.set_discontinuityFlag(self.discontinuity.into());
        raw.set_cntDroppedFrames(self.dropped.into());
        raw.set_nFrames(self.frame.into());
        raw.set_secondsValue(self.seconds.into());
        raw.set_minutesValue(self.minutes.into());
        raw.set_hoursValue(self.hours.into());
        raw.timeOffset = self.offset;
        raw
    }

    pub(crate) fn valid(&self) -> bool {
        self.hours < 24 && self.minutes < 60 && self.seconds < 60 && self.counting < 32
    }
}

impl MotionHint {
    fn raw(&self) -> sys::NVENC_EXTERNAL_ME_HINT {
        let mut raw = sys::NVENC_EXTERNAL_ME_HINT::default();
        raw.set_mvx(self.x.into());
        raw.set_mvy(self.y.into());
        raw.set_refidx(if self.invalid { 31 } else { 0 });
        raw.set_dir(self.list1.into());
        raw.set_partType(self.shape.into());
        raw.set_lastofPart(self.last_of_part.into());
        raw.set_lastOfMB(self.last_of_block.into());
        raw
    }

    pub(crate) fn valid(&self) -> bool {
        (-2048..2048).contains(&self.x) && (-512..512).contains(&self.y) && self.shape < 4
    }
}

/// Coding result of one block or one row of blocks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AreaStatistics {
    /// Quantizer.
    pub qp: u8,
    /// Bits.
    pub bits: u32,
    /// Prediction error. Zero before NVENC 13.0.
    pub satd: u32,
}

/// What the driver reports about one packet.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// Number of the picture in the order of submission, counted from zero.
    pub picture: u64,
    /// Coded type.
    pub kind: PictureKind,
    /// Average quantizer.
    pub average_qp: u32,
    /// Prediction error of the whole picture.
    pub satd: u32,
    /// Index of the picture as a long-term reference.
    pub long_term: Option<u32>,
    /// Bit mask of the long-term references that were used.
    pub long_term_used: u32,
    /// Temporal layer.
    pub temporal_layer: u32,
    /// Number of the picture in display order.
    pub display: u32,
    /// Intra blocks, with [H264Config::motion_statistics](super::H264Config::motion_statistics).
    pub intra_blocks: u32,
    /// Inter blocks including skipped ones, with the same setting.
    pub inter_blocks: u32,
    /// Average motion vector, with the same setting.
    pub average_motion: (i32, i32),
    /// Blocks or rows, according to [H264Config::statistics](super::H264Config::statistics).
    pub statistics: Vec<AreaStatistics>,
}

/// Planes of a CPU image after checking the layout.
pub(crate) fn host_planes(
    image: &Image,
    format: Format,
    width: u32,
    height: u32,
) -> Option<Vec<(&[u8], usize)>> {
    fn frame<P: wmedia_core::PixelLayout>(
        frame: &Frame<P>,
        width: u32,
        height: u32,
    ) -> Option<Vec<(&[u8], usize)>> {
        let view = frame.view();
        let size = view.size();
        if (size.width.get(), size.height.get()) != (width, height) {
            return None;
        }
        (0..P::PLANES)
            .map(|i| view.plane(i).map(|p| (p.data, p.stride)))
            .collect()
    }
    match (image, format) {
        (Image::Frame(AnyFrame::Yuv420p(f)), Format::Yuv420p) => frame(f, width, height),
        (Image::Frame(AnyFrame::Nv12(f)), Format::Nv12) => frame(f, width, height),
        (Image::Frame(AnyFrame::Bgra(f)), Format::Bgra) => frame(f, width, height),
        (Image::Frame(AnyFrame::Rgba(f)), Format::Rgba) => frame(f, width, height),
        (Image::Planes(planes), _) => {
            let shape = format.planes(width, height);
            let fits = planes.len() == shape.len()
                && planes.iter().zip(&shape).all(|(p, &(bytes, rows))| {
                    let needed = p
                        .stride
                        .checked_mul(rows - 1)
                        .and_then(|n| n.checked_add(bytes));
                    p.stride >= bytes && needed.is_some_and(|n| p.data.len() >= n)
                });
            fits.then(|| planes.iter().map(|p| (&p.data[..], p.stride)).collect())
        }
        _ => None,
    }
}

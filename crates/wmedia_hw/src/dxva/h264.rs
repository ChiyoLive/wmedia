//! H.264 pictures in the terms of DXVA.
//!
//! Direct3D 11 and 12 take the same three structures of `dxva.h`. They have no
//! padding, so they are written field by field.
use super::{DEPTH, Device, Engine, Error, Request, surface::Picture};
use std::{sync::Arc, time::Duration};
use windows::{
    Win32::{
        Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_NV12},
        Media::MediaFoundation::D3D12_VIDEO_DECODE_PROFILE_H264,
    },
    core::GUID,
};
use wmedia_h264::{
    Feature, Kept, PictureOrder, Pps, ScalingMatrices, SliceHeader, SliceKind, Sps, WeightedB,
    decode::{Backend, Outcome, Slice, Start},
};

pub(crate) const PROFILE: GUID = D3D12_VIDEO_DECODE_PROFILE_H264;
pub(crate) const FORMAT: DXGI_FORMAT = DXGI_FORMAT_NV12;

/// Width and height of the whole picture.
pub(crate) fn coded_size(sps: &Sps) -> [u32; 2] {
    [16 * sps.width_mbs, 16 * sps.height_mbs()]
}

/// Whether the device decodes pictures of this size.
///
/// NVIDIA's driver claims all sizes up to 8192x8192 for Direct3D 12. Outside
/// of these limits the whole device is lost when the decoder is created.
pub(crate) fn supports(device: &Device, size: [u32; 2]) -> Result<(), Error> {
    let [width, height] = size;
    if !(48..=4096).contains(&width) || height > 4096 {
        return Err(Error::NoDecoder);
    }
    super::supports(device, PROFILE, FORMAT, size)
}

/// Refuse what the driver does not check in time. NVIDIA's driver answers
/// unknown parameters with the loss of the whole Direct3D 12 device.
pub(crate) fn require(pps: &Pps) -> Result<(), wmedia_h264::Error> {
    if pps.redundant_pictures {
        return Err(wmedia_h264::Error::Unsupported(Feature::RedundantPictures));
    }
    Ok(())
}

struct Current {
    header: SliceHeader,
    sps: Arc<Sps>,
    pps: Arc<Pps>,
    fields: [i32; 2],
    references: Vec<Kept<Arc<Picture>>>,
}

/// What a set of textures suits.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Shape {
    size: [u32; 2],
    // Pictures that wait for display or are references.
    buffered: usize,
}

impl Shape {
    fn new(sps: &Sps) -> Self {
        let references = usize::from(sps.reference_frames);
        Self {
            size: coded_size(sps),
            buffered: sps.buffered_frames().max(references).max(1),
        }
    }
}

pub(crate) struct Hardware {
    engine: Engine,
    // Pictures that the application may hold.
    frames: usize,
    shape: Option<Shape>,
    current: Option<Current>,
    // Slices of the current picture, as DXVA_Slice_H264_Short.
    slices: Vec<u8>,
    bitstream: Vec<u8>,
    intra: bool,
    complete: bool,
    missing: bool,
    unknown: bool,
    used: Vec<u32>,
    // Replaces pictures without any usable slice.
    last: Option<Arc<Picture>>,
}

impl Hardware {
    pub fn new(engine: Engine, frames: usize) -> Self {
        Self {
            engine,
            frames,
            shape: None,
            current: None,
            slices: Vec::new(),
            bitstream: Vec::new(),
            intra: true,
            complete: true,
            missing: false,
            unknown: false,
            used: Vec::new(),
            last: None,
        }
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    fn clear(&mut self) {
        self.current = None;
        self.slices.clear();
        self.bitstream.clear();
        self.used.clear();
        (self.intra, self.complete) = (true, true);
        (self.missing, self.unknown) = (false, false);
    }

    // Repeat the last picture.
    fn repeat(&mut self) -> Result<Picture, Error> {
        let mut picture = match &self.last {
            Some(last) => last.again(),
            None => self.engine.empty()?,
        };
        picture.lost = true;
        Ok(picture)
    }

    fn decode(&mut self, current: &Current) -> Result<Picture, Error> {
        let references = &current.references;
        let taken = |entry: &u8| references.iter().any(|r| r.picture.entry == *entry);
        let target = self.engine.target(taken)?;
        let parameters = parameters(current, target.entry, self.intra);
        let matrices = ScalingMatrices::new(&current.sps, &current.pps);
        let mut lists = matrices.four.concat();
        lists.extend(matrices.eight.concat());
        // The end is padded with zeros, which count as part of the last slice.
        let padding = self.bitstream.len().next_multiple_of(128) - self.bitstream.len();
        self.bitstream.resize(self.bitstream.len() + padding, 0);
        let at = self.slices.len() - SLICE_BYTES + 4;
        let mut size = [0; 4];
        size.copy_from_slice(&self.slices[at..at + 4]);
        let size = u32::from_le_bytes(size) + padding as u32;
        self.slices[at..at + 4].copy_from_slice(&size.to_le_bytes());
        let references: Vec<_> = references
            .iter()
            .map(|r| (r.picture.entry, &*r.picture))
            .collect();
        let mut picture = self.engine.decode(
            target,
            &Request {
                references: &references,
                parameters: &parameters,
                matrices: &lists,
                slices: &self.slices,
                bitstream: &self.bitstream,
            },
        )?;
        picture.lost = !self.complete;
        picture.missing = self.missing;
        picture.unknown = self.unknown;
        picture.used = std::mem::take(&mut self.used);
        Ok(picture)
    }
}

impl Backend for Hardware {
    type Picture = Arc<Picture>;
    type Error = Error;

    fn fits(&self, sps: &Sps) -> bool {
        self.shape == Some(Shape::new(sps))
    }

    fn configure(&mut self, sps: &Sps) -> Result<(), Error> {
        self.reset();
        self.shape = None;
        let shape = Shape::new(sps);
        supports(&self.engine.device, shape.size)?;
        // The last decoded picture and those in work or ready for display.
        let slots = shape.buffered + 2 * DEPTH + 1 + self.frames;
        let references = usize::from(sps.reference_frames).max(1);
        self.engine
            .configure(PROFILE, FORMAT, shape.size, references, slots)?;
        self.shape = Some(shape);
        Ok(())
    }

    fn has_room(&self) -> bool {
        self.shape.is_none() || self.engine.pool.has_room()
    }

    fn wait_for_room(&self, limit: Duration) -> bool {
        self.engine.pool.wait(limit)
    }

    fn start(&mut self, start: Start<'_, Arc<Picture>>) -> Result<(), Error> {
        self.clear();
        require(start.pps)?;
        self.current = Some(Current {
            header: start.header.clone(),
            sps: start.sps.clone(),
            pps: start.pps.clone(),
            fields: start.fields,
            references: start.references,
        });
        Ok(())
    }

    fn slice(&mut self, slice: Slice<'_, Arc<Picture>>) -> Result<bool, Error> {
        const START_CODE: [u8; 3] = [0, 0, 1];
        if self.slices.is_empty() {
            self.complete = slice.header.first_mb == 0;
        }
        let first = self.bitstream.len() as u32;
        let size = (START_CODE.len() + slice.unit.len()) as u32;
        self.slices.extend(first.to_le_bytes());
        self.slices.extend(size.to_le_bytes());
        // The buffer has the whole slice.
        self.slices.extend(0u16.to_le_bytes());
        self.bitstream.extend(START_CODE);
        self.bitstream.extend(slice.unit);
        self.intra &= slice.header.kind == SliceKind::I;
        // Streams that leave out numbers on purpose do not use the gaps.
        let kept = match &self.current {
            Some(current) if !slice.sps.frame_num_gaps => &current.references[..],
            _ => &[],
        };
        for reference in slice.lists.iter().flatten() {
            self.unknown |= reference.missing;
            self.missing |= kept.iter().any(|k| k.missing && k.id == reference.id);
            if !self.used.contains(&reference.id) {
                self.used.push(reference.id);
            }
        }
        Ok(true)
    }

    fn submit(&mut self) -> Result<Arc<Picture>, Error> {
        let picture = match self.current.take() {
            Some(current) if !self.slices.is_empty() => self.decode(&current),
            _ => self.repeat(),
        };
        self.clear();
        let picture = Arc::new(picture?);
        self.last = Some(picture.clone());
        Ok(picture)
    }

    fn reset(&mut self) {
        self.clear();
        self.last = None;
    }

    fn is_complete(&self, picture: &Arc<Picture>) -> bool {
        picture.is_complete()
    }

    fn wait(&self, picture: &Arc<Picture>, limit: Duration) -> bool {
        picture.fence.wait(picture.value, limit)
    }

    fn outcome(&self, picture: &Arc<Picture>) -> Outcome {
        Outcome {
            lost: picture.failed(),
            missing: picture.missing,
            unknown: picture.unknown,
            used: picture.used.clone(),
        }
    }
}

/// Size of DXVA_Slice_H264_Short.
const SLICE_BYTES: usize = 10;

/// Little-endian fields without padding.
#[derive(Default)]
struct Fields(Vec<u8>);

impl Fields {
    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }
    fn i8(&mut self, value: i8) {
        self.0.push(value as u8);
    }
    fn u16(&mut self, value: u16) {
        self.0.extend(value.to_le_bytes());
    }
    fn u32(&mut self, value: u32) {
        self.0.extend(value.to_le_bytes());
    }
    fn i32(&mut self, value: i32) {
        self.0.extend(value.to_le_bytes());
    }
}

/// DXVA_PicParams_H264.
fn parameters(current: &Current, entry: u8, intra: bool) -> Vec<u8> {
    const UNUSED: u8 = 0xff;
    let Current {
        header,
        sps,
        pps,
        fields,
        references,
    } = current;
    let references = &references[..references.len().min(16)];
    // The arrays have 16 entries.
    let entries = || (0..16).map(|i| references.get(i));
    let mut p = Fields::default();
    p.u16(sps.width_mbs as u16 - 1);
    p.u16(sps.height_mbs() as u16 - 1);
    p.u8(entry);
    p.u8(sps.reference_frames);
    let bipred = match pps.weighted_b {
        WeightedB::Off => 0,
        WeightedB::Explicit => 1,
        WeightedB::Implicit => 2,
    };
    let small_blocks = sps.level < 31;
    let bits = [
        (4, 1), // 4:2:0
        (6, header.reference.into()),
        (7, pps.constrained_intra.into()),
        (8, pps.weighted_p.into()),
        (9, bipred),
        (11, 1), // No slice groups.
        (12, sps.frame_only.into()),
        (13, pps.transform_8x8.into()),
        (14, u16::from(!small_blocks)),
        (15, intra.into()),
    ];
    p.u16(bits.iter().fold(0, |all, (at, bit)| all | bit << at));
    p.u8(sps.bit_depth[0] - 8);
    p.u8(sps.bit_depth[1] - 8);
    p.u16(3);
    // StatusReportFeedbackNumber must not be zero.
    p.u32(1);
    for r in entries() {
        p.u8(r.map_or(UNUSED, |r| r.picture.entry | u8::from(r.long_term) << 7));
    }
    fields.iter().for_each(|&order| p.i32(order));
    for r in entries() {
        // A placeholder without a time.
        for order in r.map_or([0; 2], |r| r.fields) {
            p.i32(if order == i32::MIN { 0 } else { order });
        }
    }
    p.i8(pps.switching_qp - 26);
    p.i8(pps.chroma_qp_offset[0]);
    p.i8(pps.chroma_qp_offset[1]);
    // The rest of the structure is there.
    p.u8(1);
    p.i8(pps.qp - 26);
    p.u8(pps.active[0] - 1);
    p.u8(pps.active[1] - 1);
    p.u8(0);
    for r in entries() {
        p.u16(r.map_or(0, |r| r.number as u16));
    }
    let flags = |used: &dyn Fn(&Kept<Arc<Picture>>) -> bool, width: usize| {
        let set = references.iter().enumerate().filter(|(_, r)| used(r));
        set.fold(0u32, |all, (i, _)| all | ((1 << width) - 1) << (width * i))
    };
    p.u32(flags(&|_| true, 2));
    p.u16(flags(&|r| r.missing, 1) as u16);
    p.u16(header.frame_num);
    p.u8(sps.frame_num_bits - 4);
    let (order, bits, fixed) = match &sps.order {
        PictureOrder::Explicit { bits } => (0, bits - 4, false),
        PictureOrder::Pattern { no_corrections, .. } => (1, 0, *no_corrections),
        PictureOrder::Decoding => (2, 0, false),
    };
    p.u8(order);
    p.u8(bits);
    p.u8(fixed.into());
    p.u8(sps.direct_8x8_inference.into());
    p.u8(pps.cabac.into());
    p.u8(pps.bottom_order.into());
    // No slice groups.
    p.u8(0);
    p.u8(0);
    p.u8(pps.deblocking_control.into());
    p.u8(pps.redundant_pictures.into());
    p.u8(0);
    p.u16(0);
    p.0.resize(PARAMETER_BYTES, 0);
    p.0
}

/// Size of DXVA_PicParams_H264.
const PARAMETER_BYTES: usize = 1040;

#[cfg(test)]
mod tests {
    use super::*;

    // Offsets that MSVC computes from dxva.h of the Windows SDK 10.0.26100.
    #[test]
    fn parameters_have_the_layout_of_the_header() {
        let current = Current {
            header: SliceHeader {
                frame_num: 0x1234,
                reference: true,
                ..SliceHeader::default()
            },
            sps: Arc::new(Sps {
                width_mbs: 120,
                height_units: 68,
                reference_frames: 4,
                frame_num_bits: 13,
                level: 40,
                ..Sps::default()
            }),
            pps: Arc::new(Pps {
                weighted_b: WeightedB::Explicit,
                qp: 30,
                switching_qp: 27,
                ..Pps::default()
            }),
            fields: [0x0102_0304, 0x0506_0708],
            references: Vec::new(),
        };
        let p = parameters(&current, 5, true);
        assert_eq!(p.len(), PARAMETER_BYTES);
        assert_eq!(p[..6], [119, 0, 67, 0, 5, 4]);
        let bits = u16::from_le_bytes([p[6], p[7]]);
        assert_eq!(bits & 0x0010, 0x0010, "chroma_format_idc");
        assert_eq!(bits & 0x0600, 0x0200, "weighted_bipred_idc");
        assert_eq!(bits & 0x8000, 0x8000, "IntraPicFlag");
        assert_eq!(p[12], 1, "StatusReportFeedbackNumber");
        assert_eq!(p[16..32], [255; 16], "RefFrameList");
        assert_eq!(p[32..36], [4, 3, 2, 1], "CurrFieldOrderCnt");
        assert_eq!(p[168], 1, "pic_init_qs_minus26");
        assert_eq!(p[171..173], [1, 4], "ContinuationFlag");
        assert_eq!(p[214..217], [0x34, 0x12, 9], "frame_num");
    }
}

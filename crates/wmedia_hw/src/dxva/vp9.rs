//! VP9 pictures in the terms of DXVA.
//!
//! Direct3D 11 and 12 take the same structures of `dxva.h`. They have no
//! padding, so they are written field by field.
use super::{
    DEPTH, Device, Engine, Error, Layout, Request,
    data::{Fields, flags, padded},
    surface::Picture,
};
use std::{sync::Arc, time::Duration};
use windows::{
    Win32::{
        Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010},
        Media::MediaFoundation::{
            D3D12_VIDEO_DECODE_PROFILE_VP9, D3D12_VIDEO_DECODE_PROFILE_VP9_10BIT_PROFILE2,
        },
    },
    core::GUID,
};
use wmedia_core::decode::Outcome;
use wmedia_vp9::{
    Header,
    decode::{Backend, Start},
    valid_reference,
};

/// Reference slots of the format.
const SLOTS: usize = 8;
/// Most pictures in a packet.
const BURST: usize = 8;

/// Bits per sample decide about the decoder and its textures.
fn kind(bit_depth: u8) -> (GUID, DXGI_FORMAT) {
    if bit_depth > 8 {
        (
            D3D12_VIDEO_DECODE_PROFILE_VP9_10BIT_PROFILE2,
            DXGI_FORMAT_P010,
        )
    } else {
        (D3D12_VIDEO_DECODE_PROFILE_VP9, DXGI_FORMAT_NV12)
    }
}

/// Whether the device decodes pictures of this size.
///
/// NVIDIA's driver claims all sizes for Direct3D 12. For Direct3D 11 it tells
/// these limits.
pub(crate) fn supports(device: &Device, bit_depth: u8, size: [u32; 2]) -> Result<(), Error> {
    if !size.iter().all(|side| (128..=8192).contains(side)) {
        return Err(Error::NoDecoder);
    }
    let (profile, format) = kind(bit_depth);
    super::supports(device, profile, format, size)
}

/// Sizes of decoders. One stays for all pictures that fit, because the driver
/// keeps the probabilities in it. The larger one takes 40 MiB more.
const LARGEST: [u32; 2] = [4096, 8192];

fn largest(size: [u32; 2]) -> [u32; 2] {
    let fits = size.iter().all(|&side| side <= LARGEST[0]);
    [LARGEST[usize::from(!fits)]; 2]
}

struct Work {
    parameters: Vec<u8>,
    references: Vec<Arc<Picture>>,
    data: Vec<u8>,
    bytes: u32,
    target: super::Target,
    used: Vec<u32>,
    // The decoder has not got the state that the picture continues.
    lost: bool,
}

/// What a set of textures suits.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Shape {
    size: [u32; 2],
    bit_depth: u8,
}

pub(crate) struct Hardware {
    engine: Engine,
    // Pictures that the application may hold.
    frames: usize,
    shape: Option<Shape>,
    current: Option<Work>,
}

impl Hardware {
    pub fn new(engine: Engine, frames: usize) -> Self {
        Self {
            engine,
            frames,
            shape: None,
            current: None,
        }
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    // The references keep the textures that they have. Returns whether the
    // decoder is a new one.
    fn configure(&mut self, shape: Shape) -> Result<bool, Error> {
        if self.shape == Some(shape) {
            return Ok(false);
        }
        let last = self.shape.take();
        supports(&self.engine.device, shape.bit_depth, shape.size)?;
        let (profile, format) = kind(shape.bit_depth);
        self.engine.configure(Layout {
            profile,
            format,
            size: shape.size,
            references: SLOTS,
            // The references, pictures in work or ready for display, those of
            // the application and room for the next packet.
            slots: SLOTS + 2 * DEPTH + self.frames + BURST,
            largest: Some(largest(shape.size)),
        })?;
        self.shape = Some(shape);
        Ok(last.is_none_or(|last| {
            last.bit_depth != shape.bit_depth || largest(last.size) != largest(shape.size)
        }))
    }
}

impl Backend for Hardware {
    fn start(&mut self, start: Start<'_, Arc<Picture>>) -> Result<(), Error> {
        let header = start.header;
        let new = self.configure(Shape {
            size: header.shape.size,
            bit_depth: header.shape.bit_depth,
        })?;
        let slots = &start.slots;
        let taken = |entry: &u8| slots.iter().flatten().any(|p| p.entry == *entry);
        let target = self.engine.target(taken)?;
        let entries = slots
            .each_ref()
            .map(|slot| slot.as_ref().map(|p| (p.entry, p.size)));
        let references: Vec<_> = slots.iter().flatten().cloned().collect();
        self.current = Some(Work {
            parameters: parameters(header, target.entry, &entries),
            lost: new && !references.is_empty() && !header.resets_state(),
            references,
            data: padded(start.data.to_vec()),
            bytes: start.data.len() as u32,
            target,
            used: start.used,
        });
        Ok(())
    }
}

impl wmedia_core::decode::Backend for Hardware {
    type Picture = Arc<Picture>;
    type Error = Error;

    fn room(&self) -> usize {
        match self.shape {
            Some(_) => self.engine.pool.room(),
            None => usize::MAX,
        }
    }

    fn wait_for_room(&self, pictures: usize, limit: Duration) -> bool {
        self.engine.pool.wait(pictures, limit)
    }

    fn submit(&mut self) -> Result<Arc<Picture>, Error> {
        let work = self.current.take().ok_or(Error::InvalidConfiguration)?;
        let references: Vec<_> = work.references.iter().map(|r| (r.entry, &**r)).collect();
        // DXVA_Slice_VPx_Short, with the whole picture as one slice.
        let mut control = Fields::default();
        control.u32(0);
        control.u32(work.bytes);
        control.u16(0);
        let mut picture = self.engine.decode(
            work.target,
            &Request {
                references: &references,
                parameters: &work.parameters,
                matrices: &[],
                slices: &control.0,
                bitstream: &work.data,
                grain: false,
                copies: false,
            },
        )?;
        picture.used = work.used;
        picture.lost |= work.lost;
        Ok(Arc::new(picture))
    }

    fn reset(&mut self) {
        self.current = None;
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
            missing: false,
            unknown: false,
            used: picture.used.clone(),
        }
    }
}

/// Size of DXVA_PicParams_VP9.
const PARAMETER_BYTES: usize = 208;

/// An entry for the driver and the size of its picture.
type Entry = Option<(u8, [u32; 2])>;

/// The reference slots in the order for the driver.
///
/// DXVA lets the application choose the order. NVIDIA's driver takes the sizes
/// of the three references from the first three places, so they come first.
/// Pictures of one size need no order.
fn reference_map(header: &Header, entries: &[Entry; SLOTS]) -> [Entry; SLOTS] {
    let mut sizes = entries.iter().flatten().map(|(_, size)| size);
    let first = sizes.next();
    if header.is_intra() || sizes.all(|size| Some(size) == first) {
        return *entries;
    }
    let mut map: Vec<Entry> = header
        .references
        .map(|slot| entries[usize::from(slot)])
        .into();
    for entry in entries {
        if !map.contains(entry) {
            map.push(*entry);
        }
    }
    // Two references can be the same picture, so there may be one too many.
    map.resize(SLOTS, None);
    std::array::from_fn(|place| map[place])
}

/// DXVA_PicParams_VP9. The entries are those of the reference slots, with the
/// sizes of their pictures.
fn parameters(header: &Header, entry: u8, entries: &[Entry; SLOTS]) -> Vec<u8> {
    const UNUSED: u8 = 0xff;
    let shape = &header.shape;
    let intra = header.is_intra();
    let mut p = Fields::default();
    p.u8(entry);
    p.u8(header.profile);
    p.u16(
        flags([
            !header.key,
            header.show,
            header.error_resilient,
            shape.subsampling[0],
            shape.subsampling[1],
            false,
            header.refresh_context,
            header.parallel,
            header.intra_only,
        ]) as u16
            | u16::from(header.context) << 9
            | u16::from(header.reset_context) << 11
            | u16::from(header.high_precision) << 13,
    );
    p.u32(shape.size[0]);
    p.u32(shape.size[1]);
    p.u8(shape.bit_depth - 8);
    p.u8(shape.bit_depth - 8);
    p.u8(header.filter as u8);
    p.u8(0);
    let map = reference_map(header, entries);
    for entry in map {
        p.u8(entry.map_or(UNUSED, |(entry, _)| entry));
    }
    for side in 0..2 {
        for entry in map {
            p.u32(entry.map_or(0, |(_, size)| size[side]));
        }
    }
    let reference = |slot: u8| entries[usize::from(slot)].filter(|_| !intra);
    let usable = |&(_, size): &(u8, [u32; 2])| valid_reference(shape.size, size);
    // No block uses a reference that is too large or too small.
    let any = header
        .references
        .iter()
        .find_map(|&s| reference(s).filter(usable));
    for &slot in &header.references {
        let entry = reference(slot).filter(usable).or(any);
        p.u8(entry.map_or(UNUSED, |(entry, _)| entry));
    }
    p.u8(0);
    for bias in header.sign_bias {
        p.u8(bias.into());
    }
    let filter = &header.loop_filter;
    p.u8(filter.level);
    p.u8(filter.sharpness);
    p.u8(flags([filter.deltas, filter.update, header.previous_motion]) as u8);
    for delta in filter.references.into_iter().chain(filter.modes) {
        p.i8(delta);
    }
    p.u16(header.quantizer.base.into());
    p.i8(header.quantizer.luma_dc);
    p.i8(header.quantizer.chroma_dc);
    p.i8(header.quantizer.chroma_ac);
    let segments = &header.segmentation;
    p.u8(flags([
        segments.enabled,
        segments.update_map,
        segments.temporal,
        segments.absolute,
    ]) as u8);
    for value in segments.tree.into_iter().chain(segments.prediction) {
        p.u8(value);
    }
    for value in segments.features.iter().flatten() {
        p.u16(value.unwrap_or(0) as u16);
    }
    for features in segments.features {
        p.u8(flags(features.map(|value| value.is_some())) as u8);
    }
    p.u8(header.tiles[0]);
    p.u8(header.tiles[1]);
    p.u16(header.bytes);
    p.u16(header.compressed_bytes);
    p.u16(0);
    p.u32(0);
    // StatusReportFeedbackNumber must not be zero.
    p.u32(1);
    debug_assert_eq!(p.0.len(), PARAMETER_BYTES);
    p.0
}

#[cfg(all(
    test,
    feature = "h264_dxva",
    feature = "h265_dxva",
    feature = "vp9_dxva",
    feature = "av1_dxva",
    feature = "h264_nvenc"
))]
mod tests {
    use super::*;
    use crate::dxva::tests::open::VP9_TEN_BIT;
    use wmedia_vp9::{Frame, Headers};

    // Offsets that MSVC computes from dxva.h of the Windows SDK 10.0.26100.
    #[test]
    fn parameters_have_the_layout_of_the_header() {
        let mut headers = Headers::default();
        let mut last = None;
        for picture in &VP9_TEN_BIT[..2] {
            if let Ok(Frame::Coded(header)) = headers.read(picture) {
                last = Some(header);
            }
        }
        let mut header = last.unwrap();
        header.references = [4, 2, 4];
        header.sign_bias = [false, false, true];
        header.context = 3;
        header.reset_context = 0;
        header.loop_filter.level = 40;
        header.loop_filter.modes = [-5, 6];
        header.quantizer.base = 200;
        header.quantizer.chroma_ac = -3;
        header.segmentation.enabled = true;
        header.segmentation.tree = [9; 7];
        header.segmentation.features[7][0] = Some(-2);
        header.tiles = [2, 1];
        header.compressed_bytes = 0x0102;
        let mut entries = [Some((1, [160, 128])); SLOTS];
        entries[4] = Some((6, [320, 256]));
        entries[7] = None;
        let p = parameters(&header, 5, &entries);
        assert_eq!(p.len(), PARAMETER_BYTES);
        assert_eq!(p[..2], [5, 2], "CurrPic, profile");
        assert_eq!(p[3] & 6, 6, "frame_context_idx");
        assert_eq!(p[4..12], [160, 0, 0, 0, 128, 0, 0, 0], "width, height");
        assert_eq!(p[12..14], [2, 2], "bit_depth_minus8");
        // The references come first.
        assert_eq!(p[16..19], [6, 1, 6], "ref_frame_map");
        assert_eq!(p[23], 255, "ref_frame_map");
        assert_eq!(p[24..26], [64, 1], "ref_frame_coded_width");
        assert_eq!(p[56..58], [0, 1], "ref_frame_coded_height");
        assert_eq!(p[88..91], [6, 1, 6], "frame_refs");
        assert_eq!(p[91..95], [0, 0, 0, 1], "ref_frame_sign_bias");
        assert_eq!(p[95], 40, "filter_level");
        assert_eq!(p[102..104], [251, 6], "mode_deltas");
        assert_eq!(p[104..109], [200, 0, 0, 0, 253], "base_qindex");
        assert_eq!(p[109] & 1, 1, "segmentation");
        assert_eq!(p[110..117], [9; 7], "tree_probs");
        assert_eq!(p[176..178], [254, 255], "feature_data");
        assert_eq!(p[191], 1, "feature_mask");
        assert_eq!(p[192..194], [2, 1], "log2_tile_columns");
        assert_eq!(p[196..198], [2, 1], "first_partition_size");
        assert_eq!(p[204], 1, "StatusReportFeedbackNumber");
    }
}

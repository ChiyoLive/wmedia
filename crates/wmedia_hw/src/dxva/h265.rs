//! H.265 pictures in the terms of DXVA.
//!
//! Direct3D 11 and 12 take the same three structures of `dxva.h`. They have no
//! padding, so they are written field by field.
use super::{
    DEPTH, Device, Engine, Error, Layout, Request,
    data::{Fields, Slices, flags},
    surface::Picture,
};
use std::{sync::Arc, time::Duration};
use windows::{
    Win32::{
        Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010},
        Media::MediaFoundation::{
            D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN, D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN10,
        },
    },
    core::GUID,
};
use wmedia_core::decode::{Backend as _, Outcome};
use wmedia_h265::{
    Current, Kept, Pps, ScalingLists, SliceKind, Sps,
    decode::{Backend, Slice, Start},
    nal,
};

/// Bits per sample decide about the decoder and its textures.
fn kind(bit_depth: u8) -> (GUID, DXGI_FORMAT) {
    if bit_depth > 8 {
        (D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN10, DXGI_FORMAT_P010)
    } else {
        (D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN, DXGI_FORMAT_NV12)
    }
}

/// Whether the device decodes pictures of this size.
///
/// NVIDIA's driver claims smaller and larger sizes for Direct3D 12, but then
/// the whole device is lost when the decoder is created. For Direct3D 11 it
/// tells these limits.
pub(crate) fn supports(device: &Device, bit_depth: u8, size: [u32; 2]) -> Result<(), Error> {
    if !size.iter().all(|side| (144..=8192).contains(side)) {
        return Err(Error::NoDecoder);
    }
    let (profile, format) = kind(bit_depth);
    super::supports(device, profile, format, size)
}

/// Whether the device decodes a stream with this parameter set.
pub(crate) fn check(device: &Device, sps: &Sps) -> Result<(), Error> {
    supports(device, sps.bit_depth[0], [sps.width, sps.height])
}

struct Work {
    nal: nal::Header,
    // Of the reference set in the slice headers.
    short_term_bits: u16,
    short_term_base: u8,
    sps: Arc<Sps>,
    pps: Arc<Pps>,
    order: i32,
    references: Current<Arc<Picture>>,
}

/// What a set of textures suits.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Shape {
    size: [u32; 2],
    bit_depth: u8,
    // Pictures that wait for display or are references, with the current one.
    buffered: usize,
}

impl Shape {
    fn new(sps: &Sps) -> Self {
        Self {
            size: [sps.width, sps.height],
            bit_depth: sps.bit_depth[0],
            buffered: sps.buffering.pictures.into(),
        }
    }
}

pub(crate) struct Hardware {
    engine: Engine,
    // Pictures that the application may hold.
    frames: usize,
    shape: Option<Shape>,
    current: Option<Work>,
    slices: Slices,
    intra: bool,
    missing: bool,
    used: Vec<u32>,
    // Replaces pictures that are not there.
    last: Option<Arc<Picture>>,
}

impl Hardware {
    pub fn new(engine: Engine, frames: usize) -> Self {
        Self {
            engine,
            frames,
            shape: None,
            current: None,
            slices: Slices::default(),
            intra: true,
            missing: false,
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
        self.used.clear();
        (self.intra, self.missing) = (true, false);
    }

    // Stands in for a picture that is not there.
    fn substitute(&mut self) -> Result<Arc<Picture>, Error> {
        if let Some(last) = &self.last {
            return Ok(last.clone());
        }
        let picture = Arc::new(self.engine.empty()?);
        self.last = Some(picture.clone());
        Ok(picture)
    }

    fn decode(&mut self, work: &Work) -> Result<Picture, Error> {
        let mut references = Vec::with_capacity(work.references.pictures.len());
        for kept in &work.references.pictures {
            references.push(match &kept.picture {
                Some(picture) => picture.clone(),
                None => self.substitute()?,
            });
        }
        let taken = |entry: &u8| references.iter().any(|r| r.entry == *entry);
        let target = self.engine.target(taken)?;
        let entries: Vec<_> = references.iter().map(|r| r.entry).collect();
        let parameters = parameters(work, &entries, target.entry, self.intra);
        let matrices = matrices(work);
        self.slices.pad();
        let references: Vec<_> = references.iter().map(|r| (r.entry, &**r)).collect();
        let mut picture = self.engine.decode(
            target,
            &Request {
                references: &references,
                parameters: &parameters,
                matrices: &matrices,
                slices: &self.slices.control,
                bitstream: &self.slices.bitstream,
                grain: false,
                copies: false,
            },
        )?;
        picture.missing = self.missing;
        picture.used = std::mem::take(&mut self.used);
        Ok(picture)
    }
}

impl Backend for Hardware {
    fn fits(&self, sps: &Sps) -> bool {
        self.shape == Some(Shape::new(sps))
    }

    fn configure(&mut self, sps: &Sps) -> Result<(), Error> {
        self.reset();
        self.shape = None;
        let shape = Shape::new(sps);
        check(&self.engine.device, sps)?;
        // The last decoded picture and those in work or ready for display.
        let slots = shape.buffered + 2 * DEPTH + 1 + self.frames;
        let references = (shape.buffered - 1).max(1);
        let (profile, format) = kind(shape.bit_depth);
        self.engine.configure(Layout {
            profile,
            format,
            size: shape.size,
            references,
            slots,
            largest: None,
        })?;
        self.shape = Some(shape);
        Ok(())
    }

    fn start(&mut self, start: Start<'_, Arc<Picture>>) -> Result<(), Error> {
        self.clear();
        self.current = Some(Work {
            nal: start.nal,
            short_term_bits: start.header.short_term_bits,
            short_term_base: start.header.short_term_base,
            sps: start.sps.clone(),
            pps: start.pps.clone(),
            order: start.order,
            references: start.references,
        });
        Ok(())
    }

    fn slice(&mut self, slice: Slice<'_>) -> Result<bool, Error> {
        self.slices.push(slice.unit);
        self.intra &= slice.header.kind == SliceKind::I;
        let Some(work) = &self.current else {
            return Ok(false);
        };
        for &at in slice.lists.iter().flatten() {
            let kept = &work.references.pictures[usize::from(at)];
            self.missing |= kept.picture.is_none();
            if !self.used.contains(&kept.id) {
                self.used.push(kept.id);
            }
        }
        Ok(true)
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
        let picture = match self.current.take() {
            Some(work) if !self.slices.is_empty() => self.decode(&work),
            // Repeat the last picture.
            _ => self.substitute().map(|last| Picture {
                lost: true,
                ..last.again()
            }),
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

/// DXVA_Qmatrix_HEVC, or nothing if all factors are the same.
fn matrices(work: &Work) -> Vec<u8> {
    let Some(lists) = &work.sps.scaling else {
        return Vec::new();
    };
    let ScalingLists {
        four,
        eight,
        sixteen,
        thirty_two,
        sixteen_dc,
        thirty_two_dc,
    } = work.pps.scaling.as_ref().unwrap_or(lists);
    let mut all = four.concat();
    for lists in [&eight[..], sixteen, thirty_two] {
        all.extend(lists.concat());
    }
    all.extend(sixteen_dc);
    all.extend(thirty_two_dc);
    all
}

/// Size of DXVA_PicParams_HEVC.
const PARAMETER_BYTES: usize = 232;

/// DXVA_PicParams_HEVC.
fn parameters(work: &Work, entries: &[u8], entry: u8, intra: bool) -> Vec<u8> {
    const UNUSED: u8 = 0xff;
    let Work {
        nal,
        sps,
        pps,
        references,
        ..
    } = work;
    let [least, most] = sps.coding_block;
    let mut p = Fields::default();
    p.u16((sps.width >> least) as u16);
    p.u16((sps.height >> least) as u16);
    p.u16(
        u16::from(sps.chroma_format)
            | u16::from(sps.separate_planes) << 2
            | u16::from(sps.bit_depth[0] - 8) << 3
            | u16::from(sps.bit_depth[1] - 8) << 6
            | u16::from(sps.order_bits - 4) << 9,
    );
    p.u8(entry);
    p.u8(sps.buffering.pictures - 1);
    p.u8(least - 3);
    p.u8(most - least);
    p.u8(sps.transform_block[0] - 2);
    p.u8(sps.transform_block[1] - sps.transform_block[0]);
    p.u8(sps.transform_depth[0]);
    p.u8(sps.transform_depth[1]);
    p.u8(sps.reference_sets.len() as u8);
    p.u8(sps.long_term.as_ref().map_or(0, Vec::len) as u8);
    p.u8(pps.active[0] - 1);
    p.u8(pps.active[1] - 1);
    p.i8(pps.qp - 26);
    p.u8(work.short_term_base);
    p.u16(work.short_term_bits);
    p.u16(0);
    let mut tools = flags([
        sps.scaling.is_some(),
        sps.asymmetric_partitions,
        sps.adaptive_offset,
        sps.pcm.is_some(),
    ]);
    if let Some(pcm) = &sps.pcm {
        tools |= u32::from(pcm.bit_depth[0] - 1) << 4
            | u32::from(pcm.bit_depth[1] - 1) << 8
            | u32::from(pcm.block[0] - 3) << 12
            | u32::from(pcm.block[1] - pcm.block[0]) << 14
            | u32::from(pcm.unfiltered) << 16;
    }
    tools |= flags([
        sps.long_term.is_some(),
        sps.temporal_motion,
        sps.strong_smoothing,
        pps.dependent_slices,
        pps.output_flag,
    ]) << 17;
    tools |= u32::from(pps.extra_header_bits) << 22;
    tools |= flags([pps.sign_hiding, pps.cabac_init]) << 25;
    p.u32(tools);
    let tiles = pps.tiles.as_ref();
    p.u32(flags([
        pps.constrained_intra,
        pps.transform_skip,
        pps.qp_depth.is_some(),
        pps.slice_chroma_qp,
        pps.weighted_p,
        pps.weighted_b,
        pps.lossless_blocks,
        tiles.is_some(),
        pps.wavefronts,
        tiles.is_none_or(|tiles| tiles.sizes.is_none()),
        tiles.is_none_or(|tiles| tiles.filter_edges),
        pps.filter_slice_edges,
        pps.deblocking_override,
        pps.deblocking_off,
        pps.list_changes,
        pps.header_extension,
        nal.is_random_access(),
        nal.is_idr(),
        intra,
    ]));
    p.i8(pps.chroma_qp_offset[0]);
    p.i8(pps.chroma_qp_offset[1]);
    p.u8(tiles.map_or(0, |tiles| tiles.columns - 1));
    p.u8(tiles.map_or(0, |tiles| tiles.rows - 1));
    let sizes = tiles.and_then(|tiles| tiles.sizes.as_ref());
    for (side, room) in [19, 21].into_iter().enumerate() {
        for i in 0..room {
            let size = sizes.and_then(|sizes| sizes[side].get(i));
            p.u16(size.map_or(0, |size| size - 1));
        }
    }
    p.u8(pps.qp_depth.unwrap_or(0));
    p.i8(pps.deblocking_offsets[0]);
    p.i8(pps.deblocking_offsets[1]);
    p.u8(pps.merge_level - 2);
    p.i32(work.order);
    // The lists have 15 entries.
    let kept = |i: usize| Some((references.pictures.get(i)?, entries.get(i)?));
    for i in 0..15 {
        p.u8(kept(i).map_or(UNUSED, |(r, entry)| entry | u8::from(r.long_term) << 7));
    }
    p.u8(0);
    for i in 0..15 {
        p.i32(kept(i).map_or(0, |(r, _): (&Kept<_>, _)| r.order));
    }
    for list in [&references.before, &references.after, &references.long_term] {
        for i in 0..8 {
            p.u8(list.get(i).copied().unwrap_or(UNUSED));
        }
    }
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
    use crate::dxva::tests::h265::SHAPES;
    use wmedia_h265::{ParameterStore, Tiles};

    fn at<const N: usize>(p: &[u8], offset: usize) -> [u8; N] {
        p[offset..offset + N].try_into().unwrap()
    }

    // Offsets and masks that MSVC computes from dxva.h of the Windows SDK
    // 10.0.26100.
    #[test]
    fn parameters_have_the_layout_of_the_header() {
        let mut sets = ParameterStore::default();
        for unit in nal::annex_b_units(&SHAPES[1].parameter_sets()) {
            sets.insert(unit).unwrap();
        }
        let (sps, pps) = sets.get(0).unwrap();
        let mut pps = Pps::clone(pps);
        pps.qp = 30;
        pps.extra_header_bits = 7;
        pps.cabac_init = true;
        pps.chroma_qp_offset = [-3, 4];
        pps.qp_depth = Some(2);
        pps.deblocking_offsets = [5, -6];
        pps.merge_level = 4;
        pps.tiles = Some(Tiles {
            columns: 3,
            rows: 2,
            sizes: Some([vec![7, 8], vec![9]]),
            filter_edges: false,
        });
        let kept = |order, long_term| Kept {
            picture: None,
            id: 0,
            order,
            long_term,
        };
        let work = Work {
            nal: nal::Header {
                kind: 19,
                layer: 0,
                temporal: 0,
            },
            short_term_bits: 0x1234,
            short_term_base: 9,
            sps: sps.clone(),
            pps: Arc::new(pps),
            order: 0x0102_0304,
            references: Current {
                pictures: vec![kept(-2, false), kept(5, true)],
                before: vec![0],
                after: Vec::new(),
                long_term: vec![1],
            },
        };
        let p = parameters(&work, &[3, 6], 5, true);
        assert_eq!(p.len(), PARAMETER_BYTES);
        assert_eq!(p[..4], [11, 0, 10, 0], "size in blocks");
        let bits = u16::from_le_bytes(at(&p, 4));
        assert_eq!(bits & 0x0038, 2 << 3, "bit_depth_luma_minus8");
        assert_eq!(bits & 0x1e00, 4 << 9, "log2_max_pic_order_cnt_lsb_minus4");
        assert_eq!(p[6..8], [5, 3], "CurrPic, sps_max_dec_pic_buffering");
        assert_eq!(p[18..22], [4, 9, 0x34, 0x12], "init_qp_minus26, slice");
        let tools = u32::from_le_bytes(at(&p, 24));
        // Raw blocks without filters, extra bits and cabac_init_present_flag.
        assert_eq!(tools & 0x05c3_0008, 0x05c1_0008);
        let flags = u32::from_le_bytes(at(&p, 28));
        // Tiles of different sizes, no deblocking, IDR and intra picture.
        assert_eq!(flags & 0x0007_2280, 0x0007_2080);
        assert_eq!(p[32..36], [253, 4, 2, 1], "chroma QP, tiles");
        assert_eq!(p[36..42], [6, 0, 7, 0, 0, 0], "column_width_minus1");
        assert_eq!(p[74..78], [8, 0, 0, 0], "row_height_minus1");
        assert_eq!(p[116..120], [2, 5, 250, 2], "diff_cu_qp_delta_depth");
        assert_eq!(p[120..124], [4, 3, 2, 1], "CurrPicOrderCntVal");
        assert_eq!(p[124..127], [3, 0x86, 255], "RefPicList");
        assert_eq!(at(&p, 140), (-2i32).to_le_bytes(), "PicOrderCntValList");
        assert_eq!(at(&p, 144), 5i32.to_le_bytes(), "PicOrderCntValList");
        assert_eq!(p[200..202], [0, 255], "RefPicSetStCurrBefore");
        assert_eq!(p[208], 255, "RefPicSetStCurrAfter");
        assert_eq!(p[216..218], [1, 255], "RefPicSetLtCurr");
        assert_eq!(p[228], 1, "StatusReportFeedbackNumber");
    }
}

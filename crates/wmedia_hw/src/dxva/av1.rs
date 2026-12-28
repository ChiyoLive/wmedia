//! AV1 pictures in the terms of DXVA.
//!
//! Direct3D 11 and 12 take the same structures of `dxva.h`. They have no
//! padding, so they are written field by field.
use super::{
    DEPTH, Device, Engine, Error, Layout, Request,
    data::{Fields, flags, padded},
    surface::Picture,
};
use std::{sync::Arc, time::Duration};
use windows::Win32::{
    Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010},
    Media::MediaFoundation::D3D12_VIDEO_DECODE_PROFILE_AV1_PROFILE0,
};
use wmedia_av1::{
    Grain, Header, Sequence,
    decode::{Backend, MOST_FRAMES, Start},
};
use wmedia_core::decode::Outcome;

/// Reference slots of the format.
const SLOTS: usize = 8;
/// An entry without a picture.
const UNUSED: u8 = 0xff;

fn format(bit_depth: u8) -> DXGI_FORMAT {
    if bit_depth > 8 {
        DXGI_FORMAT_P010
    } else {
        DXGI_FORMAT_NV12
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
    let profile = D3D12_VIDEO_DECODE_PROFILE_AV1_PROFILE0;
    super::supports(device, profile, format(bit_depth), size)
}

/// Whether the device decodes the stream.
pub(crate) fn check(device: &Device, sequence: &Sequence) -> Result<(), Error> {
    sequence.require_basic()?;
    supports(device, sequence.shape.bit_depth, sequence.largest)
}

struct Work {
    parameters: Vec<u8>,
    references: Vec<Arc<Picture>>,
    tiles: Vec<u8>,
    data: Vec<u8>,
    grain: bool,
    copies: bool,
    target: super::Target,
    used: Vec<u32>,
}

/// What a set of textures suits.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Shape {
    size: [u32; 2],
    largest: [u32; 2],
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

    // The references keep the textures that they have.
    fn configure(&mut self, shape: Shape) -> Result<(), Error> {
        if self.shape == Some(shape) {
            return Ok(());
        }
        self.shape = None;
        for size in [shape.size, shape.largest] {
            supports(&self.engine.device, shape.bit_depth, size)?;
        }
        self.engine.configure(Layout {
            profile: D3D12_VIDEO_DECODE_PROFILE_AV1_PROFILE0,
            format: format(shape.bit_depth),
            size: shape.size,
            references: SLOTS,
            // The references, pictures in work or ready for display, those of
            // the application and room for the next packet.
            slots: SLOTS + 2 * DEPTH + self.frames + MOST_FRAMES,
            largest: Some(shape.largest),
        })?;
        self.shape = Some(shape);
        Ok(())
    }
}

impl Backend for Hardware {
    fn start(&mut self, start: Start<'_, Arc<Picture>>) -> Result<(), Error> {
        let (sequence, header) = (start.sequence, start.header);
        self.configure(Shape {
            size: header.size,
            largest: sequence.largest.map(|side| side.next_multiple_of(16)),
            bit_depth: sequence.shape.bit_depth,
        })?;
        let slots = &start.slots;
        let taken = |entry: &u8| slots.iter().flatten().any(|p| p.entry == *entry);
        let target = self.engine.target(taken)?;
        let entries = slots
            .each_ref()
            .map(|slot| slot.as_ref().map(|p| (p.entry, p.size)));
        let mut tiles = Fields::default();
        let mut data = Vec::new();
        for (at, tile) in start.tiles.iter().enumerate() {
            let columns = header.tiles.widths.len();
            // DXVA_Tile_AV1.
            tiles.u32(data.len() as u32);
            tiles.u32(tile.len() as u32);
            tiles.u16((at / columns) as u16);
            tiles.u16((at % columns) as u16);
            tiles.u16(0);
            tiles.u8(UNUSED);
            tiles.u8(0);
            data.extend(*tile);
        }
        self.current = Some(Work {
            parameters: parameters(sequence, header, target.entry, &entries),
            references: slots.iter().flatten().cloned().collect(),
            tiles: tiles.0,
            data: padded(data),
            grain: header.grain.is_some(),
            copies: header.allow_intrabc,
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
        let mut picture = self.engine.decode(
            work.target,
            &Request {
                references: &references,
                parameters: &work.parameters,
                matrices: &[],
                slices: &work.tiles,
                bitstream: &work.data,
                grain: work.grain,
                copies: work.copies,
            },
        )?;
        picture.used = work.used;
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

/// Size of DXVA_PicParams_AV1.
const PARAMETER_BYTES: usize = 912;

/// DXVA_PicParams_AV1. The entries are those of the reference slots, with the
/// sizes of their pictures.
fn parameters(
    sequence: &Sequence,
    header: &Header,
    entry: u8,
    entries: &[Option<(u8, [u32; 2])>; SLOTS],
) -> Vec<u8> {
    let mut p = Fields::default();
    for side in header.size.into_iter().chain(sequence.largest) {
        p.u32(side);
    }
    p.u8(entry);
    p.u8(header.superres);
    p.u8(sequence.shape.bit_depth);
    p.u8(sequence.profile);
    let tiles = &header.tiles;
    p.u8(tiles.widths.len() as u8);
    p.u8(tiles.heights.len() as u8);
    p.u16(tiles.context);
    for sizes in [&tiles.widths, &tiles.heights] {
        for at in 0..64 {
            p.u16(sizes.get(at).copied().unwrap_or(0));
        }
    }
    p.u32(tools(sequence, header));
    let shape = &sequence.shape;
    p.u8(header.kind as u8
        | (flags([
            header.show,
            header.showable,
            shape.subsampling[0],
            shape.subsampling[1],
            shape.monochrome,
        ]) as u8)
            << 2);
    p.u8(header.primary);
    p.u8(header.order_hint);
    p.u8(sequence.order_hint_bits);
    for (&slot, motion) in header.references.iter().zip(&header.motion) {
        // DXVA_PicEntry_AV1.
        let reference = entries[usize::from(slot)].filter(|_| !header.is_intra());
        for side in reference.map_or([0; 2], |(_, size)| size) {
            p.u32(side);
        }
        for value in motion.matrix {
            p.i32(value);
        }
        p.u8(u8::from(!motion.is_valid()) | motion.kind << 1);
        p.u8(reference.map_or(UNUSED, |_| slot));
        p.u16(0);
    }
    for entry in entries {
        p.u8(entry.map_or(UNUSED, |(entry, _)| entry));
    }
    filters(&mut p, header);
    let segments = &header.segmentation;
    p.u8(flags([
        segments.enabled,
        segments.update_map,
        segments.update_features,
        segments.temporal,
    ]) as u8);
    p.u8(0);
    p.u16(0);
    for features in segments.features {
        p.u8(flags(features.map(|value| value.is_some())) as u8);
    }
    for value in segments.features.iter().flatten() {
        p.u16(value.unwrap_or(0) as u16);
    }
    let identity = sequence.color.matrix == 0;
    grain(&mut p, header.grain.as_ref(), identity);
    p.u32(0);
    // StatusReportFeedbackNumber. With another number, NVIDIA's driver for
    // Direct3D 11 keeps a report of each picture for a query that never comes.
    // It has room for 24 of them and then ends the process.
    p.u32(0);
    debug_assert_eq!(p.0.len(), PARAMETER_BYTES);
    p.0
}

/// The bit field `coding`.
fn tools(sequence: &Sequence, header: &Header) -> u32 {
    let first = flags([
        sequence.use_128x128_superblock,
        sequence.enable_intra_edge_filter,
        sequence.enable_interintra_compound,
        sequence.enable_masked_compound,
        header.allow_warped_motion,
        sequence.enable_dual_filter,
        sequence.enable_jnt_comp,
        header.allow_screen_content_tools,
        header.force_integer_mv,
        sequence.enable_cdef,
        sequence.enable_restoration,
        sequence.film_grain_params_present,
        header.allow_intrabc,
        header.allow_high_precision_mv,
        header.is_motion_mode_switchable,
        sequence.enable_filter_intra,
        header.disable_frame_end_update_cdf,
        header.disable_cdf_update,
        header.reference_select,
        header.skip_mode_present,
        header.reduced_tx_set,
        header.superres > 8,
    ]);
    let last = flags([
        header.use_ref_frame_mvs,
        sequence.enable_ref_frame_mvs,
        // The picture is a new one, and not shown again.
        true,
    ]);
    first | u32::from(header.transforms) << 22 | last << 24
}

/// From `loop_filter` to `interp_filter`.
fn filters(p: &mut Fields, header: &Header) {
    let filter = &header.loop_filter;
    for level in filter.levels {
        p.u8(level);
    }
    p.u8(filter.sharpness);
    p.u8(flags([
        filter.deltas,
        filter.update,
        filter.block_levels,
        filter.block_step.is_some(),
    ]) as u8);
    for delta in filter.references.into_iter().chain(filter.modes) {
        p.i8(delta);
    }
    p.u8(filter.block_step.unwrap_or(0));
    for plane in header.restoration {
        p.u8(plane.kind);
    }
    for plane in header.restoration {
        p.u16(plane.unit.into());
    }
    p.u16(0);
    let quantizer = &header.quantizer;
    p.u8(u8::from(quantizer.block_step.is_some()) | quantizer.block_step.unwrap_or(0) << 1);
    p.u8(quantizer.base);
    let [first, second] = quantizer.chroma;
    for delta in [quantizer.luma_dc, first[0], second[0], first[1], second[1]] {
        p.i8(delta);
    }
    for matrix in quantizer.matrices.unwrap_or([UNUSED; 3]) {
        p.u8(matrix);
    }
    p.u16(0);
    let cdef = &header.cdef;
    p.u8(cdef.damping | cdef.bits << 2);
    for [primary, secondary] in cdef.strengths.iter().flatten() {
        p.u8(primary | secondary << 6);
    }
    p.u8(header.filter);
}

/// The structure `film_grain`.
fn grain(p: &mut Fields, grain: Option<&Grain>, identity: bool) {
    let none = Grain::default();
    let apply = grain.is_some();
    let grain = grain.unwrap_or(&none);
    p.u16(
        u16::from(apply)
            | u16::from(grain.scaling_shift) << 1
            | u16::from(grain.chroma_from_luma) << 3
            | u16::from(grain.lag) << 4
            | u16::from(grain.coefficient_shift) << 6
            | u16::from(grain.random_shift) << 8
            | u16::from(grain.overlap) << 10
            | u16::from(grain.limited) << 11
            | u16::from(identity) << 12,
    );
    p.u16(grain.seed);
    let [first, second] = &grain.chroma;
    for (points, most) in [(&grain.luma, 14), (first, 10), (second, 10)] {
        for at in 0..most {
            for value in points.get(at).copied().unwrap_or_default() {
                p.u8(value);
            }
        }
        p.u8(points.len() as u8);
    }
    for (all, most) in grain.coefficients.iter().zip([24, 25, 25]) {
        for at in 0..most {
            // Zero with the offset of the format.
            p.u8(all.get(at).copied().unwrap_or(128));
        }
    }
    for [chroma, luma, _] in grain.mix {
        p.u8(chroma as u8);
        p.u8(luma as u8);
    }
    p.u8(0);
    for [_, _, offset] in grain.mix {
        p.u16(offset);
    }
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
    use crate::dxva::tests::open::AV1_TEN_BIT;
    use wmedia_av1::{Frame, Headers, UnitKind, units};

    // Offsets that MSVC computes from dxva.h of the Windows SDK 10.0.26100.
    #[test]
    fn parameters_have_the_layout_of_the_header() {
        let mut headers = Headers::default();
        let (mut sequence, mut last) = (None, None);
        for unit in AV1_TEN_BIT[..2].iter().flat_map(|packet| units(packet)) {
            let unit = unit.unwrap();
            match (unit.kind, &sequence) {
                (UnitKind::Sequence, _) => sequence = Sequence::read(unit.data).ok(),
                (UnitKind::Frame, Some(sequence)) => {
                    let (frame, _) = headers.read(unit.data, sequence, [0; 2]).unwrap();
                    if let Frame::Coded(header) = frame {
                        last = Some(header);
                    }
                }
                _ => {}
            }
        }
        let (sequence, mut header) = (sequence.unwrap(), last.unwrap());
        header.references = [4, 2, 4, 4, 4, 4, 1];
        header.motion[6].kind = 2;
        header.motion[6].matrix[1] = -2;
        header.superres = 11;
        header.tiles.widths = vec![2, 1];
        header.primary = 6;
        header.order_hint = 77;
        header.loop_filter.levels = [1, 2, 3, 4];
        header.loop_filter.modes = [-5, 6];
        header.restoration[2].kind = 3;
        header.restoration[2].unit = 7;
        header.quantizer.base = 200;
        header.quantizer.chroma = [[1, 2], [3, 4]];
        header.cdef.damping = 2;
        header.cdef.bits = 3;
        header.cdef.strengths[1][7] = [15, 3];
        header.segmentation.enabled = true;
        header.segmentation.features[7][5] = Some(3);
        header.transforms = 2;
        header.grain = Some(Grain {
            seed: 0x0102,
            luma: vec![[10, 20]],
            chroma: [Vec::new(), vec![[30, 40]; 2]],
            coefficients: [Vec::new(), Vec::new(), vec![7; 25]],
            mix: [[0; 3], [1, 2, 300]],
            limited: true,
            ..Grain::default()
        });
        let mut entries = [Some((1, [160, 128])); SLOTS];
        entries[4] = Some((6, [320, 256]));
        entries[7] = None;
        let p = parameters(&sequence, &header, 5, &entries);
        assert_eq!(p.len(), PARAMETER_BYTES);
        assert_eq!(p[..5], [160, 0, 0, 0, 128], "width, height");
        assert_eq!(p[16..20], [5, 11, 10, 0], "CurrPicTextureIndex");
        assert_eq!(p[20..22], [2, 1], "tiles.cols, tiles.rows");
        assert_eq!(p[24..30], [2, 0, 1, 0, 0, 0], "tiles.widths");
        assert_eq!(p[152..156], [2, 0, 0, 0], "tiles.heights");
        // Superres, tx_mode and reference_frame_update.
        assert_eq!(
            p[282..284],
            [0xa0 | p[282] & 0x1f, 4 | p[283] & 3],
            "coding"
        );
        assert_eq!(p[284] & 3, 1, "frame_type");
        assert_eq!(p[285..288], [6, 77, 7], "primary_ref_frame, order_hint");
        assert_eq!(p[288..290], [64, 1], "frame_refs[0].width");
        assert_eq!(p[321], 4, "frame_refs[0].Index");
        assert_eq!(p[288 + 6 * 36 + 12], 254, "frame_refs[6].wmmat");
        assert_eq!(p[288 + 6 * 36 + 32..][..3], [2 << 1, 1, 0], "frame_refs[6]");
        assert_eq!(p[540..548], [1, 1, 1, 1, 6, 1, 1, 255], "RefFrameMap");
        assert_eq!(p[548..552], [1, 2, 3, 4], "filter_level");
        assert_eq!(p[562..564], [251, 6], "mode_deltas");
        assert_eq!(p[565..574], [0, 0, 3, 8, 0, 8, 0, 7, 0], "restoration");
        assert_eq!(p[577..583], [200, 0, 1, 3, 2, 4], "quantization");
        assert_eq!(p[583..586], [255; 3], "qm_y");
        assert_eq!(p[588], 2 | 3 << 2, "cdef");
        assert_eq!(p[604], 15 | 3 << 6, "uv_strengths");
        assert_eq!(p[606] & 1, 1, "segmentation");
        assert_eq!(p[617], 1 << 5, "feature_mask");
        assert_eq!(p[618 + 2 * (7 * 8 + 5)], 3, "feature_data");
        assert_eq!(p[746..748], [1, 8], "film_grain");
        assert_eq!(p[748..752], [2, 1, 10, 20], "grain_seed, scaling_points_y");
        assert_eq!(p[778], 1, "num_y_points");
        assert_eq!(p[799..805], [0, 30, 40, 30, 40, 0], "scaling_points_cr");
        assert_eq!(p[820..822], [2, 128], "num_cr_points, ar_coeffs_y");
        assert_eq!(p[869..871], [128, 7], "ar_coeffs");
        assert_eq!(p[895..900], [0, 0, 1, 2, 0], "cb_mult, cr_mult");
        assert_eq!(p[902..904], [44, 1], "cr_offset");
        assert_eq!(p[904..], [0; 8], "StatusReportFeedbackNumber");
    }
}

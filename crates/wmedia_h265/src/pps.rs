//! Picture parameter sets.
use crate::{Bits, Error, Feature, ScalingLists, nal, se8, ue, ue8};

/// Picture parameter set (clause 7.4.3.3).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pps {
    /// pps_pic_parameter_set_id.
    pub id: u8,
    /// pps_seq_parameter_set_id.
    pub sps_id: u8,
    /// dependent_slice_segments_enabled_flag.
    pub dependent_slices: bool,
    /// output_flag_present_flag.
    pub output_flag: bool,
    /// num_extra_slice_header_bits.
    pub extra_header_bits: u8,
    /// sign_data_hiding_enabled_flag.
    pub sign_hiding: bool,
    /// cabac_init_present_flag.
    pub cabac_init: bool,
    /// Usual number of pictures in each reference list.
    pub active: [u8; 2],
    /// First quantizer, init_qp_minus26 plus 26.
    pub qp: i8,
    /// constrained_intra_pred_flag.
    pub constrained_intra: bool,
    /// transform_skip_enabled_flag.
    pub transform_skip: bool,
    /// diff_cu_qp_delta_depth, if blocks can change the quantizer.
    pub qp_depth: Option<u8>,
    /// pps_cb_qp_offset and pps_cr_qp_offset.
    pub chroma_qp_offset: [i8; 2],
    /// pps_slice_chroma_qp_offsets_present_flag.
    pub slice_chroma_qp: bool,
    /// weighted_pred_flag.
    pub weighted_p: bool,
    /// weighted_bipred_flag.
    pub weighted_b: bool,
    /// transquant_bypass_enabled_flag.
    pub lossless_blocks: bool,
    /// Tiles, if there is more than one.
    pub tiles: Option<Tiles>,
    /// entropy_coding_sync_enabled_flag.
    pub wavefronts: bool,
    /// pps_loop_filter_across_slices_enabled_flag.
    pub filter_slice_edges: bool,
    /// deblocking_filter_override_enabled_flag.
    pub deblocking_override: bool,
    /// pps_deblocking_filter_disabled_flag.
    pub deblocking_off: bool,
    /// pps_beta_offset_div2 and pps_tc_offset_div2.
    pub deblocking_offsets: [i8; 2],
    /// Replaces the lists of the sequence parameter set.
    pub scaling: Option<ScalingLists>,
    /// lists_modification_present_flag.
    pub list_changes: bool,
    /// Binary logarithm of the area for parallel motion merging.
    pub merge_level: u8,
    /// slice_segment_header_extension_present_flag.
    pub header_extension: bool,
    /// Coding tools of the range extensions are in use.
    pub range_extensions: bool,
    /// Coding tools for screen content are in use.
    pub screen_content: bool,
}

/// How a picture is divided into tiles.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tiles {
    /// Number of columns.
    pub columns: u8,
    /// Number of rows.
    pub rows: u8,
    /// Width of all columns but the last in coding tree blocks. None if they
    /// are spaced evenly.
    pub sizes: Option<[Vec<u16>; 2]>,
    /// loop_filter_across_tiles_enabled_flag.
    pub filter_edges: bool,
}

impl Tiles {
    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        // The limits of the highest level.
        let [columns, rows] = [ue8(bits, 19)? + 1, ue8(bits, 21)? + 1];
        let sizes = if bits.flag()? {
            None
        } else {
            let mut read = |count| {
                let sizes = (1..count).map(|_| Ok(ue(bits, 2047)? as u16 + 1));
                sizes.collect::<Result<_, Error>>()
            };
            Some([read(columns)?, read(rows)?])
        };
        Ok(Self {
            columns,
            rows,
            sizes,
            filter_edges: bits.flag()?,
        })
    }

    /// Where the tiles of one direction begin and end, for a picture of so
    /// many blocks. None if they do not fit.
    fn edges(&self, side: usize, blocks: u32) -> Option<Vec<u32>> {
        let count = u32::from([self.columns, self.rows][side]);
        let mut edges = vec![0];
        match &self.sizes {
            None => edges.extend((1..=count).map(|i| i * blocks / count)),
            Some(sizes) => {
                let mut edge = 0;
                for &size in &sizes[side] {
                    edge += u32::from(size);
                    edges.push(edge);
                }
                edges.push(blocks);
            }
        }
        edges.is_sorted_by(|a, b| a < b).then_some(edges)
    }

    /// Blocks before this one in decoding order, CtbAddrRsToTs of clause
    /// 6.5.1. The picture has `size` coding tree blocks, and `address` counts
    /// them row by row. None if the tiles do not fit into the picture.
    pub fn position(&self, size: [u32; 2], address: u32) -> Option<u32> {
        let [width, height] = size;
        let (x, y) = (address % width, address / width);
        let (columns, rows) = (self.edges(0, width)?, self.edges(1, height)?);
        let tile = |edges: &[u32], at| {
            let tile = edges.windows(2).find(|tile| at < tile[1])?;
            Some((tile[0], tile[1] - tile[0]))
        };
        let (left, tile_width) = tile(&columns, x)?;
        let (top, tile_height) = tile(&rows, y)?;
        Some(top * width + left * tile_height + (y - top) * tile_width + x - left)
    }
}

impl Pps {
    /// Read a complete NAL unit.
    pub fn read(unit: &[u8]) -> Result<Self, Error> {
        Self::read_unit(unit)?.1
    }

    /// The ID, even if the rest cannot be read.
    pub(crate) fn read_unit(unit: &[u8]) -> Result<(u8, Result<Self, Error>), Error> {
        if nal::Header::read(unit).is_none_or(|header| header.kind != nal::PPS) {
            return Err(Error::InvalidNal);
        }
        let data = nal::payload(unit);
        let bits = &mut Bits::new(&data);
        let id = ue8(bits, 63)?;
        Ok((id, Self::read_rest(bits, id)))
    }

    fn read_rest(bits: &mut Bits<'_>, id: u8) -> Result<Self, Error> {
        let mut pps = Self {
            id,
            sps_id: ue8(bits, 15)?,
            dependent_slices: bits.flag()?,
            output_flag: bits.flag()?,
            extra_header_bits: bits.bits(3)? as u8,
            sign_hiding: bits.flag()?,
            cabac_init: bits.flag()?,
            active: [ue8(bits, 14)? + 1, ue8(bits, 14)? + 1],
            // More bits per sample allow negative values.
            qp: 26 + se8(bits, 74)?,
            constrained_intra: bits.flag()?,
            transform_skip: bits.flag()?,
            qp_depth: if bits.flag()? {
                Some(ue8(bits, 3)?)
            } else {
                None
            },
            chroma_qp_offset: [se8(bits, 12)?, se8(bits, 12)?],
            slice_chroma_qp: bits.flag()?,
            weighted_p: bits.flag()?,
            weighted_b: bits.flag()?,
            lossless_blocks: bits.flag()?,
            tiles: None,
            wavefronts: false,
            filter_slice_edges: false,
            deblocking_override: false,
            deblocking_off: false,
            deblocking_offsets: [0; 2],
            scaling: None,
            list_changes: false,
            merge_level: 2,
            header_extension: false,
            range_extensions: false,
            screen_content: false,
        };
        let tiles = bits.flag()?;
        pps.wavefronts = bits.flag()?;
        if tiles {
            pps.tiles = Some(Tiles::read(bits)?);
        }
        pps.filter_slice_edges = bits.flag()?;
        if bits.flag()? {
            pps.deblocking_override = bits.flag()?;
            pps.deblocking_off = bits.flag()?;
            if !pps.deblocking_off {
                pps.deblocking_offsets = [se8(bits, 6)?, se8(bits, 6)?];
            }
        }
        if bits.flag()? {
            pps.scaling = Some(ScalingLists::read(bits)?);
        }
        pps.list_changes = bits.flag()?;
        pps.merge_level = 2 + ue8(bits, 4)?;
        pps.header_extension = bits.flag()?;
        if bits.flag()? {
            let [range, multilayer, three_d, screen] =
                [bits.flag()?, bits.flag()?, bits.flag()?, bits.flag()?];
            // Extensions that are not known yet have to be ignored.
            bits.skip(4)?;
            if range {
                let large_skip = pps.transform_skip && ue(bits, 3)? > 0;
                let across_components = bits.flag()?;
                let offset_lists = bits.flag()?;
                pps.range_extensions = large_skip || across_components || offset_lists;
                if !offset_lists {
                    pps.range_extensions |= ue(bits, 8)? > 0 || ue(bits, 8)? > 0;
                }
            }
            pps.screen_content = screen && !multilayer && !three_d;
        }
        Ok(pps)
    }

    /// Refuse tools that are not in the profiles Main and Main 10.
    pub fn require_basic(&self) -> Result<(), Error> {
        Err(Error::Unsupported(if self.range_extensions {
            Feature::RangeExtensions
        } else if self.screen_content {
            Feature::ScreenContent
        } else {
            return Ok(());
        }))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use wmedia_h264::bits::BitWriter;

    /// A unit that refers to the set of the SPS tests.
    pub(crate) fn unit(id: u32, tiles: bool) -> Vec<u8> {
        let mut w = BitWriter::default();
        w.ue(id);
        w.ue(3);
        w.flag(true);
        w.flag(false);
        w.bits(0, 3).unwrap();
        w.flag(true);
        w.flag(false);
        w.ue(1);
        w.ue(0);
        w.se(4);
        w.flag(false);
        w.flag(false);
        w.flag(true);
        w.ue(1);
        w.se(-2);
        w.se(3);
        (0..4).for_each(|_| w.flag(false));
        w.flag(tiles);
        w.flag(false);
        if tiles {
            w.ue(1);
            w.ue(2);
            w.flag(false);
            [0, 0, 0].into_iter().for_each(|n| w.ue(n));
            w.flag(true);
        }
        w.flag(true);
        w.flag(true);
        w.flag(false);
        w.flag(false);
        w.se(1);
        w.se(-1);
        w.flag(false);
        w.flag(true);
        w.ue(1);
        w.flag(false);
        w.flag(false);
        let mut data = Vec::new();
        wmedia_h264::nal::append_annex_b(
            &mut data,
            nal::PPS << 1,
            &[&[1], &w.finish_rbsp()[..]].concat(),
        )
        .unwrap();
        data.split_off(4)
    }

    #[test]
    fn parameters_are_read() {
        let unit = unit(7, true);
        let pps = Pps::read(&unit).unwrap();
        assert_eq!((pps.id, pps.sps_id, pps.active, pps.qp), (7, 3, [2, 1], 30));
        assert_eq!((pps.qp_depth, pps.chroma_qp_offset), (Some(1), [-2, 3]));
        let tiles = Tiles {
            columns: 2,
            rows: 3,
            sizes: Some([vec![1], vec![1, 1]]),
            filter_edges: true,
        };
        assert_eq!(pps.tiles, Some(tiles));
        assert_eq!(pps.deblocking_offsets, [1, -1]);
        assert!(pps.list_changes && pps.dependent_slices && !pps.header_extension);
        assert_eq!((pps.merge_level, pps.require_basic()), (3, Ok(())));
        for end in 0..unit.len() - 1 {
            assert!(Pps::read(&unit[..end]).is_err());
        }
    }

    #[test]
    fn tiles_change_the_order_of_blocks() {
        let mut tiles = Tiles {
            columns: 2,
            rows: 2,
            sizes: None,
            filter_edges: true,
        };
        // 0 1 | 4 5 6
        // 2 3 | 7 8 9
        // ----+------
        // ...
        let order = |tiles: &Tiles| Vec::from_iter((0..20).map(|at| tiles.position([5, 4], at)));
        let expected = [
            0, 1, 4, 5, 6, 2, 3, 7, 8, 9, 10, 11, 14, 15, 16, 12, 13, 17, 18, 19,
        ];
        assert_eq!(order(&tiles), Vec::from(expected.map(Some)));
        tiles.sizes = Some([vec![2], vec![2]]);
        assert_eq!(order(&tiles), Vec::from(expected.map(Some)));
        tiles.sizes = Some([vec![5], vec![2]]);
        assert_eq!(tiles.position([5, 4], 1), None);
        (tiles.columns, tiles.sizes) = (6, None);
        assert_eq!(tiles.position([5, 4], 1), None);
    }
}

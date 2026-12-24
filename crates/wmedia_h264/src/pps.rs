//! Picture parameter sets.
use crate::{
    Error, Feature, Sps,
    bits::{BitReader, BitWriter},
    nal,
    scaling::ScalingLists,
};
use wmedia_core::Chroma;

/// Picture parameter set (clause 7.3.2.2), written by encoders and read by
/// decoders. Slice groups are not supported.
///
/// The default uses CAVLC, one reference per list and QP 26.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pps {
    /// pic_parameter_set_id.
    pub id: u8,
    /// Sequence parameter set that this one refers to.
    pub sps_id: u8,
    /// Entropy coding with CABAC instead of CAVLC.
    pub cabac: bool,
    /// bottom_field_pic_order_in_frame_present_flag.
    pub bottom_order: bool,
    /// Active references of list 0 and list 1 unless a slice overrides them.
    pub active: [u8; 2],
    /// P slices carry prediction weights.
    pub weighted_p: bool,
    /// Weighting of B slices.
    pub weighted_b: WeightedB,
    /// Luma QP before the slice adds its difference.
    pub qp: i8,
    /// QP of SP and SI slices.
    pub switching_qp: i8,
    /// chroma_qp_index_offset for Cb and Cr.
    pub chroma_qp_offset: [i8; 2],
    /// Slices carry deblocking settings.
    pub deblocking_control: bool,
    /// Intra prediction uses only intra coded neighbours.
    pub constrained_intra: bool,
    /// Slices carry redundant_pic_cnt.
    pub redundant_pictures: bool,
    /// Macroblocks can use the 8×8 transform.
    pub transform_8x8: bool,
    /// Scaling lists, or `None` for those of the sequence.
    pub scaling: Option<ScalingLists>,
}

/// weighted_bipred_idc.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WeightedB {
    /// Plain average.
    #[default]
    Off,
    /// Weights in the slice header.
    Explicit,
    /// Weights derived from the distance in display order.
    Implicit,
}

impl Default for Pps {
    fn default() -> Self {
        Self {
            id: 0,
            sps_id: 0,
            cabac: false,
            bottom_order: false,
            active: [1; 2],
            weighted_p: false,
            weighted_b: WeightedB::Off,
            qp: 26,
            switching_qp: 26,
            chroma_qp_offset: [0; 2],
            deblocking_control: true,
            constrained_intra: false,
            redundant_pictures: false,
            transform_8x8: false,
            scaling: None,
        }
    }
}

fn large_lists(chroma: Option<Chroma>, transform_8x8: bool) -> usize {
    match (transform_8x8, chroma) {
        (false, _) => 0,
        (true, Some(Chroma::Yuv444)) => 6,
        (true, _) => 2,
    }
}

impl Pps {
    // Both IDs, which do not depend on the rest.
    fn ids(unit: &[u8]) -> Result<[u8; 2], Error> {
        let raw = nal::parameter_set(unit, 8)?;
        let mut r = BitReader::new(&raw);
        let mut id = || u8::try_from(r.ue()?).map_err(|_| Error::Range);
        Ok([id()?, id()?])
    }

    pub(crate) fn read_id(unit: &[u8]) -> Result<u8, Error> {
        Ok(Self::ids(unit)?[0])
    }

    pub(crate) fn read_sps_id(unit: &[u8]) -> Result<u8, Error> {
        Ok(Self::ids(unit)?[1])
    }

    /// Read one NAL unit including its header, without a start code. `find`
    /// returns the sequence parameter set with an ID.
    pub fn read<'a>(unit: &[u8], find: impl FnOnce(u8) -> Option<&'a Sps>) -> Result<Self, Error> {
        let raw = nal::parameter_set(unit, 8)?;
        let mut r = BitReader::new(&raw);
        let byte = |n: u32| u8::try_from(n).map_err(|_| Error::Range);
        let mut p = Self {
            id: byte(r.ue()?)?,
            sps_id: byte(r.ue()?)?,
            ..Self::default()
        };
        let sps = find(p.sps_id).ok_or(Error::MissingParameterSet)?;
        p.cabac = r.flag()?;
        p.bottom_order = r.flag()?;
        if r.ue()? != 0 {
            return Err(Error::Unsupported(Feature::SliceGroups));
        }
        for n in &mut p.active {
            *n = byte(r.ue()?)?.checked_add(1).ok_or(Error::Range)?;
        }
        p.weighted_p = r.flag()?;
        p.weighted_b = match r.bits(2)? {
            0 => WeightedB::Off,
            1 => WeightedB::Explicit,
            2 => WeightedB::Implicit,
            _ => return Err(Error::Range),
        };
        let mut offset = |base: i32| {
            i8::try_from(r.se()?.checked_add(base).ok_or(Error::Range)?).map_err(|_| Error::Range)
        };
        p.qp = offset(26)?;
        p.switching_qp = offset(26)?;
        p.chroma_qp_offset = [offset(0)?; 2];
        p.deblocking_control = r.flag()?;
        p.constrained_intra = r.flag()?;
        p.redundant_pictures = r.flag()?;
        if r.more_data() {
            p.transform_8x8 = r.flag()?;
            if r.flag()? {
                let eight = large_lists(sps.chroma, p.transform_8x8);
                p.scaling = Some(ScalingLists::read(&mut r, eight)?);
            }
            p.chroma_qp_offset[1] = i8::try_from(r.se()?).map_err(|_| Error::Range)?;
        }
        p.check(sps)?;
        Ok(p)
    }

    /// Write one NAL unit with a four-byte start code.
    pub fn write(&self, sps: &Sps, out: &mut Vec<u8>) -> Result<(), Error> {
        self.check(sps)?;
        let mut w = BitWriter::default();
        w.ue(self.id.into());
        w.ue(self.sps_id.into());
        w.flag(self.cabac);
        w.flag(self.bottom_order);
        w.ue(0); // one slice group
        for n in self.active {
            w.ue(u32::from(n) - 1);
        }
        w.flag(self.weighted_p);
        w.bits(self.weighted_b as u32, 2)?;
        w.se(i32::from(self.qp) - 26);
        w.se(i32::from(self.switching_qp) - 26);
        w.se(self.chroma_qp_offset[0].into());
        w.flag(self.deblocking_control);
        w.flag(self.constrained_intra);
        w.flag(self.redundant_pictures);
        let [cb, cr] = self.chroma_qp_offset;
        if self.transform_8x8 || self.scaling.is_some() || cb != cr {
            w.flag(self.transform_8x8);
            w.flag(self.scaling.is_some());
            if let Some(lists) = &self.scaling {
                lists.write(&mut w, large_lists(sps.chroma, self.transform_8x8))?;
            }
            w.se(cr.into());
        }
        nal::append_annex_b(out, 0x68, &w.finish_rbsp())
    }

    fn check(&self, sps: &Sps) -> Result<(), Error> {
        let lowest = -6 * (i32::from(sps.bit_depth[0]) - 8);
        let valid = self.sps_id == sps.id
            && self.active.iter().all(|n| (1..=32).contains(n))
            && (lowest..=51).contains(&self.qp.into())
            && (0..=51).contains(&self.switching_qp)
            && self.chroma_qp_offset.iter().all(|n| (-12..=12).contains(n));
        valid.then_some(()).ok_or(Error::Range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scaling::ScalingList;

    #[test]
    fn every_field_survives_writing_and_reading() {
        let sps = Sps {
            profile: 110,
            id: 3,
            bit_depth: [10; 2],
            ..Sps::default()
        };
        let mut lists = ScalingLists::default();
        lists.eight[1] = ScalingList::Explicit(std::array::from_fn(|i| 6 + i as u8));
        let full = Pps {
            id: 255,
            sps_id: 3,
            cabac: true,
            bottom_order: true,
            active: [32, 3],
            weighted_p: true,
            weighted_b: WeightedB::Implicit,
            qp: -12,
            switching_qp: 0,
            chroma_qp_offset: [-12, 12],
            deblocking_control: false,
            constrained_intra: true,
            redundant_pictures: true,
            transform_8x8: true,
            scaling: Some(lists),
        };
        let plain = Pps {
            sps_id: 3,
            ..Pps::default()
        };
        for pps in [
            full,
            plain.clone(),
            Pps {
                weighted_b: WeightedB::Explicit,
                scaling: Some(ScalingLists::default()),
                ..plain.clone()
            },
        ] {
            let mut out = Vec::new();
            pps.write(&sps, &mut out).unwrap();
            let read = Pps::read(&out[4..], |id| (id == 3).then_some(&sps));
            assert_eq!(read, Ok(pps));
            assert_eq!(
                Pps::read(&out[4..], |_| None),
                Err(Error::MissingParameterSet)
            );
        }
        for bad in [
            Pps {
                qp: -13,
                ..plain.clone()
            },
            Pps {
                active: [0, 1],
                ..plain.clone()
            },
            Pps { sps_id: 2, ..plain },
        ] {
            assert_eq!(bad.write(&sps, &mut Vec::new()), Err(Error::Range));
        }
    }
}

//! Slice headers.
use crate::{
    Error, Feature, PictureOrder, Pps, Sps, WeightedB,
    bits::{BitReader, BitWriter},
};
use wmedia_core::Chroma;

/// Slice header (clause 7.3.3) with the parts of the NAL unit header that it
/// depends on. The same structure is written by encoders and read by decoders.
///
/// The default is a P slice that predicts from one short-term reference.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SliceHeader {
    /// The picture is kept as a reference, from a nonzero nal_ref_idc.
    pub reference: bool,
    /// idr_pic_id of an IDR picture.
    pub idr: Option<u16>,
    /// first_mb_in_slice.
    pub first_mb: u32,
    /// Prediction of the macroblocks.
    pub kind: SliceKind,
    /// Picture parameter set in use.
    pub pps_id: u8,
    /// colour_plane_id with separate planes.
    pub plane: u8,
    /// frame_num.
    pub frame_num: u16,
    /// Field of an interlaced picture, or `None` for a frame.
    pub field: Option<Field>,
    /// Signalled part of the display order.
    pub order: SliceOrder,
    /// redundant_pic_cnt.
    pub redundant: u8,
    /// B slices derive direct motion from neighbours instead of the colocated
    /// picture.
    pub spatial_direct: bool,
    /// Entries of list 0 and list 1 in use. I slices ignore them, P slices
    /// ignore the second.
    pub active: [u8; 2],
    /// Changes to the initial order of list 0 and list 1.
    pub reorder: [Vec<ListChange>; 2],
    /// Prediction weights when the picture parameter set asks for them.
    pub weights: Option<Weights>,
    /// What a reference picture does to the earlier ones.
    pub marking: Marking,
    /// cabac_init_idc.
    pub cabac_init: u8,
    /// Luma QP of the slice.
    pub qp: i8,
    /// Deblocking filter.
    pub deblocking: Deblocking,
}

/// slice_type without the promise that all slices of a picture share it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SliceKind {
    /// Intra and prediction from list 0.
    #[default]
    P,
    /// Also prediction from list 1 and from both lists.
    B,
    /// Intra only.
    I,
}

/// Parity of a field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    /// Rows 0, 2, 4 and so on.
    Top,
    /// Rows 1, 3, 5 and so on.
    Bottom,
}

/// Display order syntax. Which fields are transmitted depends on
/// [PictureOrder] and [Pps::bottom_order]. The others must be zero.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SliceOrder {
    /// pic_order_cnt_lsb.
    pub low_bits: u16,
    /// delta_pic_order_cnt_bottom.
    pub bottom: i32,
    /// delta_pic_order_cnt.
    pub corrections: [i32; 2],
}

/// One step of reference list modification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListChange {
    /// Short-term picture this many picture numbers before the last one named.
    Back(u32),
    /// Short-term picture this many picture numbers after the last one named.
    Forward(u32),
    /// Long-term picture number.
    LongTerm(u32),
}

/// Explicit prediction weights. Samples are scaled in units of
/// 1 / 2^denominator before the offset is added.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Weights {
    /// luma_log2_weight_denom and chroma_log2_weight_denom, from 0 to 7.
    pub denominators: [u8; 2],
    /// Y, Cb and Cr for every active entry of list 0 and list 1.
    pub lists: [Vec<[Weight; 3]>; 2],
}

/// Scale and offset of one component.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Weight {
    /// Factor in units of 1 / 2^denominator.
    pub scale: i16,
    /// Added after scaling, in units of 8-bit samples.
    pub offset: i8,
}

impl Weight {
    /// No change of the samples.
    pub const fn identity(denominator: u8) -> Self {
        Self {
            scale: 1 << denominator,
            offset: 0,
        }
    }
}

/// Reference picture marking (clause 7.3.3.3).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Marking {
    /// Keep this picture and drop the oldest short-term reference if needed.
    /// Also the value for pictures that are not references.
    #[default]
    SlidingWindow,
    /// Explicit operations in this order.
    Operations(Vec<MarkingOperation>),
    /// Marking of an IDR picture, which drops all references.
    Idr {
        /// no_output_of_prior_pics_flag.
        discard_output: bool,
        /// Keep the picture as a long-term reference.
        long_term: bool,
    },
}

/// memory_management_control_operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MarkingOperation {
    /// Drop the short-term picture this many picture numbers before.
    DropShortTerm(u32),
    /// Drop the picture with this long-term number.
    DropLongTerm(u32),
    /// Turn a short-term picture into a long-term one.
    Convert {
        /// Picture numbers before the current picture.
        back: u32,
        /// Long-term index that it gets.
        index: u32,
    },
    /// Allow only this many long-term indices and drop the others.
    LimitLongTerm(u32),
    /// Drop all references and restart the numbering.
    DropAll,
    /// Keep the current picture as a long-term reference with this index.
    KeepLongTerm(u32),
}

/// Deblocking filter settings of a slice.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Deblocking {
    /// Which edges are filtered.
    pub edges: FilteredEdges,
    /// Offsets of the alpha and beta tables divided by two, from -6 to 6.
    pub offsets: [i8; 2],
}

/// disable_deblocking_filter_idc.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FilteredEdges {
    /// All edges.
    #[default]
    All,
    /// None.
    None,
    /// Edges inside the slice.
    WithinSlice,
}

// Each list change needs at most one more step than there are entries. Marking
// can name every reference field once and add a few more operations.
const LONGEST_LIST: usize = 66;

fn small<T: TryFrom<u32>>(value: u32, limit: u32) -> Result<T, Error> {
    if value > limit {
        return Err(Error::Range);
    }
    T::try_from(value).map_err(|_| Error::Range)
}

fn count(minus_one: u32) -> Result<u32, Error> {
    minus_one.checked_add(1).ok_or(Error::Range)
}

fn minus_one(count: u32) -> Result<u32, Error> {
    count.checked_sub(1).ok_or(Error::Range)
}

impl SliceHeader {
    /// Whether this slice belongs to another picture than the one decoded
    /// before it (clause 7.4.1.2.4). Slices of one picture never differ here,
    /// even if some of them are lost.
    pub fn starts_picture(&self, previous: &Self) -> bool {
        self.frame_num != previous.frame_num
            || self.pps_id != previous.pps_id
            || self.field != previous.field
            || self.reference != previous.reference
            || self.idr != previous.idr
            || self.order != previous.order
    }

    /// Lists that the slice predicts from.
    pub fn lists(&self) -> usize {
        match self.kind {
            SliceKind::I => 0,
            SliceKind::P => 1,
            SliceKind::B => 2,
        }
    }

    fn weighted(&self, pps: &Pps) -> bool {
        match self.kind {
            SliceKind::I => false,
            SliceKind::P => pps.weighted_p,
            SliceKind::B => pps.weighted_b == WeightedB::Explicit,
        }
    }

    /// Read the header at the start of a slice. `header` is the first byte of
    /// the NAL unit and `r` reads the unescaped bytes after it. `find` returns
    /// the parameter sets for a picture parameter set ID. Afterwards `r` is at
    /// the slice data, behind the alignment bits of CABAC.
    pub fn read<'a>(
        header: u8,
        r: &mut BitReader<'_>,
        find: impl FnOnce(u8) -> Option<(&'a Sps, &'a Pps)>,
    ) -> Result<Self, Error> {
        let idr = match header & 0x9f {
            1 => false,
            5 if header & 0x60 != 0 => true,
            2..=4 => return Err(Error::Unsupported(Feature::DataPartitions)),
            _ => return Err(Error::InvalidNal),
        };
        let first_mb = r.ue()?;
        let kind = match r.ue()? {
            0 | 5 => SliceKind::P,
            1 | 6 => SliceKind::B,
            2 | 7 => SliceKind::I,
            3 | 4 | 8 | 9 => return Err(Error::Unsupported(Feature::SwitchingSlices)),
            _ => return Err(Error::Range),
        };
        let pps_id = small(r.ue()?, 255)?;
        let (sps, pps) = find(pps_id).ok_or(Error::MissingParameterSet)?;
        let mut h = Self {
            reference: header & 0x60 != 0,
            first_mb,
            kind,
            pps_id,
            active: pps.active,
            ..Self::default()
        };
        if idr && kind != SliceKind::I {
            return Err(Error::Range);
        }
        if sps.separate_planes {
            h.plane = small(r.bits(2)?, 2)?;
        }
        h.frame_num = r.bits(sps.frame_num_bits)? as u16;
        if !sps.frame_only && r.flag()? {
            h.field = Some(if r.flag()? { Field::Bottom } else { Field::Top });
        }
        if first_mb >= addresses(sps, h.field) {
            return Err(Error::Range);
        }
        if idr {
            h.idr = Some(small(r.ue()?, 65_535)?);
        }
        let corrections = pps.bottom_order && h.field.is_none();
        match sps.order {
            PictureOrder::Explicit { bits } => {
                h.order.low_bits = r.bits(bits)? as u16;
                if corrections {
                    h.order.bottom = r.se()?;
                }
            }
            PictureOrder::Pattern {
                no_corrections: false,
                ..
            } => {
                h.order.corrections[0] = r.se()?;
                if corrections {
                    h.order.corrections[1] = r.se()?;
                }
            }
            _ => {}
        }
        if pps.redundant_pictures {
            h.redundant = small(r.ue()?, 127)?;
        }
        if kind == SliceKind::B {
            h.spatial_direct = r.flag()?;
        }
        let most = if h.field.is_some() { 32 } else { 16 };
        let lists = h.lists();
        if lists > 0 && r.flag()? {
            for n in &mut h.active[..lists] {
                *n = 1 + small::<u8>(r.ue()?, 31)?;
            }
        }
        if h.active[..lists].iter().any(|&n| n > most) {
            return Err(Error::Range);
        }
        for list in &mut h.reorder[..lists] {
            if !r.flag()? {
                continue;
            }
            loop {
                let change = match r.ue()? {
                    0 => ListChange::Back(count(r.ue()?)?),
                    1 => ListChange::Forward(count(r.ue()?)?),
                    2 => ListChange::LongTerm(r.ue()?),
                    3 => break,
                    _ => return Err(Error::Range),
                };
                if list.len() == LONGEST_LIST {
                    return Err(Error::Range);
                }
                list.push(change);
            }
        }
        if h.weighted(pps) {
            h.weights = Some(Weights::read(r, sps, &h.active[..lists])?);
        }
        if h.reference {
            h.marking = Marking::read(r, idr)?;
        }
        if pps.cabac && kind != SliceKind::I {
            h.cabac_init = small(r.ue()?, 2)?;
        }
        let qp = i32::from(pps.qp).checked_add(r.se()?).ok_or(Error::Range)?;
        if !qp_range(sps).contains(&qp) {
            return Err(Error::Range);
        }
        h.qp = qp as i8;
        if pps.deblocking_control {
            h.deblocking = Deblocking::read(r)?;
        }
        if pps.cabac {
            r.align_one()?;
        }
        Ok(h)
    }

    /// Write the header, including the alignment bits of CABAC. The NAL unit
    /// header is up to the caller.
    pub fn write(&self, w: &mut BitWriter, sps: &Sps, pps: &Pps) -> Result<(), Error> {
        let lists = self.lists();
        let most = if self.field.is_some() { 32 } else { 16 };
        if self.first_mb >= addresses(sps, self.field)
            || (self.idr.is_some() && (self.kind != SliceKind::I || !self.reference))
            || self.pps_id != pps.id
            || !qp_range(sps).contains(&self.qp.into())
            || self.active[..lists].iter().any(|n| !(1..=most).contains(n))
            || self.weights.is_some() != self.weighted(pps)
            || self.cabac_init > 2
            || (self.field.is_some() && sps.frame_only)
            || u32::from(self.frame_num) >> sps.frame_num_bits != 0
        {
            return Err(Error::Range);
        }
        w.ue(self.first_mb);
        w.ue(match self.kind {
            SliceKind::P => 0,
            SliceKind::B => 1,
            SliceKind::I => 2,
        });
        w.ue(self.pps_id.into());
        if sps.separate_planes {
            w.bits(self.plane.into(), 2)?;
        }
        w.bits(self.frame_num.into(), sps.frame_num_bits)?;
        if !sps.frame_only {
            w.flag(self.field.is_some());
            if let Some(field) = self.field {
                w.flag(field == Field::Bottom);
            }
        }
        if let Some(id) = self.idr {
            w.ue(id.into());
        }
        let corrections = pps.bottom_order && self.field.is_none();
        match sps.order {
            PictureOrder::Explicit { bits } => {
                w.bits(self.order.low_bits.into(), bits)?;
                if corrections {
                    w.se(self.order.bottom);
                }
            }
            PictureOrder::Pattern {
                no_corrections: false,
                ..
            } => {
                w.se(self.order.corrections[0]);
                if corrections {
                    w.se(self.order.corrections[1]);
                }
            }
            _ => {}
        }
        if pps.redundant_pictures {
            w.ue(self.redundant.into());
        }
        if self.kind == SliceKind::B {
            w.flag(self.spatial_direct);
        }
        if lists > 0 {
            let change = self.active[..lists] != pps.active[..lists];
            w.flag(change);
            if change {
                for &n in &self.active[..lists] {
                    w.ue(u32::from(n) - 1);
                }
            }
        }
        for list in &self.reorder[..lists] {
            w.flag(!list.is_empty());
            for change in list {
                let (code, value) = match *change {
                    ListChange::Back(n) => (0, minus_one(n)?),
                    ListChange::Forward(n) => (1, minus_one(n)?),
                    ListChange::LongTerm(n) => (2, n),
                };
                w.ue(code);
                w.ue(value);
            }
            if !list.is_empty() {
                w.ue(3);
            }
        }
        if let Some(weights) = &self.weights {
            weights.write(w, sps, &self.active[..lists])?;
        }
        if self.reference {
            self.marking.write(w, self.idr.is_some())?;
        }
        if pps.cabac && self.kind != SliceKind::I {
            w.ue(self.cabac_init.into());
        }
        w.se(i32::from(self.qp) - i32::from(pps.qp));
        if pps.deblocking_control {
            self.deblocking.write(w)?;
        } else if self.deblocking != Deblocking::default() {
            return Err(Error::Range);
        }
        if pps.cabac {
            w.align_one();
        }
        Ok(())
    }
}

// Values of first_mb_in_slice. Pairs of macroblocks count once.
fn addresses(sps: &Sps, field: Option<Field>) -> u32 {
    let height = if sps.adaptive_fields || field.is_some() {
        sps.height_units
    } else {
        sps.height_mbs()
    };
    sps.width_mbs.saturating_mul(height)
}

fn qp_range(sps: &Sps) -> std::ops::RangeInclusive<i32> {
    -6 * (i32::from(sps.bit_depth[0]) - 8)..=51
}

fn has_chroma(sps: &Sps) -> bool {
    sps.chroma.is_some() && !(sps.separate_planes && sps.chroma == Some(Chroma::Yuv444))
}

impl Weights {
    fn read(r: &mut BitReader<'_>, sps: &Sps, active: &[u8]) -> Result<Self, Error> {
        let mut weights = Self::default();
        weights.denominators[0] = small(r.ue()?, 7)?;
        if has_chroma(sps) {
            weights.denominators[1] = small(r.ue()?, 7)?;
        }
        let [luma, chroma] = weights.denominators.map(Weight::identity);
        for (list, &n) in weights.lists.iter_mut().zip(active) {
            for _ in 0..n {
                let mut entry = [luma, chroma, chroma];
                let (y, uv) = entry.split_at_mut(1);
                for (group, present) in [(y, true), (uv, has_chroma(sps))] {
                    if present && r.flag()? {
                        for weight in group {
                            let byte = |n| i8::try_from(n).map_err(|_| Error::Range);
                            weight.scale = byte(r.se()?)?.into();
                            weight.offset = byte(r.se()?)?;
                        }
                    }
                }
                list.push(entry);
            }
        }
        Ok(weights)
    }

    fn write(&self, w: &mut BitWriter, sps: &Sps, active: &[u8]) -> Result<(), Error> {
        if self.denominators.iter().any(|&n| n > 7) {
            return Err(Error::Range);
        }
        w.ue(self.denominators[0].into());
        if has_chroma(sps) {
            w.ue(self.denominators[1].into());
        }
        let [luma, chroma] = self.denominators.map(Weight::identity);
        for (list, &n) in self.lists.iter().zip(active) {
            if list.len() != n.into() {
                return Err(Error::Range);
            }
            for entry in list {
                let (y, uv) = entry.split_at(1);
                for (group, identity, present) in [(y, luma, true), (uv, chroma, has_chroma(sps))] {
                    if !present {
                        continue;
                    }
                    let changed = group.iter().any(|&weight| weight != identity);
                    w.flag(changed);
                    if changed {
                        for weight in group {
                            // 128 exists only as the identity of denominator 7.
                            w.se(i8::try_from(weight.scale).map_err(|_| Error::Range)?.into());
                            w.se(weight.offset.into());
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl Marking {
    fn read(r: &mut BitReader<'_>, idr: bool) -> Result<Self, Error> {
        if idr {
            return Ok(Self::Idr {
                discard_output: r.flag()?,
                long_term: r.flag()?,
            });
        }
        if !r.flag()? {
            return Ok(Self::SlidingWindow);
        }
        let mut operations = Vec::new();
        loop {
            let operation = match r.ue()? {
                0 => return Ok(Self::Operations(operations)),
                1 => MarkingOperation::DropShortTerm(count(r.ue()?)?),
                2 => MarkingOperation::DropLongTerm(r.ue()?),
                3 => MarkingOperation::Convert {
                    back: count(r.ue()?)?,
                    index: r.ue()?,
                },
                4 => MarkingOperation::LimitLongTerm(r.ue()?),
                5 => MarkingOperation::DropAll,
                6 => MarkingOperation::KeepLongTerm(r.ue()?),
                _ => return Err(Error::Range),
            };
            if operations.len() == LONGEST_LIST {
                return Err(Error::Range);
            }
            operations.push(operation);
        }
    }

    fn write(&self, w: &mut BitWriter, idr: bool) -> Result<(), Error> {
        match self {
            Self::Idr {
                discard_output,
                long_term,
            } if idr => {
                w.flag(*discard_output);
                w.flag(*long_term);
            }
            Self::SlidingWindow if !idr => w.flag(false),
            Self::Operations(operations) if !idr => {
                w.flag(true);
                for operation in operations {
                    match *operation {
                        MarkingOperation::DropShortTerm(back) => {
                            w.ue(1);
                            w.ue(minus_one(back)?);
                        }
                        MarkingOperation::DropLongTerm(number) => {
                            w.ue(2);
                            w.ue(number);
                        }
                        MarkingOperation::Convert { back, index } => {
                            w.ue(3);
                            w.ue(minus_one(back)?);
                            w.ue(index);
                        }
                        MarkingOperation::LimitLongTerm(indices) => {
                            w.ue(4);
                            w.ue(indices);
                        }
                        MarkingOperation::DropAll => w.ue(5),
                        MarkingOperation::KeepLongTerm(index) => {
                            w.ue(6);
                            w.ue(index);
                        }
                    }
                }
                w.ue(0);
            }
            _ => return Err(Error::Range),
        }
        Ok(())
    }
}

impl Deblocking {
    fn read(r: &mut BitReader<'_>) -> Result<Self, Error> {
        let edges = match r.ue()? {
            0 => FilteredEdges::All,
            1 => FilteredEdges::None,
            2 => FilteredEdges::WithinSlice,
            _ => return Err(Error::Range),
        };
        let mut offsets = [0; 2];
        if edges != FilteredEdges::None {
            for n in &mut offsets {
                *n = i8::try_from(r.se()?).map_err(|_| Error::Range)?;
            }
        }
        Self { edges, offsets }.check()
    }

    fn check(self) -> Result<Self, Error> {
        let valid = self.offsets.iter().all(|n| (-6..=6).contains(n));
        valid.then_some(self).ok_or(Error::Range)
    }

    fn write(self, w: &mut BitWriter) -> Result<(), Error> {
        self.check()?;
        w.ue(self.edges as u32);
        if self.edges != FilteredEdges::None {
            for n in self.offsets {
                w.se(n.into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(header: &SliceHeader, sps: &Sps, pps: &Pps) -> Result<SliceHeader, Error> {
        let mut w = BitWriter::default();
        header.write(&mut w, sps, pps)?;
        let position = w.bit_len();
        w.bits(0x2a, 6)?;
        let bytes = w.finish_rbsp();
        let mut r = BitReader::new(&bytes);
        let unit = if header.idr.is_some() { 5 } else { 1 } | u8::from(header.reference) << 5;
        let read = SliceHeader::read(unit, &mut r, |id| (id == pps.id).then_some((sps, pps)))?;
        assert_eq!((r.position(), r.bits(6)), (position, Ok(0x2a)));
        for end in 0..position / 8 {
            let mut short = BitReader::new(&bytes[..end]);
            assert!(SliceHeader::read(unit, &mut short, |_| Some((sps, pps))).is_err());
        }
        Ok(read)
    }

    fn sets() -> (Sps, Pps) {
        let sps = Sps {
            profile: 100,
            frame_num_bits: 9,
            order: PictureOrder::Explicit { bits: 7 },
            width_mbs: 40,
            height_units: 10,
            ..Sps::default()
        };
        let pps = Pps {
            id: 4,
            active: [2, 1],
            ..Pps::default()
        };
        (sps, pps)
    }

    #[test]
    fn frames_of_every_kind_survive_writing_and_reading() {
        let (sps, mut pps) = sets();
        let base = SliceHeader {
            pps_id: 4,
            first_mb: 399,
            frame_num: 511,
            order: SliceOrder {
                low_bits: 127,
                ..SliceOrder::default()
            },
            active: [2, 1],
            qp: 51,
            ..SliceHeader::default()
        };
        let headers = [
            base.clone(),
            SliceHeader {
                kind: SliceKind::I,
                idr: Some(65_535),
                reference: true,
                marking: Marking::Idr {
                    discard_output: true,
                    long_term: false,
                },
                ..base.clone()
            },
            SliceHeader {
                kind: SliceKind::B,
                spatial_direct: true,
                active: [16, 3],
                reorder: [
                    vec![],
                    vec![
                        ListChange::Back(1),
                        ListChange::LongTerm(0),
                        ListChange::Forward(9),
                    ],
                ],
                deblocking: Deblocking {
                    edges: FilteredEdges::WithinSlice,
                    offsets: [-6, 6],
                },
                qp: 0,
                ..base.clone()
            },
            SliceHeader {
                reference: true,
                marking: Marking::Operations(vec![
                    MarkingOperation::DropShortTerm(1),
                    MarkingOperation::DropLongTerm(3),
                    MarkingOperation::Convert { back: 2, index: 1 },
                    MarkingOperation::LimitLongTerm(0),
                    MarkingOperation::KeepLongTerm(0),
                    MarkingOperation::DropAll,
                ]),
                deblocking: Deblocking {
                    edges: FilteredEdges::None,
                    ..Deblocking::default()
                },
                ..base.clone()
            },
        ];
        for cabac in [false, true] {
            pps.cabac = cabac;
            for header in &headers {
                let header = SliceHeader {
                    cabac_init: if cabac && header.kind != SliceKind::I {
                        2
                    } else {
                        0
                    },
                    ..header.clone()
                };
                assert_eq!(round_trip(&header, &sps, &pps).as_ref(), Ok(&header));
            }
        }
    }

    #[test]
    fn fields_corrections_planes_and_redundant_slices_are_kept() {
        let (sps, pps) = sets();
        let mut sps = Sps {
            frame_only: false,
            ..sps
        };
        let pps = Pps {
            bottom_order: true,
            redundant_pictures: true,
            ..pps
        };
        let mut header = SliceHeader {
            pps_id: 4,
            first_mb: 799,
            order: SliceOrder {
                bottom: -7,
                ..SliceOrder::default()
            },
            redundant: 3,
            active: [2, 1],
            ..SliceHeader::default()
        };
        assert_eq!(round_trip(&header, &sps, &pps), Ok(header.clone()));
        header.first_mb = 399;
        header.field = Some(Field::Bottom);
        header.order.bottom = 0;
        header.active[0] = 32;
        assert_eq!(round_trip(&header, &sps, &pps), Ok(header.clone()));
        header.first_mb = 400;
        assert_eq!(round_trip(&header, &sps, &pps), Err(Error::Range));
        sps.order = PictureOrder::Pattern {
            no_corrections: false,
            non_reference: 0,
            bottom: 0,
            cycle: vec![],
        };
        sps.profile = 244;
        sps.chroma = Some(Chroma::Yuv444);
        sps.separate_planes = true;
        header.first_mb = 3;
        header.field = None;
        header.active[0] = 2;
        header.plane = 2;
        header.order.corrections = [5, -5];
        assert_eq!(round_trip(&header, &sps, &pps), Ok(header.clone()));
    }

    #[test]
    fn weights_transmit_only_what_differs_from_the_identity() {
        let (sps, pps) = sets();
        let pps = Pps {
            weighted_p: true,
            ..pps
        };
        let (luma, chroma) = (Weight::identity(5), Weight::identity(0));
        let faded = Weight {
            scale: -128,
            offset: 127,
        };
        let header = |entries: Vec<[Weight; 3]>| SliceHeader {
            pps_id: 4,
            active: [entries.len() as u8, 1],
            weights: Some(Weights {
                denominators: [5, 0],
                lists: [entries, vec![]],
            }),
            ..SliceHeader::default()
        };
        let mut lengths = Vec::new();
        for entries in [
            vec![[luma, chroma, chroma]; 2],
            vec![[faded, chroma, chroma], [luma, chroma, faded]],
        ] {
            let header = header(entries);
            assert_eq!(round_trip(&header, &sps, &pps).as_ref(), Ok(&header));
            let mut w = BitWriter::default();
            header.write(&mut w, &sps, &pps).unwrap();
            lengths.push(w.bit_len());
        }
        // Two codes of 17 and 15 bits for each changed weight, two for the other chroma.
        assert_eq!(lengths[1] - lengths[0], 2 * (17 + 15) + 3 + 1);
        let mut short = header(vec![[luma, chroma, chroma]; 2]);
        short.active[0] = 3;
        assert_eq!(round_trip(&short, &sps, &pps), Err(Error::Range));
        short.weights = None;
        assert_eq!(round_trip(&short, &sps, &pps), Err(Error::Range));
    }

    #[test]
    fn refuse_what_the_parameter_sets_do_not_allow() {
        let (sps, pps) = sets();
        let good = SliceHeader {
            pps_id: 4,
            active: [1; 2],
            ..SliceHeader::default()
        };
        let idr = SliceHeader {
            idr: Some(0),
            reference: true,
            ..good.clone()
        };
        let mut w = BitWriter::default();
        for bad in [
            SliceHeader {
                first_mb: 400,
                ..good.clone()
            },
            SliceHeader {
                frame_num: 512,
                ..good.clone()
            },
            SliceHeader {
                qp: 52,
                ..good.clone()
            },
            SliceHeader {
                active: [17, 1],
                ..good.clone()
            },
            idr.clone(),
            SliceHeader {
                pps_id: 0,
                ..good.clone()
            },
        ] {
            assert_eq!(bad.write(&mut w, &sps, &pps), Err(Error::Range), "{bad:?}");
        }
        assert_eq!(w.bit_len(), 0);
        let read = |unit, code| {
            let mut w = BitWriter::default();
            w.ue(0);
            w.ue(code);
            w.ue(4);
            let bytes = w.finish_rbsp();
            let mut r = BitReader::new(&bytes);
            SliceHeader::read(unit, &mut r, |_| None)
        };
        assert_eq!(read(0x21, 0), Err(Error::MissingParameterSet));
        assert_eq!(
            read(0x21, 3),
            Err(Error::Unsupported(Feature::SwitchingSlices))
        );
        assert_eq!(
            read(0x22, 0),
            Err(Error::Unsupported(Feature::DataPartitions))
        );
        assert_eq!(read(0x05, 2), Err(Error::InvalidNal));
        assert_eq!(read(0x67, 2), Err(Error::InvalidNal));
    }
}

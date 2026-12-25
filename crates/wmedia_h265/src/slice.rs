//! Slice segment headers.
use crate::{Bits, Error, Pps, ReferenceSet, Sps, nal, ue, ue8};

/// Kind of prediction in a slice.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SliceKind {
    /// One or two references per block.
    B,
    /// One reference per block.
    P,
    /// No references.
    #[default]
    I,
}

/// The part of a slice segment header (clause 7.4.7.1) that tells which
/// pictures the slice needs. The rest is for the decoding of the samples.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SliceHeader {
    /// first_slice_segment_in_pic_flag.
    pub first: bool,
    /// no_output_of_prior_pics_flag.
    pub discard_earlier: bool,
    /// slice_pic_parameter_set_id.
    pub pps_id: u8,
    /// The slice continues the one before. All fields below except the address
    /// are those of that slice and not set here.
    pub dependent: bool,
    /// First coding tree block.
    pub address: u32,
    /// Kind of prediction.
    pub kind: SliceKind,
    /// The picture is for display.
    pub output: bool,
    /// Low bits of the picture order count.
    pub order_lsb: u32,
    /// Short-term references.
    pub short_term: ReferenceSet,
    /// Bits of a reference set in this header. Zero if the sequence parameter
    /// set has it.
    pub short_term_bits: u16,
    /// Size of the set that the one in this header was predicted from.
    pub short_term_base: u8,
    /// Long-term references.
    pub long_term: Vec<LongTerm>,
    /// Pictures in each reference list.
    pub active: [u8; 2],
    /// Positions of the entries of a list, if they are not in the usual order.
    pub entries: [Option<Vec<u8>>; 2],
}

/// A long-term reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LongTerm {
    /// Low bits of the picture order count.
    pub order_lsb: u32,
    /// How often the low bits overflowed since. None if the low bits are
    /// enough to find the picture.
    pub cycles: Option<u32>,
    /// The current picture can refer to it, not only later ones.
    pub used: bool,
}

impl SliceHeader {
    /// Read from the payload of a unit. `sets` finds parameter sets by the ID
    /// of the picture parameter set.
    pub fn read<'a>(
        nal: nal::Header,
        bits: &mut Bits<'_>,
        sets: impl FnOnce(u8) -> Option<(&'a Sps, &'a Pps)>,
    ) -> Result<Self, Error> {
        let mut header = Self {
            first: bits.flag()?,
            discard_earlier: nal.is_random_access() && bits.flag()?,
            pps_id: ue8(bits, 63)?,
            output: true,
            ..Self::default()
        };
        let (sps, pps) = sets(header.pps_id).ok_or(Error::MissingParameterSet)?;
        let size = sps.tree_blocks();
        if !header.first {
            header.dependent = pps.dependent_slices && bits.flag()?;
            header.address = index(bits, size[0] * size[1])?;
            if header.address == 0 || header.address >= size[0] * size[1] {
                return Err(Error::Range);
            }
        }
        if let Some(tiles) = &pps.tiles {
            header.address = tiles.position(size, header.address).ok_or(Error::Range)?;
        }
        if header.dependent {
            return Ok(header);
        }
        bits.skip(pps.extra_header_bits.into())?;
        header.kind = match bits.ue()? {
            0 => SliceKind::B,
            1 => SliceKind::P,
            2 => SliceKind::I,
            _ => return Err(Error::Range),
        };
        if pps.output_flag {
            header.output = bits.flag()?;
        }
        if sps.separate_planes {
            bits.skip(2)?;
        }
        if !nal.is_idr() {
            header.read_references(bits, sps)?;
        }
        if sps.adaptive_offset {
            bits.skip(if sps.chroma_format == 0 { 1 } else { 2 })?;
        }
        header.read_lists(bits, pps)?;
        Ok(header)
    }

    fn read_references(&mut self, bits: &mut Bits<'_>, sps: &Sps) -> Result<(), Error> {
        self.order_lsb = bits.bits(sps.order_bits)?;
        let sets = &sps.reference_sets;
        if bits.flag()? {
            let at = index(bits, sets.len() as u32)? as usize;
            self.short_term = sets.get(at).ok_or(Error::Range)?.clone();
        } else {
            let start = bits.position();
            (self.short_term, self.short_term_base) = ReferenceSet::read(bits, sets, true)?;
            self.short_term_bits = (bits.position() - start) as u16;
        }
        if let Some(candidates) = &sps.long_term {
            let known = if candidates.is_empty() {
                0
            } else {
                ue(bits, 16)?
            };
            let count = known + ue(bits, 16)?;
            let mut cycles = 0;
            for i in 0..count {
                let (order_lsb, used) = if i < known {
                    let at = index(bits, candidates.len() as u32)? as usize;
                    let candidate = candidates.get(at).ok_or(Error::Range)?;
                    (candidate.order_lsb, candidate.used)
                } else {
                    (bits.bits(sps.order_bits)?, bits.flag()?)
                };
                if i == known {
                    cycles = 0;
                }
                let exact = bits.flag()?;
                if exact {
                    cycles += ue(bits, 1 << 28)?;
                }
                self.long_term.push(LongTerm {
                    order_lsb,
                    cycles: exact.then_some(cycles),
                    used,
                });
            }
        }
        if sps.temporal_motion {
            bits.skip(1)?;
        }
        // The current picture is in memory too.
        if self.short_term.len() + self.long_term.len() >= sps.buffering.pictures.into() {
            return Err(Error::Range);
        }
        Ok(())
    }

    fn read_lists(&mut self, bits: &mut Bits<'_>, pps: &Pps) -> Result<(), Error> {
        let lists = self.lists();
        if lists == 0 {
            return Ok(());
        }
        let change = bits.flag()?;
        for (active, usual) in self.active.iter_mut().zip(pps.active).take(lists) {
            *active = if change { ue8(bits, 14)? + 1 } else { usual };
        }
        let total = self.references();
        if pps.list_changes && total > 1 {
            for (entries, active) in self.entries.iter_mut().zip(self.active).take(lists) {
                if bits.flag()? {
                    let read = (0..active).map(|_| Ok(index(bits, total)? as u8));
                    *entries = Some(read.collect::<Result<_, Error>>()?);
                }
            }
        }
        Ok(())
    }

    /// Number of reference lists.
    pub fn lists(&self) -> usize {
        match self.kind {
            SliceKind::I => 0,
            SliceKind::P => 1,
            SliceKind::B => 2,
        }
    }

    /// Number of pictures that this one can refer to.
    pub fn references(&self) -> u32 {
        let short = self.short_term.before.iter().chain(&self.short_term.after);
        let short = short.filter(|reference| reference.used).count();
        let long = self.long_term.iter().filter(|r| r.used).count();
        (short + long) as u32
    }
}

// An index with as many bits as `count` values need.
fn index(bits: &mut Bits<'_>, count: u32) -> Result<u32, Error> {
    Ok(bits.bits(count.next_power_of_two().trailing_zeros() as u8)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmedia_h264::bits::BitWriter;

    const TRAILING: nal::Header = nal::Header {
        kind: 1,
        layer: 0,
        temporal: 0,
    };

    fn sets() -> (Sps, Pps) {
        let sps = Sps::read(&crate::sps::tests::unit(176, 8, false)).unwrap();
        let pps = Pps::read(&crate::pps::tests::unit(9, false)).unwrap();
        (sps, pps)
    }

    #[test]
    fn references_are_read() {
        let (mut sps, pps) = sets();
        sps.long_term = Some(Vec::new());
        let mut w = BitWriter::default();
        w.flag(true);
        w.ue(9);
        // A B slice with a set of its own: the first one moved back.
        w.ue(0);
        w.bits(77, 8).unwrap();
        w.flag(false);
        w.flag(true);
        w.ue(1);
        w.flag(true);
        w.ue(0);
        for used in [true, false, false, false] {
            w.flag(used);
            if !used {
                w.flag(false);
            }
        }
        // One long-term reference with all of its bits.
        w.ue(1);
        w.bits(5, 8).unwrap();
        w.flag(true);
        w.flag(true);
        w.ue(3);
        w.flag(true);
        // Offset filter, then lists with one entry each.
        w.bits(3, 2).unwrap();
        w.flag(true);
        w.ue(0);
        w.ue(0);
        w.flag(true);
        w.bits(1, 1).unwrap();
        w.flag(false);
        let data = w.finish_rbsp();
        let read = |data: &[u8]| {
            SliceHeader::read(TRAILING, &mut Bits::new(data), |id| {
                (id == 9).then_some((&sps, &pps))
            })
        };
        let header = read(&data).unwrap();
        assert_eq!((header.kind, header.order_lsb), (SliceKind::B, 77));
        assert_eq!((header.short_term_bits, header.short_term_base), (13, 3));
        assert_eq!(header.short_term.before[0].distance, -2);
        let long = LongTerm {
            order_lsb: 5,
            cycles: Some(3),
            used: true,
        };
        assert_eq!(header.long_term, [long]);
        assert_eq!((header.references(), header.active), (2, [1, 1]));
        assert_eq!(header.entries, [Some(vec![1]), None]);
        for end in 0..data.len() - 1 {
            assert!(read(&data[..end]).is_err());
        }
    }

    #[test]
    fn dependent_slices_have_only_an_address() {
        let (sps, pps) = sets();
        let mut w = BitWriter::default();
        w.flag(false);
        w.ue(9);
        w.flag(true);
        w.bits(8, 4).unwrap();
        let read = |data: Vec<u8>| {
            SliceHeader::read(TRAILING, &mut Bits::new(&data), |_| Some((&sps, &pps)))
        };
        let header = read(w.finish_rbsp()).unwrap();
        assert!(header.dependent && header.address == 8);
        // There are nine blocks.
        let mut w = BitWriter::default();
        w.flag(false);
        w.ue(9);
        w.flag(true);
        w.bits(9, 4).unwrap();
        assert_eq!(read(w.finish_rbsp()), Err(Error::Range));
    }
}

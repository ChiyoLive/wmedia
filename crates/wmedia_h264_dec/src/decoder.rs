//! Decoding of access units into pictures.
use crate::{
    cabac::Cabac,
    cavlc::Cavlc,
    deblock::deblock_row,
    macroblock::{Cursor, Kind, Syntax, decode_row},
    picture::{Info, Layout, Picture, Pool},
    reconstruct::{Target, conceal_row, reconstruct_row},
    slice::{Entropy, Scales, Slice},
};
use std::sync::Arc;
use wmedia_core::Timestamp;
use wmedia_dsp::h264::{BlockFns, DspFns};
use wmedia_h264::{
    Error, Feature, ParameterStore, Pictures, Pps, SliceHeader, SliceKind, Sps, Started,
    bits::BitReader, nal, recovery_point,
};

// The largest frame of any level (table A-1).
const MOST_MACROBLOCKS: usize = 139_264;

/// What the container says about an access unit.
#[derive(Clone, Copy)]
pub(crate) struct Unit {
    pub pts: Option<Timestamp>,
    pub random_access: bool,
}

struct Current {
    header: SliceHeader,
    started: Started,
    picture: Picture,
    slices: Vec<Slice>,
    // Rows that are reconstructed.
    rows: usize,
    // Macroblock behind the last slice.
    next: usize,
    // Prediction from pictures that are damaged themselves.
    inherited: bool,
}

pub(crate) struct Pipeline {
    kernels: &'static BlockFns,
    filters: &'static DspFns,
    sets: ParameterStore,
    scales: Vec<(Arc<Pps>, Arc<Scales>)>,
    pool: Arc<Pool>,
    pictures: Pictures<Arc<Picture>>,
    // Replacement for whatever is lost next.
    last: Option<Arc<Picture>>,
    syntax: Syntax,
    current: Option<Current>,
    // Whether there was a picture where decoding can start.
    running: bool,
    // recovery_frame_cnt before the next picture.
    recovery: Option<u16>,
    // frame_num from which on the damage of older pictures is repaired.
    repaired: Option<u16>,
    raw: Vec<u8>,
}

impl Pipeline {
    pub fn new() -> Self {
        Self {
            kernels: BlockFns::detect(),
            filters: DspFns::detect(),
            sets: ParameterStore::default(),
            scales: Vec::new(),
            pool: Arc::default(),
            pictures: Pictures::default(),
            last: None,
            syntax: Syntax::default(),
            current: None,
            running: false,
            recovery: None,
            repaired: None,
            raw: Vec::new(),
        }
    }

    /// Forget all pictures, but not the parameter sets.
    pub fn reset(&mut self) {
        self.pictures.clear();
        self.current = None;
        self.last = None;
        self.running = false;
        self.recovery = None;
        self.repaired = None;
    }

    pub fn insert_set(&mut self, unit: &[u8]) -> Result<bool, Error> {
        self.sets.insert(unit)
    }

    /// Decode one NAL unit. Damage is not an error, but shows in the picture.
    pub fn unit(
        &mut self,
        unit: &[u8],
        info: &mut Unit,
        output: &mut impl FnMut(Arc<Picture>),
    ) -> Result<(), Error> {
        let Some((&header, payload)) = unit.split_first() else {
            return Ok(());
        };
        match header & 31 {
            1..=5 => {
                let mut raw = std::mem::take(&mut self.raw);
                nal::unescape_into(payload, &mut raw);
                let result = self.slice(header, &raw, info, output);
                self.raw = raw;
                result
            }
            6 => {
                if let Some(count) = recovery_point(unit) {
                    self.end_picture(output);
                    self.recovery = Some(count);
                }
                Ok(())
            }
            7 | 8 => {
                self.end_picture(output);
                // A damaged set shows when a slice refers to it.
                let _ = self.sets.insert(unit);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn slice(
        &mut self,
        unit: u8,
        raw: &[u8],
        info: &mut Unit,
        output: &mut impl FnMut(Arc<Picture>),
    ) -> Result<(), Error> {
        let mut bits = BitReader::new(raw);
        let mut found = Err(Error::MissingParameterSet);
        let sets = &self.sets;
        let header = SliceHeader::read(unit, &mut bits, |id| {
            found = sets.get(id);
            found.as_ref().ok().map(|(sps, pps)| (&***sps, &***pps))
        });
        let header = match (header, &found) {
            (Ok(header), _) => header,
            (Err(e @ Error::Unsupported(_)), _) => return Err(e),
            // Without its sets, a stream can only be joined later.
            (Err(Error::MissingParameterSet), Err(e)) => {
                let starts = unit & 31 == 5 || info.random_access;
                return if self.running || starts {
                    Err(*e)
                } else {
                    Ok(())
                };
            }
            (Err(_), _) => return Ok(()),
        };
        let (sps, pps) = found?;
        let (sps, pps) = (sps.clone(), pps.clone());
        sps.require_basic()?;
        if header.redundant > 0 {
            return Ok(());
        }
        let new = self
            .current
            .as_ref()
            .is_none_or(|c| header.starts_picture(&c.header));
        if new {
            self.end_picture(output);
            if !self.running {
                let intra = header.kind == SliceKind::I && header.first_mb == 0;
                let starts = header.idr.is_some() || self.recovery.is_some() || info.random_access;
                if !starts && !intra {
                    return Ok(());
                }
            }
            self.start_picture(&header, &sps, info, output)?;
        }
        self.decode(header, &sps, &pps, bits)
    }

    fn start_picture(
        &mut self,
        header: &SliceHeader,
        sps: &Sps,
        info: &mut Unit,
        output: &mut impl FnMut(Arc<Picture>),
    ) -> Result<(), Error> {
        let size = sps.size().ok_or(Error::Range)?;
        let layout = Layout {
            width: sps.width_mbs as usize,
            height: sps.height_mbs() as usize,
        };
        if layout.len() > MOST_MACROBLOCKS {
            return Err(Error::Range);
        }
        if layout != self.pool.layout() {
            self.pictures.flush(&mut *output);
            self.pictures.clear();
            self.last = None;
            self.pool = Pool::new(layout);
        }
        let started = self.pictures.start(header, sps)?;
        self.running = true;
        if let Some(count) = self.recovery.take() {
            let modulus = 1u32 << sps.frame_num_bits;
            let target = (u32::from(header.frame_num) + u32::from(count)) % modulus;
            self.repaired = Some(target as u16);
        }
        self.syntax.reset(layout.width, layout.height);
        self.current = Some(Current {
            header: header.clone(),
            started,
            // The time belongs to the first picture of the packet.
            picture: self.pool.take(Info::new(sps, size, info.pts.take())),
            slices: Vec::new(),
            rows: 0,
            next: 0,
            inherited: false,
        });
        Ok(())
    }

    fn decode(
        &mut self,
        header: SliceHeader,
        sps: &Sps,
        pps: &Arc<Pps>,
        bits: BitReader<'_>,
    ) -> Result<(), Error> {
        let scales = self.scales(sps, pps);
        let Some(current) = &mut self.current else {
            return Ok(());
        };
        let first = header.first_mb as usize;
        let Some(mb) = self.syntax.mbs.get(first) else {
            current.picture.info.damaged = true;
            return Ok(());
        };
        if first < current.next {
            // A repeated slice adds nothing. Only the Baseline profile allows
            // slices in any order.
            if mb.kind == Kind::Lost {
                if sps.profile == 66 && sps.constraints & 0x40 == 0 {
                    return Err(Error::Unsupported(Feature::SliceOrder));
                }
                current.picture.info.damaged = true;
            }
            return Ok(());
        }
        let order = current.started.order;
        let lists = self.pictures.lists(&header, order);
        let numbers = &mut current.picture.buffers.motion.numbers;
        let slice = Slice::new(&header, sps, pps, lists, order, scales, numbers);
        let number = u16::try_from(current.slices.len() + 1);
        let (Ok(slice), Ok(number)) = (slice, number) else {
            current.picture.info.damaged = true;
            return Ok(());
        };
        current.slices.push(slice);
        self.advance(first / self.pool.layout().width);
        if pps.cabac {
            let init = (header.kind != SliceKind::I).then_some(header.cabac_init);
            let Some(data) = bits.rest() else {
                return Ok(());
            };
            self.rows(Cabac::new(data, init, header.qp as u8), number);
        } else {
            self.rows(Cavlc::new(bits), number);
        }
        Ok(())
    }

    fn scales(&mut self, sps: &Sps, pps: &Arc<Pps>) -> Arc<Scales> {
        if let Some((_, scales)) = self.scales.iter().find(|(p, _)| Arc::ptr_eq(p, pps)) {
            return scales.clone();
        }
        // Sets that changed leave their old values behind.
        if self.scales.len() >= 8 {
            self.scales.clear();
        }
        let scales = Arc::new(Scales::new(sps, pps));
        self.scales.push((pps.clone(), scales.clone()));
        scales
    }

    // Decode the last slice. An error ends it, and the rest stays lost.
    fn rows<E: Entropy>(&mut self, mut entropy: E, number: u16) {
        let width = self.syntax.width;
        let Some(slice) = self.current.as_ref().and_then(|c| c.slices.last()) else {
            return;
        };
        let mut cursor = Cursor::new(slice, number);
        loop {
            let Some(current) = &mut self.current else {
                return;
            };
            let Some(slice) = current.slices.last() else {
                return;
            };
            let motion = &mut current.picture.buffers.motion;
            let ended = decode_row(slice, &mut entropy, &mut cursor, &mut self.syntax, motion);
            current.next = cursor.mb;
            self.advance(cursor.mb / width);
            if !matches!(ended, Ok(false)) {
                return;
            }
        }
    }

    // Reconstruct all rows before `end`, whose syntax is complete.
    fn advance(&mut self, end: usize) {
        let Some(current) = &mut self.current else {
            return;
        };
        if current.rows >= end {
            return;
        }
        let layout = self.pool.layout();
        for row in current.rows..end {
            let buffers = &mut current.picture.buffers;
            let mut target = Target {
                planes: &mut buffers.planes,
                layout,
                kernels: self.kernels,
                inherited: false,
                second: [0; 256],
            };
            let last = self.last.as_deref();
            let lost = conceal_row(&mut target, &self.syntax, &mut buffers.motion, last, row);
            let motion = &buffers.motion;
            reconstruct_row(&mut target, &self.syntax, &current.slices, motion, row);
            current.inherited |= target.inherited;
            current.picture.info.damaged |= lost;
            // The last row has none below it that needs the original samples.
            let ready = (row > 0).then(|| row - 1).into_iter();
            for row in ready.chain((row + 1 == layout.height).then_some(row)) {
                deblock_row(
                    self.filters,
                    buffers,
                    layout,
                    &self.syntax.mbs,
                    &current.slices,
                    row,
                );
            }
        }
        current.rows = end;
        self.syntax.blocks.clear();
    }

    /// Complete the picture that is being decoded, if any.
    pub fn end_picture(&mut self, output: &mut impl FnMut(Arc<Picture>)) {
        let layout = self.pool.layout();
        self.advance(layout.height);
        let Some(mut current) = self.current.take() else {
            return;
        };
        let number = current.header.frame_num;
        let info = &mut current.picture.info;
        if info.damaged {
            // New damage may lie in what was already repaired.
            self.repaired = None;
        }
        if self.repaired == Some(number) {
            self.repaired = None;
        } else {
            info.damaged |= current.inherited;
        }
        // The slices keep reference pictures alive.
        drop(current.slices);
        let picture = Arc::new(current.picture);
        self.last = Some(picture.clone());
        self.pictures
            .finish(&current.header, current.started, picture, output);
    }

    /// Complete the last picture and output everything.
    pub fn flush(&mut self, output: &mut impl FnMut(Arc<Picture>)) {
        self.end_picture(output);
        self.pictures.flush(&mut *output);
        self.reset();
    }
}

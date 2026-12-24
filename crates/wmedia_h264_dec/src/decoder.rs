//! Decoding of access units into pictures.
use crate::{
    job::{Data, Job, Position, Runner},
    picture::{Info, Layout, Picture, Pool},
    slice::{Scales, Slice},
};
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
    task::Waker,
    time::Duration,
};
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

// Slices of the picture that the packets describe now.
struct Current {
    header: SliceHeader,
    started: Started,
    info: Info,
    slices: Vec<Slice>,
    data: Vec<Data>,
    // Pictures that the slices refer to, with their IDs.
    references: Vec<(u32, Arc<Picture>)>,
    // A slice was not usable.
    damaged: bool,
    repaired_at: Option<u16>,
}

// A picture whose damage is not known yet, in decoding order.
struct Running {
    picture: Arc<Picture>,
    references: Vec<Arc<Picture>>,
    number: u16,
    damaged: bool,
    // A recovery point promises right pictures from this frame_num on.
    repaired_at: Option<u16>,
}

pub(crate) struct Pipeline {
    kernels: &'static BlockFns,
    filters: &'static DspFns,
    runner: Runner,
    // Pictures that may be incomplete at once.
    depth: usize,
    sets: ParameterStore,
    scales: Vec<(Arc<Pps>, Arc<Scales>)>,
    pool: Arc<Pool>,
    pictures: Pictures<Arc<Picture>>,
    // Replacement for whatever is lost next.
    last: Option<Arc<Picture>>,
    current: Option<Current>,
    running: VecDeque<Running>,
    ready: VecDeque<Arc<Picture>>,
    // Whether there was a picture where decoding can start.
    started: bool,
    // recovery_frame_cnt before the next picture.
    recovery: Option<u16>,
    // frame_num from which on the damage of older pictures is repaired.
    repaired: Option<u16>,
    raw: Vec<u8>,
}

impl Pipeline {
    pub fn new(runner: Runner, depth: usize) -> Self {
        Self {
            kernels: BlockFns::detect(),
            filters: DspFns::detect(),
            runner,
            depth,
            sets: ParameterStore::default(),
            scales: Vec::new(),
            pool: Arc::default(),
            pictures: Pictures::default(),
            last: None,
            current: None,
            running: VecDeque::new(),
            ready: VecDeque::new(),
            started: false,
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
        // Jobs that still run keep what they need.
        self.running.clear();
        self.ready.clear();
        self.started = false;
        self.recovery = None;
        self.repaired = None;
    }

    pub fn insert_set(&mut self, unit: &[u8]) -> Result<bool, Error> {
        self.sets.insert(unit)
    }

    /// Decode one NAL unit. Damage is not an error, but shows in the picture.
    pub fn unit(&mut self, unit: &[u8], info: &mut Unit) -> Result<(), Error> {
        let Some((&header, payload)) = unit.split_first() else {
            return Ok(());
        };
        match header & 31 {
            1..=5 => {
                let mut raw = std::mem::take(&mut self.raw);
                nal::unescape_into(payload, &mut raw);
                let result = self.slice(header, &raw, info);
                self.raw = raw;
                result
            }
            6 => {
                if let Some(count) = recovery_point(unit) {
                    self.end_picture();
                    self.recovery = Some(count);
                }
                Ok(())
            }
            7 | 8 => {
                self.end_picture();
                // A damaged set shows when a slice refers to it.
                let _ = self.sets.insert(unit);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn slice(&mut self, unit: u8, raw: &[u8], info: &mut Unit) -> Result<(), Error> {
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
                return if self.started || starts {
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
            self.end_picture();
            if !self.started {
                let intra = header.kind == SliceKind::I && header.first_mb == 0;
                let starts = header.idr.is_some() || self.recovery.is_some() || info.random_access;
                if !starts && !intra {
                    return Ok(());
                }
            }
            self.start_picture(&header, &sps, info)?;
        }
        self.add_slice(&header, &sps, &pps, raw, bits.position())
    }

    fn start_picture(
        &mut self,
        header: &SliceHeader,
        sps: &Sps,
        info: &mut Unit,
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
            let ready = &mut self.ready;
            self.pictures.flush(|picture| ready.push_back(picture));
            self.pictures.clear();
            self.last = None;
            self.pool = Pool::new(layout);
        }
        let started = self.pictures.start(header, sps)?;
        self.started = true;
        let repaired_at = self.recovery.take().map(|count| {
            let modulus = 1u32 << sps.frame_num_bits;
            ((u32::from(header.frame_num) + u32::from(count)) % modulus) as u16
        });
        self.current = Some(Current {
            header: header.clone(),
            started,
            // The time belongs to the first picture of the packet.
            info: Info::new(sps, size, info.pts.take()),
            slices: Vec::new(),
            data: Vec::new(),
            references: Vec::new(),
            damaged: false,
            repaired_at,
        });
        Ok(())
    }

    fn add_slice(
        &mut self,
        header: &SliceHeader,
        sps: &Sps,
        pps: &Arc<Pps>,
        raw: &[u8],
        position: usize,
    ) -> Result<(), Error> {
        let scales = self.scales(sps, pps);
        let macroblocks = self.pool.layout().len();
        let Some(current) = &mut self.current else {
            return Ok(());
        };
        let first = header.first_mb as usize;
        let known = |s: &Slice| s.first_mb == first;
        if current.slices.last().is_some_and(|s| first <= s.first_mb) {
            // A repeated slice adds nothing. Only the Baseline profile allows
            // slices in any order.
            if !current.slices.iter().any(known) {
                if sps.profile == 66 && sps.constraints & 0x40 == 0 {
                    return Err(Error::Unsupported(Feature::SliceOrder));
                }
                current.damaged = true;
            }
            return Ok(());
        }
        let order = current.started.order;
        let slice = Slice::new(
            header,
            sps,
            pps,
            self.pictures.lists(header, order),
            order,
            scales,
            &mut current.references,
        );
        match slice {
            Ok(slice) if first < macroblocks => {
                current.slices.push(slice);
                current.data.push(Data {
                    bytes: raw.to_vec().into(),
                    header: position,
                });
            }
            _ => current.damaged = true,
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

    /// Start to decode the picture that the last packet described, if any.
    pub fn end_picture(&mut self) {
        let Some(current) = self.current.take() else {
            return;
        };
        // Only a damaged packet can have more pictures than there is room for.
        while self.busy() {
            self.resolve();
        }
        let layout = self.pool.layout();
        let (planes, motion) = self.pool.take();
        let info = current.info;
        let (numbers, references): (_, Vec<_>) = current.references.into_iter().unzip();
        let picture = Picture::new(&self.pool, &planes, &motion, info, numbers);
        let last = self.last.replace(picture.clone());
        self.runner.run(Box::new(Job {
            planes,
            motion,
            picture: picture.clone(),
            layout,
            slices: current.slices,
            data: current.data,
            references: references.clone(),
            last,
            syntax: self.pool.syntax(),
            kernels: self.kernels,
            filters: self.filters,
            runner: self.runner.clone(),
            progress: Position::default(),
        }));
        self.running.push_back(Running {
            picture: picture.clone(),
            references,
            number: current.header.frame_num,
            damaged: current.damaged,
            repaired_at: current.repaired_at,
        });
        let ready = &mut self.ready;
        self.pictures
            .finish(&current.header, current.started, picture, |picture| {
                ready.push_back(picture);
            });
    }

    fn incomplete(&self) -> usize {
        let running = self.running.iter();
        running.filter(|r| !r.picture.is_complete()).count()
    }

    // Wait for the oldest picture and find out whether it is damaged.
    fn resolve(&mut self) {
        let Some(running) = self.running.pop_front() else {
            return;
        };
        self.runner.wait(&running.picture, Duration::MAX);
        let outcome = running.picture.outcome().unwrap_or_default();
        if running.repaired_at.is_some() {
            self.repaired = running.repaired_at;
        }
        let mut damaged = outcome.lost || running.damaged;
        if damaged {
            // This may lie in what was already repaired.
            self.repaired = None;
        }
        if self.repaired == Some(running.number) {
            self.repaired = None;
        } else {
            let used = running.references.iter().zip(&outcome.used);
            damaged |= outcome.missing
                || used
                    .into_iter()
                    .any(|(r, &used)| used && r.damaged.load(Ordering::Relaxed));
        }
        running.picture.damaged.store(damaged, Ordering::Relaxed);
    }

    /// Whether pictures have to be received or completed before more can be
    /// decoded.
    pub fn full(&self) -> bool {
        self.ready.len() > self.depth || self.busy()
    }

    // As many pictures are incomplete as there may be.
    fn busy(&self) -> bool {
        self.incomplete() >= self.depth.max(1)
    }

    /// The incomplete picture that the application has to wait for, if there
    /// is one.
    pub fn pending(&self) -> Option<&Picture> {
        let blocking = match self.ready.front() {
            // Damage passes from picture to picture in decoding order.
            Some(next) => {
                let is_next = |r: &Running| Arc::ptr_eq(&r.picture, next);
                self.running.iter().position(is_next).map_or(0, |at| at + 1)
            }
            None if self.busy() => self.running.len(),
            None => 0,
        };
        let mut pictures = self.running.iter().take(blocking).map(|r| &*r.picture);
        pictures.find(|p| !p.is_complete())
    }

    /// Wait for a picture. Returns false when the time is over.
    pub fn wait(&self, picture: &Picture, limit: Duration) -> bool {
        self.runner.wait(picture, limit)
    }

    /// Whether [receive](Self::receive) has a picture.
    pub fn is_ready(&self) -> bool {
        !self.ready.is_empty()
    }

    /// The next picture in display order. Does not block if none is
    /// [pending](Self::pending).
    pub fn receive(&mut self) -> Option<Arc<Picture>> {
        let next = self.ready.pop_front()?;
        let is_next = |r: &Running| Arc::ptr_eq(&r.picture, &next);
        if let Some(at) = self.running.iter().position(is_next) {
            for _ in 0..=at {
                self.resolve();
            }
        }
        Some(next)
    }

    /// Call this waker whenever a thread completes a picture.
    pub fn listen(&self, waker: &Waker) {
        self.runner.listener.set(waker);
    }

    /// Complete the last picture and queue everything.
    pub fn flush(&mut self) {
        self.end_picture();
        let ready = &mut self.ready;
        self.pictures.flush(|picture| ready.push_back(picture));
        self.pictures.clear();
        self.last = None;
        self.started = false;
    }
}

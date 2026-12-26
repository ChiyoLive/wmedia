//! Everything that decoding needs besides the pictures themselves.
//!
//! [Pipeline] takes packets and returns pictures in display order. It handles
//! framing, parameter sets, the start of decoding, reference pictures and the
//! consequences of lost data. A [Backend] decodes the single pictures, on the
//! processor or on a device. So all decoders behave alike.
use crate::{
    ANNEX_B, Error, Feature, H264, Kept, LENGTH_PREFIXED, ParameterStore, Pictures, Pps, Reference,
    SliceHeader, SliceKind, Sps, Started, avc::AvcRecord, bits::BitReader, nal, recovery_point,
};
use std::{sync::Arc, time::Duration};
use wmedia_core::{
    Codec, Output, Packet, StreamDesc, SubmitError, Timestamp, Video,
    decode::{self, Decoded, Handle, Info, Queue, Work},
};

// The largest frame of any level (table A-1).
const MOST_MACROBLOCKS: u32 = 139_264;

/// Decodes single pictures. It gets the slices of a picture one after the
/// other and then [submit](decode::Backend::submit).
pub trait Backend: decode::Backend<Error: From<Error>> {
    /// Whether the memory of the pictures suits this parameter set.
    fn fits(&self, sps: &Sps) -> bool;

    /// Prepare for pictures of another kind. Nothing refers to earlier ones.
    fn configure(&mut self, sps: &Sps) -> Result<(), Self::Error>;

    /// Begin a picture. Its slices follow.
    fn start(&mut self, _start: Start<'_, Self::Picture>) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Add a slice to the current picture. Returns false if it is not usable.
    fn slice(&mut self, slice: Slice<'_, Self::Picture>) -> Result<bool, Self::Error>;
}

/// What all slices of a picture share. The header is that of the first one.
#[derive(Debug)]
pub struct Start<'a, P> {
    /// Slice header.
    pub header: &'a SliceHeader,
    /// Active sequence parameter set.
    pub sps: &'a Arc<Sps>,
    /// Active picture parameter set.
    pub pps: &'a Arc<Pps>,
    /// Picture order counts of the top and bottom field.
    pub fields: [i32; 2],
    /// All reference pictures, also those that no slice uses.
    pub references: Vec<Kept<P>>,
}

/// A slice and everything that its decoding depends on.
#[derive(Debug)]
pub struct Slice<'a, P> {
    /// Slice header.
    pub header: &'a SliceHeader,
    /// Active sequence parameter set.
    pub sps: &'a Arc<Sps>,
    /// Active picture parameter set.
    pub pps: &'a Arc<Pps>,
    /// Pictures that the slice can predict from.
    pub lists: [Vec<Reference<P>>; 2],
    /// Picture order count of the current picture.
    pub order: i32,
    /// The NAL unit without its start code or length.
    pub unit: &'a [u8],
    /// The unit without its first byte and emulation prevention.
    pub data: &'a [u8],
    /// Length of the slice header in `data` in bits. With CABAC it includes
    /// the alignment.
    pub header_bits: usize,
}

/// Parameter sets in the description of a stream. Streams with start codes can
/// have them in the packets instead.
pub fn parameter_sets(stream: &StreamDesc<Video>) -> Result<ParameterStore, Error> {
    let mut sets = ParameterStore::default();
    insert_sets(&mut sets, stream)?;
    Ok(sets)
}

// Returns the number of bytes per length field, or none for start codes.
fn insert_sets(
    sets: &mut ParameterStore,
    stream: &StreamDesc<Video>,
) -> Result<Option<usize>, Error> {
    let data = &stream.codec.init_data;
    if stream.codec.framing != LENGTH_PREFIXED {
        for unit in nal::annex_b_units(data) {
            sets.insert(unit)?;
        }
        return Ok(None);
    }
    let record = AvcRecord::read(data)?;
    for unit in &record.units {
        sets.insert(unit)?;
    }
    Ok(Some(record.length_size))
}

// What the container says about an access unit.
struct Unit {
    pts: Option<Timestamp>,
    random_access: bool,
}

// The picture that the packets describe now.
struct Current<P> {
    header: SliceHeader,
    started: Started,
    info: Info,
    // First macroblocks of the slices.
    slices: Vec<u32>,
    // Pictures that the slices refer to, with their IDs.
    references: Vec<(u32, Handle<P>)>,
    // A slice was not usable.
    damaged: bool,
    recovers: bool,
}

/// Decoder without the part that decodes pictures. Its methods follow the
/// contract of [Decoder](wmedia_core::Decoder).
pub struct Pipeline<B: Backend> {
    backend: B,
    queue: Queue<B::Picture>,
    stream: Option<Arc<StreamDesc<Video>>>,
    // Bytes per length field, or none for start codes.
    length_size: Option<usize>,
    sets: ParameterStore,
    pictures: Pictures<Handle<B::Picture>>,
    current: Option<Current<B::Picture>>,
    // Whether there was a picture where decoding can start.
    started: bool,
    // recovery_frame_cnt before the next picture.
    recovery: Option<u16>,
    // frame_num from which on a recovery point promises right pictures.
    repaired: Option<u16>,
    raw: Vec<u8>,
}

impl<B: Backend> Pipeline<B> {
    /// Decode up to `depth` pictures at once. With zero each one is complete
    /// before the next.
    pub fn new(backend: B, depth: usize) -> Self {
        Self {
            backend,
            queue: Queue::new(depth),
            stream: None,
            length_size: None,
            sets: ParameterStore::default(),
            pictures: Pictures::default(),
            current: None,
            started: false,
            recovery: None,
            repaired: None,
            raw: Vec::new(),
        }
    }

    /// The part that decodes pictures.
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Decode one access unit.
    pub fn send(
        &mut self,
        packet: Packet<Video>,
    ) -> Result<(), SubmitError<Packet<Video>, B::Error>> {
        if self.queue.is_finished() {
            return Err(SubmitError::Finished(packet));
        }
        if !self.queue.accepts(&self.backend) {
            return Err(SubmitError::Full(packet));
        }
        let codec = &packet.stream.codec;
        if codec.codec != H264::ID || ![ANNEX_B, LENGTH_PREFIXED].contains(&codec.framing) {
            return Err(SubmitError::Unsupported(packet));
        }
        match self.decode(&packet) {
            Ok(()) => Ok(()),
            Err(error) => Err(SubmitError::Failed(packet, error)),
        }
    }

    /// The next picture in display order.
    pub fn receive(&mut self) -> Result<Output<Decoded<B::Picture>>, B::Error> {
        Ok(self.queue.receive(&self.backend))
    }

    /// Complete the last picture and queue everything.
    pub fn finish(&mut self) -> Result<(), B::Error> {
        if self.queue.is_finished() {
            return Ok(());
        }
        self.end_picture()?;
        self.release();
        self.backend.reset();
        self.started = false;
        self.queue.finish();
        Ok(())
    }

    /// Forget all pictures, but not the parameter sets.
    pub fn reset(&mut self) {
        self.pictures.clear();
        self.current = None;
        self.queue.reset();
        self.backend.reset();
        self.started = false;
        self.recovery = None;
        self.repaired = None;
    }

    /// Block until the next picture is ready. Returns false when the time is
    /// over, or at once when the decoder needs more input or has ended. If the
    /// application holds all memory, this waits for it to return some.
    pub fn wait(&self, limit: Duration) -> bool {
        self.queue.wait(&self.backend, limit)
    }

    fn configure(&mut self, stream: &Arc<StreamDesc<Video>>) -> Result<(), Error> {
        let same = |old: &Arc<_>| Arc::ptr_eq(old, stream) || old == stream;
        if self.stream.as_ref().is_some_and(same) {
            return Ok(());
        }
        self.length_size = insert_sets(&mut self.sets, stream)?;
        self.stream = Some(stream.clone());
        Ok(())
    }

    fn decode(&mut self, packet: &Packet<Video>) -> Result<(), B::Error> {
        self.configure(&packet.stream)?;
        let mut info = Unit {
            pts: packet.timing.pts.map(|ticks| Timestamp {
                ticks,
                time_base: packet.stream.time_base,
            }),
            random_access: packet.flags.random_access,
        };
        let length_size = self.length_size;
        let mut decode = |unit: &[u8]| self.unit(unit, &mut info);
        match length_size {
            Some(size) => nal::length_prefixed_units(&packet.data, size).try_for_each(&mut decode),
            None => nal::annex_b_units(&packet.data).try_for_each(&mut decode),
        }?;
        // Nothing else belongs to this picture, so it need not wait.
        self.end_picture()
    }

    // Decode one NAL unit. Damage is not an error, but shows in the picture.
    fn unit(&mut self, unit: &[u8], info: &mut Unit) -> Result<(), B::Error> {
        let Some((&header, payload)) = unit.split_first() else {
            return Ok(());
        };
        match header & 31 {
            1..=5 => {
                let mut raw = std::mem::take(&mut self.raw);
                nal::unescape_into(payload, &mut raw);
                let result = self.slice(unit, &raw, info);
                self.raw = raw;
                result
            }
            6 => {
                if let Some(count) = recovery_point(unit) {
                    self.end_picture()?;
                    self.recovery = Some(count);
                }
                Ok(())
            }
            7 | 8 => {
                self.end_picture()?;
                // A damaged set shows when a slice refers to it.
                let _ = self.sets.insert(unit);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn slice(&mut self, unit: &[u8], raw: &[u8], info: &mut Unit) -> Result<(), B::Error> {
        let mut bits = BitReader::new(raw);
        let mut found = Err(Error::MissingParameterSet);
        let sets = &self.sets;
        let header = SliceHeader::read(unit[0], &mut bits, |id| {
            found = sets.get(id);
            found.as_ref().ok().map(|(sps, pps)| (&***sps, &***pps))
        });
        let header = match (header, &found) {
            (Ok(header), _) => header,
            (Err(e @ Error::Unsupported(_)), _) => return Err(e.into()),
            // Without its sets, a stream can only be joined later.
            (Err(Error::MissingParameterSet), Err(e)) => {
                let starts = unit[0] & 31 == 5 || info.random_access;
                return if self.started || starts {
                    Err((*e).into())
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
            self.end_picture()?;
            if !self.started {
                let intra = header.kind == SliceKind::I && header.first_mb == 0;
                let starts = header.idr.is_some() || self.recovery.is_some() || info.random_access;
                if !starts && !intra {
                    return Ok(());
                }
            }
            self.start_picture(&header, &sps, &pps, info)?;
        }
        self.add_slice(&header, &sps, &pps, [unit, raw], bits.position())
    }

    fn start_picture(
        &mut self,
        header: &SliceHeader,
        sps: &Arc<Sps>,
        pps: &Arc<Pps>,
        info: &mut Unit,
    ) -> Result<(), B::Error> {
        let size = sps.size().ok_or(Error::Range)?;
        if sps.width_mbs.saturating_mul(sps.height_mbs()) > MOST_MACROBLOCKS {
            return Err(Error::Range.into());
        }
        if !self.backend.fits(sps) {
            self.release();
            self.backend.configure(sps)?;
        }
        let started = self.pictures.start(header, sps)?;
        let references = self.pictures.references().map(Kept::handle);
        self.backend.start(Start {
            header,
            sps,
            pps,
            fields: started.fields,
            references: references.collect(),
        })?;
        self.started = true;
        let recovery = self.recovery.take();
        if let Some(count) = recovery {
            let modulus = 1u32 << sps.frame_num_bits;
            let number = (u32::from(header.frame_num) + u32::from(count)) % modulus;
            self.repaired = Some(number as u16);
        }
        self.current = Some(Current {
            header: header.clone(),
            started,
            info: Info {
                size,
                // Units of two samples for progressive 4:2:0.
                crop: [sps.crop[0], sps.crop[2]].map(|units| 2 * units),
                color: sps.color(),
                // The time belongs to the first picture of the packet.
                pts: info.pts.take(),
            },
            slices: Vec::new(),
            references: Vec::new(),
            damaged: false,
            recovers: recovery.is_some(),
        });
        Ok(())
    }

    fn add_slice(
        &mut self,
        header: &SliceHeader,
        sps: &Arc<Sps>,
        pps: &Arc<Pps>,
        [unit, data]: [&[u8]; 2],
        header_bits: usize,
    ) -> Result<(), B::Error> {
        let Some(current) = &mut self.current else {
            return Ok(());
        };
        let first = header.first_mb;
        if current.slices.last().is_some_and(|&last| first <= last) {
            // A repeated slice adds nothing. Only the Baseline profile allows
            // slices in any order.
            if !current.slices.contains(&first) {
                if sps.profile == 66 && sps.constraints & 0x40 == 0 {
                    return Err(Error::Unsupported(Feature::SliceOrder).into());
                }
                current.damaged = true;
            }
            return Ok(());
        }
        let order = current.started.order;
        let lists = self.pictures.lists(header, order);
        for entry in lists.iter().flatten() {
            if !current.references.iter().any(|(id, _)| *id == entry.id) {
                current.references.push((entry.id, entry.picture.clone()));
            }
        }
        let complete = |(list, active): (&Vec<_>, u8)| list.len() == usize::from(active);
        let usable = first < sps.width_mbs * sps.height_mbs()
            && lists
                .iter()
                .zip(header.active)
                .take(header.lists())
                .all(complete)
            && self.backend.slice(Slice {
                header,
                sps,
                pps,
                lists: lists.map(|list| list.into_iter().map(Reference::handle).collect()),
                order,
                unit,
                data,
                header_bits,
            })?;
        if usable {
            current.slices.push(first);
        } else {
            current.damaged = true;
        }
        Ok(())
    }

    // Start to decode the picture that the last packet described, if any.
    fn end_picture(&mut self) -> Result<(), B::Error> {
        let Some(current) = self.current.take() else {
            return Ok(());
        };
        let recovered = self.repaired == Some(current.header.frame_num);
        if recovered {
            self.repaired = None;
        }
        let work = Work {
            info: current.info,
            references: current.references,
            history: Vec::new(),
            damaged: current.damaged,
            recovers: current.recovers,
            recovered,
        };
        let Some(picture) = self.queue.submit(&mut self.backend, work)? else {
            return Ok(());
        };
        let queue = &mut self.queue;
        self.pictures
            .finish(&current.header, current.started, picture, |picture| {
                queue.show(picture);
            });
        Ok(())
    }

    // Queue all pictures for output. Later ones cannot refer to them.
    fn release(&mut self) {
        let queue = &mut self.queue;
        self.pictures.flush(|picture| queue.show(picture));
        self.pictures.clear();
    }
}

impl<P: Clone> Reference<Handle<P>> {
    fn handle(self) -> Reference<P> {
        Reference {
            picture: self.picture.picture().clone(),
            id: self.id,
            order: self.order,
            long_term: self.long_term,
            missing: self.missing,
        }
    }
}

impl<P: Clone> Kept<Handle<P>> {
    fn handle(self) -> Kept<P> {
        Kept {
            picture: self.picture.picture().clone(),
            id: self.id,
            number: self.number,
            long_term: self.long_term,
            fields: self.fields,
            missing: self.missing,
        }
    }
}

//! Everything that decoding needs besides the pictures themselves.
//!
//! [Pipeline] takes packets and returns pictures in display order. It handles
//! framing, parameter sets, the start of decoding, reference pictures and the
//! consequences of lost data. A [Backend] decodes the single pictures.
use crate::{
    ANNEX_B, Current, Error, H265, HevcRecord, Kept, LENGTH_PREFIXED, ParameterStore, Pictures,
    Pps, Reference, SliceHeader, Sps, Started, nal, recovery_point,
};
use std::{sync::Arc, time::Duration};
use wmedia_core::{
    Codec, Output, Packet, StreamDesc, SubmitError, Timestamp, Video,
    decode::{self, Decoded, Handle, Info, Queue, Work},
};
use wmedia_h264::nal::unescape_into;

// No header is longer. The entropy coded data of a slice is not needed here.
const HEADER_BYTES: usize = 1024;

/// Decodes single pictures. It gets the slices of a picture one after the
/// other and then [submit](decode::Backend::submit).
pub trait Backend: decode::Backend<Error: From<Error>> {
    /// Whether the memory of the pictures suits this parameter set.
    fn fits(&self, sps: &Sps) -> bool;

    /// Prepare for pictures of another kind. Nothing refers to earlier ones.
    fn configure(&mut self, sps: &Sps) -> Result<(), Self::Error>;

    /// Begin a picture. Its slices follow.
    fn start(&mut self, start: Start<'_, Self::Picture>) -> Result<(), Self::Error>;

    /// Add a slice to the current picture. Returns false if it is not usable.
    fn slice(&mut self, slice: Slice<'_>) -> Result<bool, Self::Error>;
}

/// What all slices of a picture share. The header is that of the first one.
#[derive(Debug)]
pub struct Start<'a, P> {
    /// Kind of picture.
    pub nal: nal::Header,
    /// Slice header.
    pub header: &'a SliceHeader,
    /// Active sequence parameter set.
    pub sps: &'a Arc<Sps>,
    /// Active picture parameter set.
    pub pps: &'a Arc<Pps>,
    /// Picture order count.
    pub order: i32,
    /// All reference pictures, also those that no slice uses.
    pub references: Current<P>,
}

/// A slice segment and everything that its decoding depends on.
#[derive(Debug)]
pub struct Slice<'a> {
    /// Slice header. For a dependent segment it has the fields of the slice
    /// that it continues, but its own address.
    pub header: &'a SliceHeader,
    /// Pictures that the slice can predict from.
    pub lists: [Vec<Reference>; 2],
    /// The NAL unit without its start code or length.
    pub unit: &'a [u8],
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
    let record = HevcRecord::read(data)?;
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
struct Picture<P> {
    // Of the last independent slice.
    header: SliceHeader,
    sps: Arc<Sps>,
    started: Started<Handle<P>>,
    info: Info,
    // Addresses of the slices.
    slices: Vec<u32>,
    // Pictures that the slices refer to, with their IDs.
    references: Vec<(u32, Handle<P>)>,
    // A slice was not usable.
    damaged: bool,
    recovers: bool,
    recovered: bool,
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
    current: Option<Picture<B::Picture>>,
    // Whether there was a picture where decoding can start.
    started: bool,
    // The next random access picture begins a new sequence.
    restart: bool,
    // The leading pictures refer to pictures from before the start.
    skip_leading: bool,
    // recovery_poc_cnt before the next picture.
    recovery: Option<i32>,
    // Order count from which on a recovery point promises right pictures.
    repaired: Option<i32>,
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
            restart: true,
            skip_leading: false,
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
        if codec.codec != H265::ID || ![ANNEX_B, LENGTH_PREFIXED].contains(&codec.framing) {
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
        self.restart = true;
        self.skip_leading = false;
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
        // Other layers are for decoders of scalable and multiview video.
        let Some(header) = nal::Header::read(unit).filter(|header| header.layer == 0) else {
            return Ok(());
        };
        match header.kind {
            _ if header.is_slice() => {
                let mut raw = std::mem::take(&mut self.raw);
                let payload = &unit[2..];
                unescape_into(&payload[..payload.len().min(HEADER_BYTES)], &mut raw);
                let result = self.slice(header, unit, &raw, info);
                self.raw = raw;
                result?;
            }
            nal::SPS | nal::PPS => {
                self.end_picture()?;
                // A damaged set shows when a slice refers to it.
                let _ = self.sets.insert(unit);
            }
            nal::SEI => {
                if let Some(count) = recovery_point(unit) {
                    self.end_picture()?;
                    self.recovery = Some(count);
                }
            }
            nal::END_OF_SEQUENCE | nal::END_OF_STREAM => {
                self.end_picture()?;
                self.restart = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn slice(
        &mut self,
        nal: nal::Header,
        unit: &[u8],
        raw: &[u8],
        info: &mut Unit,
    ) -> Result<(), B::Error> {
        let mut found = Err(Error::MissingParameterSet);
        let sets = &self.sets;
        let header = SliceHeader::read(nal, &mut crate::Bits::new(raw), |id| {
            found = sets.get(id);
            found.as_ref().ok().map(|(sps, pps)| (&***sps, &***pps))
        });
        let mut header = match (header, &found) {
            (Ok(header), _) => header,
            // Without its sets, a stream can only be joined later.
            (Err(Error::MissingParameterSet), Err(e)) => {
                let starts = nal.is_random_access() || info.random_access;
                return if self.started || starts {
                    Err((*e).into())
                } else {
                    Ok(())
                };
            }
            (Err(_), _) => {
                if let Some(current) = &mut self.current {
                    current.damaged = true;
                }
                return Ok(());
            }
        };
        let (sps, pps) = found?;
        let (sps, pps) = (sps.clone(), pps.clone());
        sps.require_basic()?;
        pps.require_basic()?;
        let new = match &self.current {
            None => !header.dependent,
            Some(current) => {
                header.first || !header.dependent && header.order_lsb != current.header.order_lsb
            }
        };
        if new {
            self.end_picture()?;
            if self.skip_leading && nal.is_skipped_leading() {
                return Ok(());
            }
            let starts = nal.is_random_access() || self.recovery.is_some() || info.random_access;
            if !self.started && !starts {
                return Ok(());
            }
            self.start_picture(nal, &header, &sps, &pps, info)?;
        }
        let Some(current) = &mut self.current else {
            return Ok(());
        };
        if header.dependent {
            header = SliceHeader {
                first: false,
                dependent: true,
                address: header.address,
                ..current.header.clone()
            };
        } else {
            current.header = header.clone();
        }
        self.add_slice(&header, unit)
    }

    fn start_picture(
        &mut self,
        nal: nal::Header,
        header: &SliceHeader,
        sps: &Arc<Sps>,
        pps: &Arc<Pps>,
        info: &mut Unit,
    ) -> Result<(), B::Error> {
        let size = sps.size().ok_or(Error::Range)?;
        let queue = &mut self.queue;
        if nal.is_random_access() {
            // NoRaslOutputFlag of clause 8.1.3.
            let restart = self.restart || !nal.is_cra() || !self.started;
            if restart {
                // Clause C.5.2.2 drops the pictures before such a CRA picture.
                let discard = header.discard_earlier || nal.is_cra();
                self.pictures
                    .restart(discard, |picture| queue.show(picture));
            }
            self.skip_leading = restart;
            self.restart = false;
            self.repaired = None;
        }
        if !self.backend.fits(sps) {
            self.release();
            self.backend.configure(sps)?;
        }
        let queue = &mut self.queue;
        let started = self
            .pictures
            .start(nal, header, sps, |picture| queue.show(picture))?;
        let pictures = started.references.pictures.iter().map(|kept| Kept {
            picture: kept.picture.as_ref().map(|p| p.picture().clone()),
            id: kept.id,
            order: kept.order,
            long_term: kept.long_term,
        });
        self.backend.start(Start {
            nal,
            header,
            sps,
            pps,
            order: started.order,
            references: Current {
                pictures: pictures.collect(),
                before: started.references.before.clone(),
                after: started.references.after.clone(),
                long_term: started.references.long_term.clone(),
            },
        })?;
        self.started = true;
        let recovery = self.recovery.take();
        if let Some(count) = recovery {
            self.repaired = Some(started.order.saturating_add(count));
        }
        self.current = Some(Picture {
            header: header.clone(),
            sps: sps.clone(),
            info: Info {
                size,
                crop: [sps.crop[0], sps.crop[2]],
                color: sps.color,
                // The time belongs to the first picture of the packet.
                pts: info.pts.take(),
            },
            slices: Vec::new(),
            references: Vec::new(),
            damaged: false,
            recovers: recovery.is_some(),
            recovered: self.repaired.is_some_and(|order| started.order >= order),
            started,
        });
        Ok(())
    }

    fn add_slice(&mut self, header: &SliceHeader, unit: &[u8]) -> Result<(), B::Error> {
        let Some(current) = &mut self.current else {
            return Ok(());
        };
        let address = header.address;
        if current.slices.last().is_some_and(|&last| address <= last) {
            // A repeated slice adds nothing.
            current.damaged |= !current.slices.contains(&address);
            return Ok(());
        }
        // A picture begins with its first slice.
        current.damaged |= current.slices.is_empty() && address > 0;
        let references = &current.started.references;
        let lists = references.lists(header);
        for &at in lists.iter().flatten() {
            let kept = &references.pictures[usize::from(at)];
            let known = current.references.iter().any(|(id, _)| *id == kept.id);
            if let Some(picture) = kept.picture.as_ref().filter(|_| !known) {
                current.references.push((kept.id, picture.clone()));
            }
        }
        let complete = |(list, active): (&Vec<_>, u8)| list.len() == usize::from(active);
        let needed = header.lists();
        let usable = lists.iter().zip(header.active).take(needed).all(complete)
            && self.backend.slice(Slice {
                header,
                lists,
                unit,
            })?;
        if usable {
            current.slices.push(address);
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
        let work = Work {
            info: current.info,
            references: current.references,
            history: Vec::new(),
            damaged: current.damaged,
            recovers: current.recovers,
            recovered: current.recovered,
        };
        let Some(picture) = self.queue.submit(&mut self.backend, work)? else {
            return Ok(());
        };
        let queue = &mut self.queue;
        self.pictures.finish(
            current.started.order,
            current.header.output,
            &current.sps,
            picture,
            |picture| queue.show(picture),
        );
        Ok(())
    }

    // Queue all pictures for output. Later ones cannot refer to them.
    fn release(&mut self) {
        let queue = &mut self.queue;
        self.pictures.restart(false, |picture| queue.show(picture));
    }
}

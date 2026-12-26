//! Everything that decoding needs besides the pictures themselves.
//!
//! [Pipeline] takes packets and returns pictures in display order. It handles
//! units, headers, layers, the start of decoding, reference pictures and the
//! consequences of lost data. A [Backend] decodes the single pictures.
use crate::{Av1, Av1Record, Error, Frame, Header, Headers, Sequence, UNITS, UnitKind, units};
use std::{array, collections::BTreeSet, time::Duration};
use wmedia_core::{
    Codec, Output, Packet, SubmitError, Timestamp, Video,
    decode::{self, Decoded, Handle, Info, Queue, Work},
};

/// Most pictures that a packet can have. The format has no limit. Usual
/// packets have one that is shown and up to seven hidden ones.
pub const MOST_FRAMES: usize = 16;

/// Decodes single pictures. It gets each picture with
/// [start](Backend::start) and then [submit](decode::Backend::submit).
pub trait Backend: decode::Backend<Error: From<Error>> {
    /// Begin a picture. It can have another size than its references.
    fn start(&mut self, start: Start<'_, Self::Picture>) -> Result<(), Self::Error>;
}

/// A picture and what it depends on.
#[derive(Debug)]
pub struct Start<'a, P> {
    /// The sequence header.
    pub sequence: &'a Sequence,
    /// The header of the picture.
    pub header: &'a Header,
    /// The data of all tiles, row by row.
    pub tiles: &'a [&'a [u8]],
    /// The reference slots before this picture. A keyframe that replaces all
    /// of them gets none.
    pub slots: [Option<P>; 8],
    /// IDs for [Outcome::used](decode::Outcome::used).
    pub used: Vec<u32>,
}

// A picture whose tiles are not complete.
struct Current<'a> {
    header: Box<Header>,
    tiles: Vec<&'a [u8]>,
}

/// Decoder without the part that decodes pictures. Its methods follow the
/// contract of [Decoder](wmedia_core::Decoder).
pub struct Pipeline<B: Backend> {
    backend: B,
    queue: Queue<B::Picture>,
    sequence: Option<Sequence>,
    headers: Headers,
    slots: [Option<Handle<B::Picture>>; 8],
    // Whether there was a picture where decoding can start.
    started: bool,
    // A picture is gone, and nobody knows which slots it replaced.
    lost: bool,
}

impl<B: Backend> Pipeline<B> {
    /// Decode up to `depth` pictures at once. With zero each one is complete
    /// before the next.
    pub fn new(backend: B, depth: usize) -> Self {
        Self {
            backend,
            queue: Queue::with_burst(depth, MOST_FRAMES),
            sequence: None,
            headers: Headers::default(),
            slots: array::from_fn(|_| None),
            started: false,
            lost: false,
        }
    }

    /// The part that decodes pictures.
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Decode one packet.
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
        if codec.codec != Av1::ID || codec.framing != UNITS {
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

    /// No more packets follow.
    pub fn finish(&mut self) -> Result<(), B::Error> {
        if !self.queue.is_finished() {
            self.forget();
            self.queue.finish();
        }
        Ok(())
    }

    /// Forget all pictures.
    pub fn reset(&mut self) {
        self.queue.reset();
        self.forget();
    }

    /// Block until the next picture is ready. Returns false when the time is
    /// over, or at once when the decoder needs more input or has ended. If the
    /// application holds all memory, this waits for it to return some.
    pub fn wait(&self, limit: Duration) -> bool {
        self.queue.wait(&self.backend, limit)
    }

    // The sequence header stays, because not all containers repeat it.
    fn forget(&mut self) {
        self.headers.clear();
        self.slots = array::from_fn(|_| None);
        self.started = false;
        self.lost = false;
        self.backend.reset();
    }

    fn decode(&mut self, packet: &Packet<Video>) -> Result<(), B::Error> {
        let pts = packet.timing.pts.map(|ticks| Timestamp {
            ticks,
            time_base: packet.stream.time_base,
        });
        let record = &packet.stream.codec.init_data;
        if self.sequence.is_none() && !record.is_empty() {
            self.sequence = Av1Record::read(record.clone()).ok().map(|r| r.sequence);
        }
        let mut shown = Vec::new();
        let result = self.units(&packet.data, pts, &mut shown);
        // The largest layer comes last.
        let layered = |s: &Sequence| s.has_spatial_layers();
        if self.sequence.as_ref().is_some_and(layered) {
            shown.drain(..shown.len().saturating_sub(1));
        }
        for picture in shown {
            self.queue.show_at(picture, pts);
        }
        result
    }

    // Collects the pictures that are meant to be shown.
    fn units(
        &mut self,
        packet: &[u8],
        pts: Option<Timestamp>,
        shown: &mut Vec<Handle<B::Picture>>,
    ) -> Result<(), B::Error> {
        let mut current: Option<Current<'_>> = None;
        let mut count = 0;
        for unit in units(packet) {
            let Ok(unit) = unit else {
                self.lost = true;
                break;
            };
            if unit.kind == UnitKind::Sequence {
                match Sequence::read(unit.data) {
                    Ok(sequence) => self.sequence = Some(sequence),
                    Err(_) => self.lost = true,
                }
                continue;
            }
            // Pictures without a sequence header are before the start.
            let Some(sequence) = &self.sequence else {
                continue;
            };
            if unit.layer.is_some_and(|layer| !sequence.point().has(layer)) {
                continue;
            }
            let mut tiles = None;
            match unit.kind {
                // A copy of the header repeats what is known.
                UnitKind::Header if current.is_some() => {}
                UnitKind::Header | UnitKind::Frame => {
                    // The picture before has not got all tiles.
                    self.lost |= current.take().is_some();
                    let layer = unit.layer.unwrap_or_default();
                    match self.headers.read(unit.data, sequence, layer) {
                        Ok((Frame::Existing { slot, restart }, _)) => {
                            shown.extend(self.existing(slot, restart));
                        }
                        Ok((Frame::Coded(header), bytes)) => {
                            if unit.kind == UnitKind::Frame {
                                tiles = unit.data.get(bytes..);
                            }
                            current = Some(Current {
                                header,
                                tiles: Vec::new(),
                            });
                        }
                        Err(_) => self.lost = true,
                    }
                }
                UnitKind::Tiles => tiles = Some(unit.data),
                _ => {}
            }
            let (Some(data), Some(picture)) = (tiles, &mut current) else {
                continue;
            };
            let layout = &picture.header.tiles;
            match layout.group(data) {
                Ok((range, tiles)) if *range.start() == picture.tiles.len() => {
                    picture.tiles.extend(tiles);
                }
                _ => {
                    self.lost = true;
                    current = None;
                    continue;
                }
            }
            if picture.tiles.len() < layout.count() {
                continue;
            }
            if let Some(Current { header, tiles }) = current.take() {
                count += 1;
                if count > MOST_FRAMES {
                    self.lost = true;
                    break;
                }
                shown.extend(self.picture(&header, &tiles, pts)?);
            }
        }
        self.lost |= current.is_some();
        Ok(())
    }

    fn existing(&mut self, slot: u8, restart: bool) -> Option<Handle<B::Picture>> {
        let picture = self.slots[usize::from(slot)].clone()?;
        if restart {
            self.slots = array::from_fn(|_| Some(picture.clone()));
            self.lost = false;
        }
        Some(picture)
    }

    // Returns the picture if it is meant to be shown.
    fn picture(
        &mut self,
        header: &Header,
        tiles: &[&[u8]],
        pts: Option<Timestamp>,
    ) -> Result<Option<Handle<B::Picture>>, B::Error> {
        let Some(sequence) = &self.sequence else {
            return Ok(None);
        };
        if !self.started && !header.is_intra() {
            return Ok(None);
        }
        sequence.require_basic()?;
        if header.is_restart() || !self.started {
            self.lost = false;
        }
        self.started = true;
        if header.is_restart() {
            // The old pictures can have another format.
            self.slots = array::from_fn(|_| None);
        }
        let mut references = Vec::new();
        if !header.is_intra() {
            for slot in BTreeSet::from(header.references) {
                if let Some(picture) = &self.slots[usize::from(slot)] {
                    references.push((slot.into(), picture.clone()));
                }
            }
        }
        self.backend.start(Start {
            sequence,
            header,
            tiles,
            slots: array::from_fn(|slot| Some(self.slots[slot].as_ref()?.picture().clone())),
            used: references.iter().map(|(id, _)| *id).collect(),
        })?;
        let work = Work {
            info: Info {
                size: header.size().ok_or(Error::Range)?,
                crop: [0; 2],
                color: Some(sequence.color),
                pts,
            },
            references,
            // All state belongs to the references.
            history: Vec::new(),
            damaged: self.lost,
            recovers: false,
            recovered: false,
        };
        let Some(picture) = self.queue.submit(&mut self.backend, work)? else {
            self.lost = true;
            return Ok(None);
        };
        for (at, slot) in self.slots.iter_mut().enumerate() {
            if header.refresh >> at & 1 != 0 {
                *slot = Some(picture.clone());
            }
        }
        Ok(header.show.then_some(picture))
    }
}

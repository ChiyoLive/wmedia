//! Everything that decoding needs besides the pictures themselves.
//!
//! [Pipeline] takes packets and returns pictures in display order. It handles
//! superframes, headers, the start of decoding, reference pictures and the
//! consequences of lost data. A [Backend] decodes the single pictures.
use crate::{Error, FRAMES, Frame, Header, Headers, Vp9, superframe};
use std::{array, time::Duration};
use wmedia_core::{
    Codec, Output, Packet, SubmitError, Timestamp, Video,
    decode::{self, Damage, Decoded, Handle, Info, Queue, Work},
};

/// Decodes single pictures. It gets each picture with
/// [start](Backend::start) and then [submit](decode::Backend::submit).
pub trait Backend: decode::Backend<Error: From<Error>> {
    /// Begin a picture. It can have another size than its references.
    fn start(&mut self, start: Start<'_, Self::Picture>) -> Result<(), Self::Error>;
}

/// A picture and what it depends on.
#[derive(Debug)]
pub struct Start<'a, P> {
    /// The uncompressed header.
    pub header: &'a Header,
    /// The whole picture, beginning with the uncompressed header.
    pub data: &'a [u8],
    /// The reference slots before this picture. A keyframe replaces all of
    /// them and gets none.
    pub slots: [Option<P>; 8],
    /// IDs for [Outcome::used](decode::Outcome::used).
    pub used: Vec<u32>,
}

// Whose state the decoder has.
#[derive(Clone, Default)]
struct State {
    // The writers of the probabilities. None for the default ones.
    contexts: [Option<Damage>; 4],
    segments: Option<Damage>,
    motion: Option<Damage>,
}

/// Decoder without the part that decodes pictures. Its methods follow the
/// contract of [Decoder](wmedia_core::Decoder).
pub struct Pipeline<B: Backend> {
    backend: B,
    queue: Queue<B::Picture>,
    headers: Headers,
    slots: [Option<Handle<B::Picture>>; 8],
    state: State,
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
            queue: Queue::with_burst(depth, superframe::MOST_FRAMES),
            headers: Headers::default(),
            slots: array::from_fn(|_| None),
            state: State::default(),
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
        if codec.codec != Vp9::ID || codec.framing != FRAMES {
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

    fn forget(&mut self) {
        self.headers.clear();
        self.slots = array::from_fn(|_| None);
        self.state = State::default();
        self.started = false;
        self.lost = false;
        self.backend.reset();
    }

    fn decode(&mut self, packet: &Packet<Video>) -> Result<(), B::Error> {
        let pts = packet.timing.pts.map(|ticks| Timestamp {
            ticks,
            time_base: packet.stream.time_base,
        });
        let Ok(frames) = superframe::frames(&packet.data) else {
            self.lost = true;
            return Ok(());
        };
        let mut shown = None;
        for data in frames {
            shown = match self.headers.read(data) {
                Ok(Frame::Existing(slot)) => self.slots[usize::from(slot)].clone(),
                Ok(Frame::Coded(header)) => self.picture(&header, data, pts)?,
                // Without a keyframe, a stream can only be joined later.
                Err(_) => {
                    self.lost = true;
                    None
                }
            }
            // Lower spatial layers come first.
            .or(shown);
        }
        if let Some(picture) = shown {
            self.queue.show_at(picture, pts);
        }
        Ok(())
    }

    // Returns the picture if it is meant to be shown.
    fn picture(
        &mut self,
        header: &Header,
        data: &[u8],
        pts: Option<Timestamp>,
    ) -> Result<Option<Handle<B::Picture>>, B::Error> {
        if !self.started && !header.is_intra() {
            return Ok(None);
        }
        header.require_basic()?;
        if header.key || !self.started {
            self.lost = false;
        }
        if !self.started {
            // What came before the start is unknown.
            self.state.contexts = array::from_fn(|_| Some(Damage::new(true)));
        }
        self.started = true;
        if header.key {
            // The old pictures can have another format.
            self.slots = array::from_fn(|_| None);
        }
        let mut references = Vec::new();
        if !header.is_intra() {
            for slot in header.references {
                let id = slot.into();
                let known = references.iter().any(|(other, _)| *other == id);
                if let Some(picture) = self.slots[usize::from(slot)].as_ref().filter(|_| !known) {
                    references.push((id, picture.clone()));
                }
            }
        }
        let history = self.history(header);
        self.backend.start(Start {
            header,
            data,
            slots: array::from_fn(|slot| Some(self.slots[slot].as_ref()?.picture().clone())),
            used: references.iter().map(|(id, _)| *id).collect(),
        })?;
        let work = Work {
            info: Info {
                size: header.size().ok_or(Error::Range)?,
                crop: [0; 2],
                color: Some(header.color),
                pts,
            },
            references,
            history,
            damaged: self.lost || !header.has_all_tiles(data),
            recovers: false,
            recovered: false,
        };
        let Some(picture) = self.queue.submit(&mut self.backend, work)? else {
            self.lost = true;
            return Ok(None);
        };
        self.remember(header, &picture);
        Ok(header.show.then_some(picture))
    }

    // The state that this picture continues.
    fn history(&mut self, header: &Header) -> Vec<Damage> {
        let state = &mut self.state;
        if header.is_independent() {
            (state.segments, state.motion) = (None, None);
            if header.resets_state() {
                state.contexts = Default::default();
            } else if header.reset_context == 2 {
                state.contexts[usize::from(header.context)] = None;
            }
        }
        let segments = &header.segmentation;
        let map = segments.enabled && (!segments.update_map || segments.temporal);
        [
            state.contexts[context(header)].clone(),
            state.segments.clone().filter(|_| map),
            state.motion.clone().filter(|_| header.previous_motion),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn remember(&mut self, header: &Header, picture: &Handle<B::Picture>) {
        for (at, slot) in self.slots.iter_mut().enumerate() {
            if header.refresh >> at & 1 != 0 {
                *slot = Some(picture.clone());
            }
        }
        let state = &mut self.state;
        if header.refresh_context {
            state.contexts[context(header)] = Some(picture.damage());
        }
        if header.segmentation.enabled {
            state.segments = Some(picture.damage());
        }
        state.motion = Some(picture.damage());
    }
}

// The probabilities that a picture uses.
fn context(header: &Header) -> usize {
    match header.is_independent() {
        true => 0,
        false => header.context.into(),
    }
}

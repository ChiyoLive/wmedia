//! What the decoders of all video formats have in common.
//!
//! A format crate reads the packets and keeps the reference pictures. A
//! [Backend] decodes the single pictures, on the processor or on a device. The
//! [Queue] between them holds the pictures in work and those that are ready for
//! display, and passes on damage. So all decoders behave alike.
use crate::{ColorTags, Output, Timestamp, Video};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Decodes single pictures. The format crates add methods that describe a
/// picture. [submit](Self::submit) then need not wait for the result.
pub trait Backend {
    /// Handle of a picture. Clones refer to the same one.
    type Picture: Clone;
    /// Failures of the backend and of the stream.
    type Error;

    /// Whether there is memory for one more picture. A limit has to leave room
    /// for all references, the pictures that wait for display and those in
    /// work, so that only the application can use it up.
    fn has_room(&self) -> bool {
        true
    }

    /// Block until the application returns memory or the time is over.
    fn wait_for_room(&self, _limit: Duration) -> bool {
        true
    }

    /// Start to decode the current picture. All its slices are known.
    fn submit(&mut self) -> Result<Self::Picture, Self::Error>;

    /// Forget the current picture and the last ones, before a jump.
    fn reset(&mut self);

    /// Whether the picture is decoded, successfully or not.
    fn is_complete(&self, picture: &Self::Picture) -> bool;

    /// Block until the picture is complete. Returns false when the time is
    /// over.
    fn wait(&self, picture: &Self::Picture, limit: Duration) -> bool;

    /// What happened to a complete picture.
    fn outcome(&self, picture: &Self::Picture) -> Outcome;
}

/// How the decoding of a picture went.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Outcome {
    /// Some samples were not decoded.
    pub lost: bool,
    /// Prediction from a picture that was never received.
    pub missing: bool,
    /// A reference list has entries without a picture, and nobody knows
    /// whether they were used. Streams may have such lists.
    pub unknown: bool,
    /// IDs of the pictures that this one was predicted from.
    pub used: Vec<u32>,
}

/// What a frame needs besides its samples.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Info {
    /// Visible size.
    pub size: Video,
    /// First visible column and row of the decoded picture.
    pub crop: [u32; 2],
    /// Color description of the stream.
    pub color: Option<ColorTags>,
    /// Presentation time of the packet.
    pub pts: Option<Timestamp>,
}

/// A picture that is ready for display.
#[derive(Clone, Debug)]
pub struct Decoded<P> {
    /// Handle from the backend.
    pub picture: P,
    /// Size, color and time.
    pub info: Info,
    /// Some samples may differ from those that the encoder intended.
    pub damaged: bool,
}

struct Stored<P> {
    picture: P,
    info: Info,
    // Set before the picture leaves the decoder.
    damaged: AtomicBool,
}

/// A picture that a [Queue] knows. Clones refer to the same one.
pub struct Handle<P>(Arc<Stored<P>>);

impl<P> Clone for Handle<P> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<P> Handle<P> {
    /// Handle from the backend.
    pub fn picture(&self) -> &P {
        &self.0.picture
    }

    fn is_damaged(&self) -> bool {
        self.0.damaged.load(Ordering::Relaxed)
    }
}

/// What the packets tell about a picture before it is decoded.
pub struct Work<P> {
    /// Size, color and time.
    pub info: Info,
    /// Pictures that the slices refer to, with their IDs.
    pub references: Vec<(u32, Handle<P>)>,
    /// A slice was not usable.
    pub damaged: bool,
    /// The stream promises right pictures from a later one on, although this
    /// one has references that were never received.
    pub recovers: bool,
    /// The promise is for this picture.
    pub recovered: bool,
}

// A picture whose damage is not known yet, in decoding order.
struct Running<P> {
    picture: Handle<P>,
    references: Vec<(u32, Handle<P>)>,
    damaged: bool,
    recovers: bool,
    recovered: bool,
}

/// Pictures between the packets and the application.
pub struct Queue<P> {
    // Pictures that may be incomplete at once.
    depth: usize,
    running: VecDeque<Running<P>>,
    ready: VecDeque<Handle<P>>,
    // The damage of older pictures will be repaired.
    recovering: bool,
    finished: bool,
}

impl<P: Clone> Queue<P> {
    /// Decode up to `depth` pictures at once. With zero each one is complete
    /// before the next.
    pub fn new(depth: usize) -> Self {
        Self {
            depth,
            running: VecDeque::new(),
            ready: VecDeque::new(),
            recovering: false,
            finished: false,
        }
    }

    /// Whether the decoder can take another packet now.
    pub fn accepts(&mut self, backend: &impl Backend<Picture = P>) -> bool {
        self.settle(backend);
        self.ready.len() <= self.depth && !self.busy(backend) && backend.has_room()
    }

    /// The next picture in display order.
    pub fn receive(&mut self, backend: &impl Backend<Picture = P>) -> Output<Decoded<P>> {
        self.settle(backend);
        if self.pending(backend).is_some() {
            return Output::Pending;
        }
        let Some(next) = self.ready.pop_front() else {
            return if self.finished {
                Output::End
            } else if backend.has_room() {
                Output::NeedInput
            } else {
                Output::Pending
            };
        };
        if let Some(at) = self.position(&next) {
            for _ in 0..=at {
                self.resolve(backend);
            }
        }
        Output::Ready(Decoded {
            picture: next.picture().clone(),
            info: next.0.info,
            damaged: next.is_damaged(),
        })
    }

    /// Decode the current picture of the backend. Returns none if the
    /// application holds all memory, so that the picture is lost.
    pub fn submit<B: Backend<Picture = P>>(
        &mut self,
        backend: &mut B,
        work: Work<P>,
    ) -> Result<Option<Handle<P>>, B::Error> {
        // Only a damaged packet can have more pictures than there is room for.
        while self.busy(backend) || !backend.has_room() {
            if self.running.is_empty() {
                return Ok(None);
            }
            self.resolve(backend);
        }
        let picture = Handle(Arc::new(Stored {
            picture: backend.submit()?,
            info: work.info,
            damaged: AtomicBool::new(false),
        }));
        self.running.push_back(Running {
            picture: picture.clone(),
            references: work.references,
            damaged: work.damaged,
            recovers: work.recovers,
            recovered: work.recovered,
        });
        Ok(Some(picture))
    }

    /// Add the next picture in display order.
    pub fn show(&mut self, picture: Handle<P>) {
        self.ready.push_back(picture);
    }

    /// No more pictures follow.
    pub fn finish(&mut self) {
        self.finished = true;
    }

    /// Whether [finish](Self::finish) was called.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Forget all pictures. The backend keeps what unfinished ones need.
    pub fn reset(&mut self) {
        self.running.clear();
        self.ready.clear();
        self.recovering = false;
        self.finished = false;
    }

    /// Block until the next picture is ready. Returns false when the time is
    /// over, or at once when the decoder needs more input or has ended. If the
    /// application holds all memory, this waits for it to return some.
    pub fn wait(&self, backend: &impl Backend<Picture = P>, limit: Duration) -> bool {
        let mut start = None;
        let mut left = || {
            let start = start.get_or_insert_with(Instant::now);
            limit.saturating_sub(start.elapsed())
        };
        while let Some(picture) = self.pending(backend) {
            if !backend.wait(picture, left()) {
                return false;
            }
        }
        if !self.ready.is_empty() {
            return true;
        }
        if self.finished || backend.has_room() {
            return false;
        }
        // Receiving lets go of what complete pictures refer to.
        !self.running.is_empty() || backend.wait_for_room(left())
    }

    // Let go of what complete pictures refer to.
    fn settle(&mut self, backend: &impl Backend<Picture = P>) {
        let complete = |r: &Running<_>| backend.is_complete(r.picture.picture());
        let count = self.running.iter().take_while(|r| complete(r)).count();
        for _ in 0..count {
            self.resolve(backend);
        }
    }

    // Wait for the oldest picture and find out whether it is damaged.
    fn resolve(&mut self, backend: &impl Backend<Picture = P>) {
        let Some(running) = self.running.pop_front() else {
            return;
        };
        let picture = running.picture.picture();
        backend.wait(picture, Duration::MAX);
        let outcome = backend.outcome(picture);
        self.recovering |= running.recovers;
        let mut damaged = outcome.lost || running.damaged;
        if damaged {
            // This may lie in what was already repaired.
            self.recovering = false;
        }
        if self.recovering && running.recovered {
            self.recovering = false;
        } else {
            // Until a recovery point is complete, references are missing
            // because decoding began in the middle of the stream.
            damaged |= outcome.missing
                || outcome.unknown && self.recovering
                || running
                    .references
                    .iter()
                    .any(|(id, picture)| picture.is_damaged() && outcome.used.contains(id));
        }
        running.picture.0.damaged.store(damaged, Ordering::Relaxed);
    }

    // As many pictures are incomplete as there may be.
    fn busy(&self, backend: &impl Backend<Picture = P>) -> bool {
        let running = self.running.iter();
        let incomplete = running.filter(|r| !backend.is_complete(r.picture.picture()));
        incomplete.count() >= self.depth.max(1)
    }

    fn position(&self, picture: &Handle<P>) -> Option<usize> {
        let mut running = self.running.iter();
        running.position(|r| Arc::ptr_eq(&r.picture.0, &picture.0))
    }

    // The incomplete picture that the application has to wait for.
    fn pending(&self, backend: &impl Backend<Picture = P>) -> Option<&P> {
        let blocking = match self.ready.front() {
            // Damage passes from picture to picture in decoding order.
            Some(next) => self.position(next).map_or(0, |at| at + 1),
            None if self.busy(backend) || !backend.has_room() => self.running.len(),
            None => 0,
        };
        let running = self.running.iter().take(blocking);
        running
            .map(|r| r.picture.picture())
            .find(|picture| !backend.is_complete(picture))
    }
}

use crate::{Packet, StreamDesc};
use std::{
    sync::{Arc, Mutex, PoisonError},
    task::Waker,
    time::Duration,
};

/// A rejected submission always returns ownership of its input.
#[derive(Debug)]
pub enum SubmitError<I, E> {
    /// Drain output or wait for capacity before retrying.
    Full(I),
    /// Input has been closed.
    Finished(I),
    /// This input format is incompatible with the session.
    Unsupported(I),
    /// An error occurred before acceptance.
    Failed(I, E),
}

/// Progress of a synchronous receive call.
#[derive(Debug)]
pub enum Output<T> {
    /// An item is available.
    Ready(T),
    /// Submit another input or finish. There is capacity for it.
    NeedInput,
    /// Other threads or a device still work on the next item. The session
    /// wakes its waker on progress. More input can be sent in the meantime,
    /// until the session returns [Full](SubmitError::Full).
    Pending,
    /// Finished and fully drained.
    End,
}

/// Common session lifecycle. Neither method requires an async runtime.
pub trait Session {
    /// Backend-specific failure.
    type Error;

    /// Close input idempotently. Continue receiving until [Output::End].
    fn finish(&mut self) -> Result<(), Self::Error>;

    /// Discard queued data and invalidate stale callbacks before accepting new input.
    fn reset(&mut self) -> Result<(), Self::Error>;

    /// Replace the readiness listener. Backends returning Pending must wake it
    /// on progress, including errors and completion. Purely synchronous backends may ignore it.
    fn set_waker(&mut self, _waker: &Waker) {}

    /// Block until the next output is ready, instead of using a waker. Returns
    /// false when the time is over, or at once when the session needs more
    /// input or has ended. A session that never returns [Pending](Output::Pending)
    /// has nothing to wait for and always returns false.
    fn wait(&self, _limit: Duration) -> bool {
        false
    }
}

/// Holds the waker of a session for the threads that finish its work.
#[derive(Debug, Default)]
pub struct Listener(Mutex<Option<Waker>>);

impl Listener {
    /// Replace the waker.
    pub fn set(&self, waker: &Waker) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker.clone());
    }

    /// Whether anybody listens.
    pub fn is_set(&self) -> bool {
        let waker = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        waker.is_some()
    }

    /// Wake the listener, if there is one. It keeps listening.
    pub fn wake(&self) {
        let waker = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let waker = waker.clone();
        // The lock is free again, because waking can run any code.
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// Typed encoder. Only a successful send consumes the frame.
pub trait Encoder: Session {
    /// Accepted raw frame type.
    type Input;
    /// Encoded media category.
    type Media;
    /// Description of the packets, including the codec's configuration.
    fn stream(&self) -> &Arc<StreamDesc<Self::Media>>;
    /// Submit one frame without blocking for capacity.
    fn send(&mut self, input: Self::Input) -> Result<(), SubmitError<Self::Input, Self::Error>>;
    /// Receive one compressed sample or a progress state.
    fn receive(&mut self) -> Result<Output<Packet<Self::Media>>, Self::Error>;
}

/// Typed decoder with the same ownership rules as [Encoder].
pub trait Decoder: Session {
    /// Encoded media category.
    type Media;
    /// Decoded output type.
    type Frame;
    /// Submit one compressed sample.
    fn send(
        &mut self,
        packet: Packet<Self::Media>,
    ) -> Result<(), SubmitError<Packet<Self::Media>, Self::Error>>;
    /// Receive one decoded frame or a progress state.
    fn receive(&mut self) -> Result<Output<Self::Frame>, Self::Error>;
}

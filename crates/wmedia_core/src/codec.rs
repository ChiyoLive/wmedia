use crate::{Packet, StreamDesc};
use std::{sync::Arc, task::Waker};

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
    /// Submit another input or finish.
    NeedInput,
    /// Await an external event. Register a waker before polling callback backends.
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

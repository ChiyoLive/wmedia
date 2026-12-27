// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
/// Why an Opus call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) enum Error {
    /// An argument was out of range, such as a sample rate Opus does not code.
    BadArg,
    /// The output buffer was too small for the result.
    BufferTooSmall,
    /// The codec failed internally.
    Internal,
    /// The encoder or decoder state is invalid.
    InvalidState,
    /// An allocation failed.
    AllocFail,
}

// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Scalar, non-ML Opus core, ported from libopus 1.6.1.

mod celt;
mod config;
mod decoder;
mod encoder;
mod error;
pub(crate) mod math;
mod range;
mod silk;

pub(crate) use decoder::Stream as Decoder;
pub(crate) use encoder::Encoder;
use error::Error;

/// Build a fixed buffer one element at a time, without a full-size stack temporary.
fn heap_array<T, const N: usize>(init: impl FnMut() -> T) -> Result<Box<[T; N]>, Error> {
    let mut values = Vec::new();
    values.try_reserve_exact(N).map_err(|_| Error::AllocFail)?;
    values.resize_with(N, init);
    values
        .into_boxed_slice()
        .try_into()
        .map_err(|_| Error::Internal)
}

#[test]
fn codec_state_stays_small() {
    // Even optimized builds should catch a stereo 20 ms buffer moving back inline.
    const STEREO_FRAME: usize = size_of::<[f32; 2 * 960]>();
    assert!(size_of::<Encoder>() < STEREO_FRAME);
    assert!(size_of::<Decoder>() < STEREO_FRAME);
}

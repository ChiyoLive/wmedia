// Adapted from mp3dec 0.1.0, src/lib.rs (cdaaedc5ddff3304b340ef2f16914cc948f32edd).
// Copyright (c) 2025 Raph Levien. MIT, see LICENSE-mp3dec.
// Derived in turn from minimp3 (CC0).
#![allow(clippy::excessive_precision)] // Preserve the transform tables.
use crate::vectors::baseline;
use fearless_simd::{f32x4 as V, prelude::*};

mod hybrid;
mod synthesis;
pub use hybrid::{antialias, hybrid};
pub use synthesis::synthesize;

//! Portable kernels for RFC 6386. See the parent module for attribution.
use super::{AROUND, BEFORE, Limits, SIX_TAP};
use crate::vectors::baseline;
use fearless_simd::{i32x4 as V, prelude::*};
mod filter;
mod prediction;
mod transform;
pub(super) use filter::*;
pub(super) use prediction::*;
pub(crate) use transform::walsh;
pub(super) use transform::{add, add_pair};

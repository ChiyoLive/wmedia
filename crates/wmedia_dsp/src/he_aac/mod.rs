//! Filter bank, spectral band replication and parametric stereo arithmetic.
//! Parts of SBR and stereo processing adapt libxaac. See LICENSE-libxaac and NOTICE.
//! Available only when both `aac_dec` and `he_aac_dec` are enabled.
mod portable;
mod types;

pub use portable::{ps::*, qmf::*, sbr::*};
pub use types::{Bands, Slot};

#[cfg(test)]
mod tests;

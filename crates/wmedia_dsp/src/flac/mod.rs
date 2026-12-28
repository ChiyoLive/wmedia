//! FLAC integer reconstruction. Keep 33-bit side signals in i64 until
//! decorrelation and range checks have both completed.
mod portable;
pub use portable::{decode_stereo, normalize, reconstruct, restore_bits};

/// Independent stereo reconstruction modes, following RFC 9639 section 9.2.
#[derive(Clone, Copy, Debug)]
pub enum Stereo {
    /// Left channel and left minus right.
    LeftSide,
    /// Left minus right and the right channel.
    SideRight,
    /// Rounded-down average and left minus right.
    MidSide,
}

#[cfg(test)]
mod tests;

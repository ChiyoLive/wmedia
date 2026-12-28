//! Shared arithmetic on contiguous audio samples and spectral coefficients.
//!
//! Multiplication and addition are separate. A short final group follows
//! the same rounding rules as the complete vectors preceding it.
mod portable;

pub use portable::{
    dot, finite, mid_side, mix, multiply, reversed, scale, scale_to, stereo_energy, window,
};

#[cfg(test)]
mod tests;

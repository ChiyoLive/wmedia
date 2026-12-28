//! Portable signal processing shared by the Opus encoder and decoder.
mod dispatch;
mod portable;
#[cfg(test)]
mod tests;

pub use dispatch::pitch_xcorr;

pub use portable::{
    analysis::*,
    bands::*,
    fft::{FftRotations, fft, fft_input},
    fixed::*,
    mdct::*,
    pcm::*,
    pitch::*,
    silk::*,
};

/// A complex sample in a CELT transform buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Complex {
    /// Real part.
    pub r: f32,
    /// Imaginary part.
    pub i: f32,
}

//! Transforms and windows that the encoder and the decoder share.
use std::f64::consts::PI;
pub use wmedia_dsp::dct4::Dct4;

pub const FRAME: usize = 1024;
pub const SHORT: usize = 128;
// The first short window of a frame starts here.
pub const SHORT_START: usize = 448;

/// Window sequence, numbered as in the bitstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sequence {
    Long = 0,
    Start = 1,
    Short = 2,
    Stop = 3,
}

/// Rising half of a sine window.
pub fn sine_slope(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (PI * (i as f64 + 0.5) / (2 * n) as f64).sin() as f32)
        .collect()
}

//! Cross-correlations for Opus pitch search and linear prediction.
mod dispatch;
mod portable;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

pub use dispatch::pitch_xcorr;

//! MPEG Audio Layer III synthesis. See LICENSE-mp3dec and NOTICE.
mod portable;
pub use portable::{antialias, hybrid, synthesize};

#[cfg(test)]
mod tests;

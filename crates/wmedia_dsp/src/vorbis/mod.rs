//! Vorbis I channel coupling and synthesis. The decoder owns the DCT-IV
//! plans, the rising slopes and the previous block.
mod portable;
pub use portable::{decouple, lap, unfold};

#[cfg(test)]
mod tests;

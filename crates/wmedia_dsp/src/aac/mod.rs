//! AAC-LC analysis and synthesis on complete transform groups.
mod portable;
pub use portable::*;

#[cfg(test)]
mod tests;

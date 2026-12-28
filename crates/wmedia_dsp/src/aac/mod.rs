//! AAC-LC analysis and synthesis on complete transform groups.
//! The pre-echo limiter adapts libxaac. See LICENSE-libxaac and NOTICE.
mod portable;
pub use portable::*;

#[cfg(test)]
mod tests;

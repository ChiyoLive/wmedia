//! Split real and imaginary samples for a DCT-IV of length 2N. Each
//! rotation table has N entries of [cosine, sine], including any scale.
mod dispatch;
mod portable;
#[cfg(target_arch = "x86_64")]
mod x86;

pub use dispatch::{Dct4, Rotations};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use super::{
    Conversion,
    portable::{convert, layout},
    types::WIDTH,
};
use fearless_simd::{Level, dispatch};
use wmedia_core::{Plane, PlaneMut};

#[cfg(test)]
mod tests;

/// Pixel kernels selected once per converter. The selected implementation
/// handles both chroma layout and operations over borrowed sampling grids.
#[derive(Clone, Copy)]
pub struct Layout {
    level: Level,
    #[cfg(target_arch = "x86_64")]
    native_pack: Option<super::x86::Avx2>,
}

impl Layout {
    /// Use only the common vector implementation at the selected level.
    pub fn portable() -> Self {
        Self::new(Level::new())
    }

    /// Choose a library backend explicitly, including fallback in tests.
    pub fn new(level: Level) -> Self {
        Self {
            level,
            #[cfg(target_arch = "x86_64")]
            native_pack: None,
        }
    }

    /// Enable measured platform specializations when available.
    pub fn detect() -> Self {
        Self {
            level: Level::new(),
            #[cfg(target_arch = "x86_64")]
            native_pack: super::x86::Avx2::detect(),
        }
    }

    /// Selected library level for byte operations.
    pub fn level(self) -> Level {
        self.level
    }

    /// Chroma pairs in each full block.
    pub fn width(self) -> usize {
        WIDTH
    }

    /// Interleave equal lengths of Cb and Cr. Reject inconsistent lengths before writing.
    pub fn pack(self, u: &[u8], v: &[u8], uv: &mut [u8]) -> bool {
        if u.len() != v.len() || u.len().checked_mul(2) != Some(uv.len()) {
            return false;
        }
        #[cfg(target_arch = "x86_64")]
        if let Some(avx2) = self.native_pack {
            avx2.pack(u, v, uv);
        } else {
            dispatch!(self.level, s => layout::interleave(s, u, v, uv));
        }
        #[cfg(not(target_arch = "x86_64"))]
        dispatch!(self.level, s => layout::interleave(s, u, v, uv));
        let n = u.len() / WIDTH * WIDTH;
        for (i, pair) in uv[2 * n..].as_chunks_mut::<2>().0.iter_mut().enumerate() {
            pair.copy_from_slice(&[u[n + i], v[n + i]]);
        }
        true
    }

    /// Deinterleave Cb and Cr. Reject inconsistent lengths before writing.
    pub fn split(self, uv: &[u8], u: &mut [u8], v: &mut [u8]) -> bool {
        if u.len() != v.len() || u.len().checked_mul(2) != Some(uv.len()) {
            return false;
        }
        dispatch!(self.level, s => layout::deinterleave(s, uv, u, v));
        let n = u.len() / WIDTH * WIDTH;
        for (i, pair) in uv[2 * n..].as_chunks::<2>().0.iter().enumerate() {
            u[n + i] = pair[0];
            v[n + i] = pair[1];
        }
        true
    }

    /// Run a conversion over the visible output extent, in pixels.
    ///
    /// # Panics
    /// Planes must have the layout required by the operation, with strides
    /// and buffers covering all referenced samples. Each grid must cover
    /// its output and refer only to valid input positions.
    pub fn convert(
        self,
        op: Conversion<'_>,
        size: [usize; 2],
        src: &[Plane<'_>],
        dst: &mut [PlaneMut<'_>],
    ) {
        // Byte kernels use the selected width. Floating point groups are
        // always 128 bits. Match the ambient target for callback inlining.
        let level = match op {
            Conversion::HalfI420 | Conversion::Swap => self.level,
            _ if self.level.is_fallback() => self.level,
            _ => Level::baseline(),
        };
        dispatch!(level, s => convert::run(s, op, size, src, dst));
    }
}

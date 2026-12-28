//! Bind existing AVX2 or NEON prediction to decoder block writes.
#[cfg(target_arch = "x86_64")]
use super::super::avx2::{predict_chroma, predict_luma};
#[cfg(target_arch = "aarch64")]
use super::super::neon::{predict_chroma, predict_luma};
use super::BlockFns;

fn luma(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    phase: [u8; 2],
) {
    // SAFETY: detect checks the instruction set before returning this table.
    unsafe {
        match w {
            16 => predict_luma::<16>(dst, dst_stride, src, stride, h, phase),
            8 => predict_luma::<8>(dst, dst_stride, src, stride, h, phase),
            _ => predict_luma::<4>(dst, dst_stride, src, stride, h, phase),
        }
    }
}

fn chroma(
    dst: &mut [u8],
    dst_stride: usize,
    src: &[u8],
    stride: usize,
    [w, h]: [usize; 2],
    phase: [u8; 2],
) {
    let phase = phase.map(|v| v & 7);
    // SAFETY: as for luma.
    unsafe {
        match w {
            8 => predict_chroma::<8>(dst, dst_stride, src, stride, h, phase),
            4 => predict_chroma::<4>(dst, dst_stride, src, stride, h, phase),
            _ => predict_chroma::<2>(dst, dst_stride, src, stride, h, phase),
        }
    }
}

// The same functions, compiled with the detected instruction set.
macro_rules! compile {
    ($($name:ident($($arg:ident: $kind:ty),*);)* @weighted $($mix:ident($($p:ident: $t:ty),*);)*) => {
        mod kernels {
            $(
                #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2"))]
                #[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
                pub fn $name($($arg: $kind),*) {
                    super::super::$name($($arg),*);
                }
            )*
            $(
                #[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2"))]
                #[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
                #[allow(clippy::too_many_arguments)]
                pub fn $mix($($p: $t),*) {
                    super::super::$mix(crate::vectors::baseline(), $($p),*);
                }
            )*
        }
        pub(super) static TABLE: BlockFns = BlockFns {
            luma,
            chroma,
            // SAFETY: detect checks the instruction set before returning this table.
            $($name: |$($arg),*| unsafe { kernels::$name($($arg),*) },)*
            $($mix: |$($p),*| unsafe { kernels::$mix($($p),*) },)*
        };

        // A wider token helps weight multiplication and shifting. Keep
        // the normal table for transforms, averages and prediction.
        #[cfg(target_arch = "x86_64")]
        mod v3 {
            $(
                #[target_feature(enable = "avx2,bmi1,bmi2,cmpxchg16b,f16c,fma,fxsr,lzcnt,movbe,popcnt,xsave")]
                #[allow(clippy::too_many_arguments)]
                pub fn $mix($($p: $t),*) {
                    super::super::$mix(fearless_simd::Avx2::assume_supported(), $($p),*);
                }
            )*
        }
        #[cfg(target_arch = "x86_64")]
        pub(super) static V3: BlockFns = BlockFns {
            // SAFETY: detect requires the full x86-64-v3 feature set.
            $($mix: |$($p),*| unsafe { v3::$mix($($p),*) },)*
            ..TABLE
        };
    };
}

compile! {
    average(dst: &mut [u8], a: usize, src: &[u8], b: usize, size: [usize; 2]);
    add_4x4(dst: &mut [u8], stride: usize, block: &[i16; 16]);
    add_8x8(dst: &mut [u8], stride: usize, block: &[i16; 64]);
    add_flat(dst: &mut [u8], stride: usize, size: usize, dc: i16);
    @weighted
    scale(dst: &mut [u8], a: usize, size: [usize; 2], w: i32, offset: i32, shift: u32);
    combine(
        dst: &mut [u8], a: usize, src: &[u8], b: usize,
        size: [usize; 2], w: [i32; 2], offset: i32, shift: u32
    );
}

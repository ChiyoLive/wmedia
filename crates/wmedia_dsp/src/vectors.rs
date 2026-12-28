//! Fixed-width kernels use the build target's guaranteed vector level.
//! There is no CPU detection or indirect call inside a block.
use fearless_simd::Simd;

// Exercise the library fallback in native unit tests. Integration tests
// link the ordinary library and therefore also exercise the build target.
#[cfg(all(test, not(target_arch = "wasm32")))]
#[inline]
pub(crate) fn baseline() -> impl Simd {
    fearless_simd::Fallback::new()
}

#[cfg(any(not(test), target_arch = "wasm32"))]
#[inline]
pub(crate) fn baseline() -> impl Simd {
    #[cfg(all(
        any(target_arch = "x86", target_arch = "x86_64"),
        target_feature = "sse2",
        target_feature = "fxsr"
    ))]
    {
        fearless_simd::Level::baseline().as_sse2().unwrap()
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        fearless_simd::Level::baseline().as_neon().unwrap()
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        fearless_simd::Level::baseline().as_wasm_simd128().unwrap()
    }
    #[cfg(not(any(
        all(
            any(target_arch = "x86", target_arch = "x86_64"),
            target_feature = "sse2",
            target_feature = "fxsr"
        ),
        all(target_arch = "aarch64", target_feature = "neon"),
        all(target_arch = "wasm32", target_feature = "simd128")
    )))]
    {
        fearless_simd::Fallback::new()
    }
}

#[cfg(any(feature = "h264", feature = "mp3", feature = "vp8", feature = "vp9"))]
#[inline(always)]
pub(crate) fn transpose<S: Simd, V: fearless_simd::SimdBase<S> + fearless_simd::SimdInto<V, S>>(
    [a, b, c, d]: [V; 4],
) -> [V; 4] {
    const { assert!(V::LEN == 4) };
    let (ac0, ac1) = a.interleave(c);
    let (bd0, bd1) = b.interleave(d);
    let (a, b) = ac0.interleave(bd0);
    let (c, d) = ac1.interleave(bd1);
    [a, b, c, d]
}

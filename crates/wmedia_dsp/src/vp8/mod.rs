//! VP8 kernels that work directly on a picture. The results are those of
//! RFC 6386.
//!
//! Ported in part from libvpx 1.17.0: `vp8/common/filter.c`, `idctllm.c` and
//! `loopfilter_filters.c`. See `LICENSE-libvpx`.

pub use crate::edge::{Edge, Limits};

mod dispatch;
mod portable;
pub use dispatch::Vp8Fns;
// The native table uses the portable Walsh transform directly.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little"),
    all(target_arch = "wasm32", target_feature = "simd128")
))]
pub(crate) use portable::walsh;
/// Rows and columns that a source window has before the block.
pub const BEFORE: usize = 2;
/// Rows and columns that a source window has more than the block.
pub const AROUND: usize = 5;

pub(crate) const SIX_TAP: [[i32; 6]; 8] = [
    [0, 0, 128, 0, 0, 0],
    [0, -6, 123, 12, -1, 0],
    [2, -11, 108, 36, -8, 1],
    [0, -9, 93, 50, -6, 0],
    [3, -16, 77, 77, -16, 3],
    [0, -6, 50, 93, -9, 0],
    [1, -8, 36, 108, -11, 2],
    [0, -1, 12, 123, -6, 0],
];

#[cfg(test)]
mod tests {
    use super::Vp8Fns;

    #[test]
    fn signed_lobes_clip_before_the_second_pass_and_leave_padding_intact() {
        // At half phase a 128-valued impulse reproduces the filter taps.
        let src: [u8; 60] = std::array::from_fn(|i| if i % 10 == 3 { 128 } else { 0 });
        let mut dst = [213; 7];
        let f = Vp8Fns::portable();
        f.six_tap(&mut dst, 7, &src, 10, [5, 1], [4, 4]);
        assert_eq!(dst, [77, 77, 0, 3, 0, 213, 213]);
        f.bilinear(&mut dst, 7, &src, 10, [5, 1], [4, 4]);
        assert_eq!(dst, [64, 64, 0, 0, 0, 213, 213]);
    }

    // The native property tests are unavailable on wasm32. Include all
    // codec block shapes and phases in the module tests on every target.
    #[test]
    fn prediction_tables_agree_for_codec_blocks_and_preserve_padding() {
        let src: [u8; 24 * 21] = std::array::from_fn(|i| ((i * 73) ^ (i * i / 7)) as u8);
        for size in [[4, 4], [8, 4], [8, 8], [16, 8], [16, 16]] {
            for phase in 0..64 {
                let xy = [phase % 8, phase / 8];
                for predict in [Vp8Fns::six_tap, Vp8Fns::bilinear] {
                    let run = |table: &Vp8Fns| {
                        let mut dst = [213; 16 * 19 + 2];
                        predict(table, &mut dst[1..], 19, &src, 24, size, xy);
                        assert_eq!(dst[0], 213);
                        assert_eq!(dst[16 * 19 + 1], 213);
                        for (row, line) in dst[1..].as_chunks::<19>().0.iter().enumerate() {
                            let end = if row < size[1] { size[0] } else { 0 };
                            assert!(line[end..].iter().all(|&x| x == 213));
                        }
                        dst
                    };
                    assert_eq!(run(Vp8Fns::portable()), run(Vp8Fns::detect()));
                }
            }
        }
    }

    #[test]
    fn dc_only_blocks_apply_independently() {
        let mut coefficients = [0; 32];
        coefficients[0] = 64;
        coefficients[16] = -64;
        let mut pixels = [4; 36];
        let f = Vp8Fns::portable();
        f.add_pair(&mut pixels, 9, &coefficients);
        for &row in pixels.as_chunks::<9>().0 {
            assert_eq!(row, [12, 12, 12, 12, 0, 0, 0, 0, 4]);
        }
        assert_eq!(f.walsh(coefficients.first_chunk().unwrap()), [8; 16]);
    }
}

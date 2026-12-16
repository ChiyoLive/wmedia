# wmedia_dsp

Portable reference kernels for media processing. The H.264 module provides 4×4 forward and inverse integer transforms, SATD, a 2×2 Hadamard transform for 4:2:0 chroma DC and strong and weak deblocking for a single edge line. Quantization policy belongs to the encoder.

## Motion prediction and search

For variance AQ, `luma_variance` returns the population variance rounded down over the visible pixels of a full or cropped macroblock. It computes the sum and squared norm before dividing, preserving the fractional part of the mean. Full 16×16 blocks use AVX2 where available.

`gradient_offset` estimates a translation from a 16×16 source and an integer-pixel reference origin. It needs a one-pixel reference margin on all sides. The scalar and AVX2 implementations accumulate five integer dot products and use the same 2×2 solve. Each signed output is in quarter pixels, clamped to −3 through +3. A singular system or incomplete footprint returns `None`. Verify the estimate with the actual H.264 interpolation and motion cost.

Choose a table once per session with `DspFns::detect()`. On little-endian AArch64 with NEON, the selected table accelerates interior 4×4 luma and chroma prediction and 16-pixel-wide luma SAD (full or staggered). On x86-64 with AVX2 the table accelerates fractional 16×16 luma prediction and 16-wide fractional SAD, including cropped heights and replicated borders. AVX2 also handles 4×4 chroma interpolation with a complete 5×5 footprint, 16×16 SATD and batched inter transform and quantization. AVX2 accelerates full integer SAD for 16×16 blocks. Narrow luma SAD uses the portable implementation. Unsupported CPUs use the portable `DspFns::scalar()` table. For complete luma macroblocks, use `luma_16x16` and `satd_16x16` with raster-order byte arrays. `inter_levels` accepts encoder-selected `Quant4` factors and returns a nonzero mask in syntax order. Initialize or ignore unmarked output blocks. NEON also filters four weak luma lines together.

`satd_dc_16x16` returns the regular 4×4 SATD sum in each 8×8 quadrant plus one quarter of the absolute sum of its signed residuals, rounded down. AVX2 reuses the signed Hadamard DC coefficients. Opposite biases inside a quadrant cancel in the additional term.

For interior 16×16 blocks, `axial_costs` on AVX2 and NEON scores 13 positions on the same staggered grid. Index 0 is the centre. Subsequent triples give quarter, half and three-quarter offsets to the left, right, above and below. The reference needs three pixels of margin on every side. Use `padded_axial_costs` to replicate the missing taps once for the entire batch at borders. The caller must still reject positions outside the search limits. On AVX2, `staggered_cross` is cheaper when only the centre, half and quarter offsets are needed. Both calls take integer centre coordinates and return `None` when the batch is unavailable.

`Plane8` borrows an 8-bit plane with a byte stride. Supply the coded extent of the reference and the visible extent of the source block. The integer footprint must fit. Integer luma SAD on NEON checks a 16-wide footprint once, accumulates four rows at a time and handles the final one to three rows separately. Fractional six-tap luma kernels need two pixels before and three after the block on the filtered axes. Bilinear chroma prediction needs just one extra sample to the right and below. At an edge, the kernel uses a replicated border or the scalar path. Narrow SAD inputs also use scalar code. Positions are absolute, in quarter samples for luma and eighth samples for chroma.

```rust
use wmedia_core::Plane;
use wmedia_dsp::h264::{DspFns, Plane8, Sampling};

let dsp = DspFns::detect();
let pixels = [64; 16];
let block = Plane8::new(Plane { data: &pixels, stride: 4 }, 4, 4).unwrap();
assert_eq!(dsp.luma_4x4(block, [1, 2]), Some([64; 16]));
assert_eq!(dsp.luma_sad(block, block, [1, 2], Sampling::Full, 500), Some(0));
```

For native differential tests and per-kernel benchmarks, run these commands from the workspace.

```sh
cargo test --locked -p wmedia_dsp
cargo bench --locked -p wmedia_dsp --bench h264
```

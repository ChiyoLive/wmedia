# wmedia_dsp

Portable reference kernels for media processing. The H.264 module provides 4×4 forward and inverse integer transforms, SATD, a 2×2 Hadamard transform for 4:2:0 chroma DC and strong and weak deblocking for a single edge line. Quantization policy belongs to the encoder.

## Motion prediction and search

Choose a table once per session with `DspFns::detect()`. On little-endian AArch64 with NEON, the selected table accelerates interior 4×4 luma and chroma prediction and 16-pixel-wide luma SAD (full or staggered). On x86-64 with AVX2 the table accelerates fractional 16×16 luma prediction and 16-wide fractional SAD, including cropped heights and replicated borders. AVX2 also handles 4×4 chroma interpolation with a complete 5×5 footprint, 16×16 SATD and batched inter transform and quantization. Full integer SAD and narrow luma blocks retain the portable implementation on x86-64. Unsupported CPUs use the portable `DspFns::scalar()` table. For complete luma macroblocks, use `luma_16x16` and `satd_16x16` with raster-order byte arrays. `inter_levels` accepts encoder-selected `Quant4` factors and returns a nonzero mask in syntax order. Initialize or ignore unmarked output blocks. NEON also filters four weak luma lines together and processes an entire eight-line 4:2:0 chroma edge with `chroma_edge`. Supply a slice starting at p1 and four strengths in edge order, one for each pair of lines.

`variance_16x16` computes integer population variance for adaptive quantization. It uses the Arm dot-product extension for full macroblocks. Partial blocks at cropped edges count only visible pixels.

The `scaled_rms_16x16` kernel returns four integer costs in quadrant order. Each cost is the floor of 64 times the root mean square luma difference within an 8×8 block. The NEON implementation matches the scalar integer square root for every possible quadrant sum of squares.

`block_error` sums squared differences for a complete 8×8 or 16×16 block. A skip probe can copy the prediction in the same pass and reject a partial sum above its limit. The encoder uses the same kernel without a copy for reconstructed blocks. On little-endian AArch64 with NEON and dot-product instructions, both this kernel and `scaled_rms_16x16` accumulate squared differences with unsigned dot products.

`spatial_satd_16x16` measures local detail using the rounded mean of each 8×8 quadrant. It sums the same sixteen 4×4 costs as `satd_16x16`. NEON computes and broadcasts each mean without building a 256-byte predictor.

`luma_edge` processes sixteen luma lines starting at p3. A vertical edge needs eight columns and sixteen rows, a horizontal edge sixteen columns and eight rows. Pass four strengths in edge order. Each covers four lines. Use 0–3 on ordinary edges and four strengths of 4 for a strong intra boundary. NEON processes two groups of eight lines, using the original samples on both sides of each boundary. Invalid strengths or an incomplete footprint leave the output unchanged.

On NEON, `sparse_search` searches an 8×8 luma quadrant using its 16 even-row, even-column samples. The three successive diamond steps can move the centre by at most seven whole pixels. The caller checks motion range and macroblock boundaries. The DSP validates the full 22×22 footprint and returns `None` if this search needs a border fallback or the kernel is unavailable.

`luma_cross` shares six-tap filters across a 16×16 prediction and its left, right, up and down neighbours one quarter sample away. The NEON kernel needs three extra samples on every side. If the position or CPU is unsupported, it returns `false` and the caller evaluates individual predictions with `luma_16x16`.

`chroma_pixels` predicts an 8×8 region as eight rows of bytes (`Chroma8`). NEON shares horizontal interpolation between rows when the full 9×9 footprint fits. The edge path reuses the 4×4 predictor. Use `chroma_8x8` for the same prediction as four raster-ordered blocks of integers.

`chroma_levels` accepts a `Chroma8` source, a `Chroma8` prediction and the encoder's `Quant4` factors. It returns four unquantized DC terms for the separate 2×2 Hadamard transform and a mask of tiles with nonzero quantized AC. Bit zero refers to the top left, followed by the top right, bottom left and bottom right. Marked tiles have zero in their DC slot. Unmarked output tiles keep their previous contents.

`intra16_levels` uses the same operation on 16×16 luma. The sixteen DC values follow the spatial 4×4 grid in raster order. The mask and AC blocks follow H.264 coding order, completing each 8×8 quadrant before the next. This distinction is tested with a single active tile at every position. AArch64 uses the same paired NEON transform as inter luma and chroma.

The High profile `forward_8x8` kernel transforms one quadrant of a source and predictor pair. Both backends apply the horizontal pass first and keep signed rounding between passes.

`add_inverse_8x8` takes raster-ordered dequantized coefficients and reconstructs one quadrant of the predictor in place. The scalar and NEON paths keep signed 32-bit intermediates through both inverse passes, round by adding 32 before the six-bit shift and clip reconstructed pixels to 0–255. Other quadrants stay untouched.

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

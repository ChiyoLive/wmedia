# wmedia_dsp

Portable reference kernels for media processing. The H.264 module provides 4×4 forward and inverse integer transforms, SATD, a 2×2 Hadamard transform for 4:2:0 chroma DC and strong and weak deblocking for a single edge line. Quantization policy belongs to the encoder.

## Motion prediction and search

Choose a table once per session with `DspFns::detect()`. On little-endian AArch64 with NEON, the selected table accelerates interior 4×4 luma and chroma prediction and 16-pixel-wide luma SAD (full or staggered). On x86-64 with AVX2 the table accelerates fractional 16×16 luma prediction and 16-wide fractional SAD, including cropped heights and replicated borders. AVX2 also handles 4×4 chroma interpolation with a complete 5×5 footprint, 16×16 SATD and batched inter transform and quantization. Full integer SAD and narrow luma blocks retain the portable implementation on x86-64. Unsupported CPUs use the portable `DspFns::scalar()` table. For complete luma macroblocks, use `luma_16x16` and `satd_16x16` with raster-order byte arrays. `inter_levels` accepts encoder-selected `Quant4` factors and returns a nonzero mask in syntax order. Initialize or ignore unmarked output blocks. NEON also filters four weak luma lines together.

On NEON, `sparse_search` searches an 8×8 luma quadrant using its 16 even-row, even-column samples. The three successive diamond steps can move the centre by at most seven whole pixels. The caller checks motion range and macroblock boundaries. The DSP validates the full 22×22 footprint and returns `None` if this search needs a border fallback or the kernel is unavailable.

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

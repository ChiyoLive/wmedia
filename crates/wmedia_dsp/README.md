# wmedia_dsp

Media kernels follow the [workspace DSP policy](../../DESIGN.md#dsp-policy-for-every-package). The H.264, [VP8 and VP9](#vp8-and-vp9), audio and pixel kernels share the library fallback across targets. The H.264 module provides 4×4 forward and inverse integer transforms, SATD, a 2×2 Hadamard transform for 4:2:0 chroma DC and strong and weak deblocking for a single edge line. Quantization policy belongs to the encoder.

The [SIMD comparison](experiments/simd/README.md) measures handwritten intrinsics and `fearless_simd` for UV layout, DCT-IV rotations and Opus pitch correlation in an isolated workspace. The [H.264 encoding experiment](experiments/h264/README.md) compares a shared vector implementation with the existing AVX2 and NEON paths.

## Backend boundaries

Follow the [DSP module boundaries](../../DESIGN.md#dsp-module-boundaries). Keep each module's public names in `mod.rs`. Put input checks and backend selection in `dispatch.rs`, and group the portable computations by operation. Callers use the public API regardless of CPU. Platform code owns its own instruction and memory safety requirements.

For direct callers of `Rotations`, `DspFns`, `BlockFns`, `Vp8Fns` and `Vp9Fns`, the old `scalar()` constructor is now `portable()`. It selects the shared implementation and can still use SIMD. For normal dispatch use `Sample::kernels()` for VP9 and `detect()` for the other four types.

- [Opus](src/opus/mod.rs) groups [portable kernels](src/opus/portable/mod.rs) by operation. The [correlation entry point](src/opus/dispatch.rs) validates lengths and dispatches once per call. The other operations use the target’s guaranteed vector level directly.
- [H.264](src/h264/mod.rs) uses two tables for [encoding](src/h264/dispatch.rs) and [decoding](src/h264/dispatch/blocks.rs). `portable()` selects [base kernels](src/h264/portable/mod.rs) at the compilation target’s guaranteed vector level. `detect()` retains the [AVX2](src/h264/x86/avx2.rs) and [NEON](src/h264/aarch64/neon.rs) overrides. Native unit tests force the library fallback. Integration tests exercise the ordinary build. Scalar code handles one sample or edge line, a 2×2 DC transform and short tails.
- [Pixel](src/pixel/mod.rs) separates [sampling data](src/pixel/types.rs), [dispatch](src/pixel/dispatch.rs) and [portable kernels](src/pixel/portable/mod.rs). The only handwritten override is [AVX2 packing](src/pixel/x86/avx2.rs). Its private token can only be constructed after detecting AVX2. The common entry point rejects invalid lengths and finishes the final incomplete block.
- `Layout::convert` accepts a `Conversion` with borrowed `Grid` views. The caller validates the planes and provides the output dimensions. No sample tables are copied and no backend is selected inside a pixel loop.

The features `h264`, `vp8`, `vp9`, `pixel`, `audio`, `dct4`, `aac`, `aac_dec`, `he_aac_dec`, `opus`, `pcm`, `flac`, `mp3` and `vorbis` select the respective groups of kernels. None is on by default.

## Audio kernels

- [Shared sample operations](src/audio/mod.rs) cover gain, mixing, windowing, mid/side conversion and products. Independent products can run together. Reductions keep the codec’s addition order and precision. The `audio` feature alone enables no codec.
- [AAC](src/aac/mod.rs) uses `audio` and `dct4` for AAC-LC. The base folds the input, applies windows, combines overlapping blocks and processes bands. It keeps the four independent sums and whole-group limit of the encoder’s TNS estimator. The codec owns the psychoacoustic model, filter history, bit allocation and bitstream. The pre-echo limiter retains its [libxaac attribution](./NOTICE).
- [HE-AAC](src/he_aac/mod.rs) is compiled only with **both** `aac_dec` and `he_aac_dec`. The former includes the AAC base. The latter alone enables no implementation. The kernels work across QMF slots and frequency bands for spectral band replication and parametric stereo. They preserve time order within each prediction or feedback chain. Keep the [libxaac notice](LICENSE-libxaac) with these kernels.
- [Opus](src/opus/mod.rs) uses `audio` for SILK and CELT. The kernels include fixed- and floating-point prediction, sample conversion, pre-emphasis, mode transitions, band operations and the CELT MDCT. SILK history scaling narrows after the shift. The Q12 analysis filter wraps intermediate sums and saturates only its final result. The [mixed-radix FFT](src/opus/portable/fft.rs) uses the codec’s 480-point circle, packed at compile time for the four transform sizes. Intermediate groups store four real values followed by four imaginary values. The first and final stages keep ordinary complex samples at the API boundary. No per-frame table allocation or new transform buffer is required.

The [stereo-width kernel](src/opus/portable/pcm.rs) accumulates left and right energies and their cross product. Each group of four stereo frames keeps sample order for all three sums. An incomplete final group contributes nothing, including the last two frames of a 2.5 ms input at 12 kHz.

The [Opus analysis kernels](src/opus/portable/analysis.rs) mix interleaved PCM, apply a symmetric slope to two overlapping 480-sample windows and project 16 log energies onto eight cepstral coefficients. The network accumulates signed 8-bit weights in input order across 32 dense outputs or 24 gate outputs. The final layer has only two outputs and uses the local tail loop.

Opus kernels retain the [Opus attribution](./NOTICE) and [license](LICENSE-Opus).

## File audio kernels

[FileDecoder](../wmedia_audio_file/README.md) owns packet validation, track state, timing and presentation trimming. The `pcm` feature alone is sufficient for its uncompressed formats. The other formats are optional.

- [PCM](src/pcm/mod.rs) converts unsigned 8-bit and little-endian signed 16/24/32-bit samples to interleaved f32. Float32 input keeps finite values, including negative zero. Incomplete samples and non-finite floats fail.
- [FLAC](src/flac/mod.rs) reconstructs fixed and LPC subframes and decorrelates stereo. The nearest two taps feed the next two predictions. The remaining taps accumulate contributions to later samples in parallel. Narrow accumulators require a worst-case bound on every partial sum. A 33-bit side signal uses 64-bit products. One to three taps stay local.
- [MP3](src/mp3/mod.rs) performs antialiasing, hybrid synthesis, frequency inversion and polyphase synthesis. Independent subbands or time slots share lanes. Mixed block boundaries and the last pair of slots keep their original order. Retain the [mp3dec license](LICENSE-mp3dec) and [attribution](./NOTICE).
- [Vorbis](src/vorbis/mod.rs) covers channel decoupling, unfolding the shared DCT-IV and lapping short and long windows. The decoder chooses the windows and keeps the preceding block.

## Opus pitch correlation

The `opus` feature provides `opus::pitch_xcorr` for SILK and CELT pitch search, linear prediction and packet loss concealment. For each lag `k`, it takes the inner product of `x` and `y[k..k + x.len()]`. Unaligned slices need no padding.

[`fearless_simd`](https://github.com/linebender/fearless_simd) selects the instruction set at runtime on x86 and at build time on AArch64 and WebAssembly. Each lane accumulates one lag in sample order with separate multiplication and addition. Two vectors cover up to 32 lags per pass. With five lags, for example, the vectors cover lags 0 through 3 and 1 through 4. Their common sums agree bit for bit. One to three remaining lags use a local inner product in sample order. On machines without SIMD the same algorithm runs through the library fallback. The [pitch tests](tests/opus.rs) check the mathematical definition bit for bit. A unit test forces fallback for lengths around the vector boundaries.

```sh
cargo test --locked -p wmedia_dsp --features opus --lib --test opus
cargo bench --locked -p wmedia_dsp --features opus --bench opus
```

## CPU pixel conversion

`Tap::linear` and `Cubic::new` prepare two or four taps at each sample position. The cubic kernel uses Catmull-Rom weights and repeats edge samples. `Matrix` supports BT.601, BT.709 and BT.2020 non-constant luminance.

Enable `pixel` directly or through `wmedia_scale`. With the `wmedia` facade, enable `scale` to compile the pixel kernels and `dsp` to expose them. `pixel::Layout::portable()` uses `fearless_simd` with blocks of 32 pairs on x86-64 and 16 elsewhere. `Layout::detect()` permits native specializations. Both finish short chroma rows and tails one pair at a time. Pass only visible bytes. Length mismatches return false before touching either output. The portable matrix and interpolation kernels use continuous byte values, with one quantization at the end. The [converter](../wmedia_scale/README.md) owns the geometry, border policy and sampling tables.

The [row tests](tests/pixel.rs) generate separate offsets for Cb, Cr and interleaved chroma. The detected, portable and forced fallback paths must reproduce the expected bytes and leave every guard untouched. The [microbenchmarks](benches/pixel.rs) use 960 and 961 pairs to cover full vectors and a short tail. They also time the portable BT.709, bilinear and bicubic kernels separately. For complete frames use the [scale benchmark](../wmedia_bench/README.md#cpu-pixel-conversion).

```sh
cargo test --locked --release -p wmedia_dsp --features pixel --test pixel
cargo bench --locked -p wmedia_dsp --features pixel --bench pixel
```

## DCT-IV rotations

`dct4::Dct4` prepares a scaled cosine transform of length 32 through 4096 (powers of two). AAC and Vorbis can share it. `run` reuses all storage, including FFT scratch. For 32 or 64 samples, `side_by_side` also supports eight transforms in parallel.

`dct4::Rotations::detect()` selects AVX2 on x86-64 when available. `Rotations::portable()` uses the [common vector kernels](src/dct4/portable/mod.rs). The [plan](src/dct4/dispatch.rs) selects the library level once. Both paths use the same [FFT](src/dct4/portable/fft.rs), which computes four butterflies in parallel with `fearless_simd`. The eight-lane plan also rotates eight independent inputs at a time. AAC uses both rotations for blocks of 128 and 1024 real samples. For a block of 2N samples, pass N pairs of cosine and sine weights and N samples each of the real and imaginary parts. N must be divisible by eight. Unaligned buffers need no padding.

`pre` pairs even and reversed odd samples and rotates them into split arrays for the FFT. `post` rotates the FFT output, negates and reverses the imaginary part, and interleaves it with the real part. Both backends keep the order of the floating-point operations and avoid fused multiply-add.

```sh
cargo test --locked -p wmedia_dsp --features dct4 --lib --test dct4
cargo bench --locked -p wmedia_dsp --features dct4 --bench dct4
```

## H.264 preview and chroma costs

The [preview kernels](src/h264/portable/preview.rs) use the build target’s guaranteed vector level. They average the centre 2×2 pixels of each complete 4×4 cell and compute absolute differences, histogram distances and the five sums used for correlation. The encoder supplies the two centre rows, clips the visible edges and chooses sample positions. Chroma search uses the same packed absolute differences on contiguous 8×8 blocks. The [preview benchmarks](benches/h264.rs) keep each input length visible to the compiler as in the encoder.

## H.264 coefficient arithmetic

The encoder and decoder share [DC transforms](src/h264/portable/transform.rs). The unnormalized 4×4 luma transform operates on a raster grid. Applying it twice scales the input by 16. The 2×2 chroma butterfly combines four values directly. Its inverse scaling uses one vector and an arithmetic right shift without rounding.

The [coefficient kernels](src/h264/portable/quant.rs) support blocks of 4, 16 or 64 coefficients. `quantize` preserves signs and uses the encoder's bias. For 4×4 and 8×8 trellis search, `nearest_levels` returns unsigned magnitudes rounded to the nearest level. `rescale` rounds halfway cases toward positive infinity and keeps 32-bit wraparound for damaged decoder inputs. `inverse_step` adds one basis contribution before rounding the reconstructed residual.

For intra prediction, `intra_sad` returns vertical, horizontal and DC costs for an 8×8 or 16×16 block. `intra_plane` returns the 16×16 plane and its cost. The encoder decides which modes are legal and resolves ties. The [boundary tests](src/h264/portable/coeff_tests.rs) cover signed shifts, clipping, quadrant selection and worst-case sums.

## Motion prediction and search

For variance AQ, `luma_variance` returns the population variance rounded down over the visible pixels of a full or cropped macroblock. It computes the sum and squared norm before dividing, preserving the fractional part of the mean. Full 16×16 blocks use AVX2 where available.

`gradient_offset` estimates a translation from a 16×16 source and an integer-pixel reference origin. It needs a one-pixel reference margin on all sides. The portable and AVX2 implementations accumulate five integer dot products and use the same 2×2 solve. Each signed output is in quarter pixels, clamped to −3 through +3. A singular system or incomplete footprint returns `None`. Verify the estimate with the actual H.264 interpolation and motion cost.

Choose a table once per session with `DspFns::detect()`. On little-endian AArch64 with NEON, the selected table accelerates interior 4×4 luma and chroma prediction and 16-pixel-wide luma SAD (full or staggered). On x86-64 with AVX2 the table accelerates fractional 16×16 luma prediction and 16-wide fractional SAD, including cropped heights and replicated borders. AVX2 also handles 4×4 chroma interpolation with a complete 5×5 footprint, 16×16 SATD and batched inter transform and quantization. AVX2 accelerates full integer SAD for 16×16 blocks. Narrow luma SAD uses the portable implementation. Unsupported CPUs use the portable `DspFns::portable()` table. For complete luma macroblocks, use `luma_16x16` and `satd_16x16` with raster-order byte arrays. `inter_levels` accepts encoder-selected `Quant4` factors and returns a nonzero mask in syntax order. Initialize or ignore unmarked output blocks. NEON and AVX2 also filter weak edges. For an eight-line 4:2:0 `chroma_edge`, supply a slice starting at p1 and four strengths, one for each pair of lines.

`satd_dc_16x16` returns the regular 4×4 SATD sum in each 8×8 quadrant plus one quarter of the absolute sum of its signed residuals, rounded down. AVX2 reuses the signed Hadamard DC coefficients. Opposite biases inside a quadrant cancel in the additional term.

For interior 16×16 blocks, `axial_costs` on AVX2 and NEON scores 13 positions on the same staggered grid. Index 0 is the centre. Subsequent triples give quarter, half and three-quarter offsets to the left, right, above and below. The reference needs three pixels of margin on every side. Use `padded_axial_costs` to replicate the missing taps once for the entire batch at borders. The caller must still reject positions outside the search limits. On AVX2, `staggered_cross` is cheaper when only the centre, half and quarter offsets are needed. Both calls take integer centre coordinates and return `None` when the batch is unavailable.

`variance_16x16` computes integer population variance for adaptive quantization. It uses the Arm dot-product extension for full macroblocks. Partial blocks at cropped edges count only visible pixels.

`quadrant_variance_q12` measures each 8×8 quadrant in raster order and scales its variance by 4096. Full 16×16 macroblocks use AVX2 or the Arm dot-product extension when available. Cropped blocks use visible samples only. Empty quadrants return zero.

The `scaled_rms_16x16` kernel returns four integer costs in quadrant order. Each cost is the floor of 64 times the root mean square luma difference within an 8×8 block. NEON and AVX2 match the scalar integer square root. `sad_16x16` returns absolute differences summed over the same quadrants. The B search can reuse these four costs across whole and split predictions.

On AVX2, `intra8_satd` computes the full 8×8 Hadamard spectrum once. Vertical and horizontal predictions each change a single frequency axis. A constant prediction changes only the DC coefficient. The three costs are rounded independently, as in three calls to `satd_8x8`.

`block_error` sums squared differences for a complete 8×8 or 16×16 block. A skip probe can copy the prediction in the same pass and reject a partial sum above its limit. The encoder uses the same kernel without a copy for reconstructed blocks. On little-endian AArch64 with NEON and dot-product instructions, both this kernel and `scaled_rms_16x16` accumulate squared differences with unsigned dot products.

`spatial_satd_16x16` measures local detail using the rounded mean of each 8×8 quadrant. It sums the same sixteen 4×4 costs as `satd_16x16`. NEON computes and broadcasts each mean without building a 256-byte predictor.

`luma_edge` processes sixteen luma lines starting at p3. A vertical edge needs eight columns and sixteen rows, a horizontal edge sixteen columns and eight rows. Pass four strengths in edge order. Each covers four lines. Use 0–3 on ordinary edges and four strengths of 4 for a strong intra boundary. NEON processes two groups of eight lines, using the original samples on both sides of each boundary. Invalid strengths or an incomplete footprint leave the output unchanged.

On NEON, `sparse_search` searches an 8×8 luma quadrant using its 16 even-row, even-column samples. The three successive diamond steps can move the centre by at most seven whole pixels. The caller checks motion range and macroblock boundaries. The DSP validates the full 22×22 footprint and returns `None` if this search needs a border fallback or the kernel is unavailable.

`luma_cross` shares six-tap filters across a 16×16 prediction and its left, right, up and down neighbours one quarter sample away. The AVX2 and NEON kernels need three extra samples on every side. AVX2 supports all 16 centre phases, including the two axial half samples. If the position or CPU is unsupported, it returns `false` and the caller evaluates individual predictions with `luma_16x16`.

`chroma_pixels` predicts an 8×8 region as eight rows of bytes (`Chroma8`). NEON shares horizontal interpolation between rows when the full 9×9 footprint fits. The edge path reuses the 4×4 predictor. The existing `chroma_8x8` returns the same byte rows. Use `chroma_blocks` for four raster-ordered blocks of integers.

`chroma_levels` accepts a `Chroma8` source, a `Chroma8` prediction and the encoder's `Quant4` factors. It returns four unquantized DC terms for the separate 2×2 Hadamard transform and a mask of tiles with nonzero quantized AC. Bit zero refers to the top left, followed by the top right, bottom left and bottom right. Marked tiles have zero in their DC slot. Unmarked output tiles keep their previous contents.

`intra16_levels` uses the same operation on 16×16 luma. The sixteen DC values follow the spatial 4×4 grid in raster order. The mask and AC blocks follow H.264 coding order, completing each 8×8 quadrant before the next. This distinction is tested with a single active tile at every position. AArch64 uses the same paired NEON transform as inter luma and chroma. AVX2 transforms four adjacent tiles together, extracts their signed DC terms and clears those lanes before quantizing AC.

The High profile `forward_quadrant_8x8` kernel transforms one quadrant of a source and predictor pair. Use `forward_8x8` for a single signed residual block. All backends apply the horizontal pass first and keep signed rounding between passes.

`add_inverse_8x8` takes raster-ordered dequantized coefficients and reconstructs one quadrant of the predictor in place. The portable and NEON paths keep signed 32-bit intermediates through both inverse passes, round by adding 32 before the six-bit shift and clip reconstructed pixels to 0–255. Other quadrants stay untouched.

`Plane8` borrows an 8-bit plane with a byte stride. Supply the coded extent of the reference and the visible extent of the source block. The integer footprint must fit. Integer luma SAD on NEON checks a 16-wide footprint once, accumulates four rows at a time and handles the final one to three rows separately. Fractional six-tap luma kernels need two pixels before and three after the block on the filtered axes. Bilinear chroma prediction needs just one extra sample to the right and below. At an edge, the kernel uses a replicated border or the portable path. Short rows and incomplete groups use the single-sample calculation. Positions are absolute, in quarter samples for luma and eighth samples for chroma.

```rust
use wmedia_core::Plane;
use wmedia_dsp::h264::{DspFns, Plane8, Sampling};

let dsp = DspFns::detect();
let pixels = [64; 16];
let block = Plane8::new(Plane { data: &pixels, stride: 4 }, 4, 4).unwrap();
assert_eq!(dsp.luma_4x4(block, [1, 2]), Some([64; 16]));
assert_eq!(dsp.luma_sad(block, block, [1, 2], Sampling::Full, 500), Some(0));
```

## Reconstruction in place

`BlockFns` serves decoders, which predict and add residuals directly in the picture. `luma` and `chroma` interpolate a whole partition, `average`, `combine` and `scale` form bidirectional and weighted prediction, and `add_4x4`, `add_8x8` and `add_flat` add inverse transforms.

`BlockFns::detect()` selects AVX2 on x86-64 and NEON on little-endian AArch64 when available. Other processors use the portable kernels from `BlockFns::portable()`. The SIMD prediction kernels share the encoder's interpolation filters. When the CPU also satisfies the library's full x86-64-v3 check, only `scale` and `combine` use a wider version of the portable arithmetic. Inverse transforms still use the base vector width for in-place reconstruction. Even a 4-pixel luma partition takes a 21-column source window, with two rows above the block and three below. A chroma partition needs one extra source column and row. Only the chosen partition is written.

For deblocking, use `luma_edge_offset` and `chroma_edge_offset` of `DspFns`, which take indexA and indexB separately. The AVX2 vertical filters transpose the validated columns and write the results back in groups, without assuming padding on the last row.

## VP8 and VP9

`vp8::Vp8Fns` and `vp9::Vp9Fns` hold the kernels of the [decoder](../wmedia_vpx_dec/README.md): prediction, inverse transforms and the loop filter, for VP9 also scaled and intra prediction. `Vp9Fns` is generic over the sample, `u8` for 8 bits and `u16` for 10. Choose a table once with `Vp8Fns::detect()` or `Sample::kernels()`. Use VP8 block widths of 4, 8 or 16 with the detected prediction kernels. Only the portable table supports widths that end in a partial group of four.

`Vp8Fns::portable()` and `Vp9Fns::portable()` select the [VP8](src/vp8/portable/mod.rs) and [VP9](src/vp9/portable/mod.rs) bases. Both use `fearless_simd`, including VP9 intra prediction and 10-bit samples. VP9 transforms run four columns at a time with 16-bit wrap for 8-bit pictures and wider intermediates for 10-bit pictures.

The [native tables](src/simd.rs) retain the existing shared schedules and AVX2, NEON and WebAssembly simd128 operations. They call the same base for operations without an override. A browser needs a module built with `-C target-feature=+simd128` to use simd128. Otherwise the base runs through the library fallback.

Both slices of a call have to contain the whole footprint of the kernel, or it panics. For prediction with a fraction this includes the samples around the block that the filter reads.

The kernels are ported in part from libvpx. See [LICENSE-libvpx](LICENSE-libvpx).

For native differential tests and per-kernel benchmarks, run these commands from the workspace.

```sh
cargo test --locked -p wmedia_dsp --all-features
cargo bench --locked -p wmedia_dsp --features opus --bench opus
cargo bench --locked -p wmedia_dsp --features h264 --bench h264
cargo bench --locked -p wmedia_dsp --features vp8,vp9 --bench vpx
```

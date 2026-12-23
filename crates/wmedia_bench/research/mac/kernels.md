# NEON and entropy coding kernels

Work that makes the encoder faster on Apple Silicon without changing its output, unless noted. All gains were measured on an Apple M1. Each percentage compares with the version just before the change, so they must not be added up.

## Which kernels matter

The first profile showed fractional motion search as the largest cost, with interpolation inside it. Later profiles moved the weight to macroblock coding, CABAC levels, deblocking and chroma. Profile again before choosing a target. Small functions are often inlined into their callers, so a sample count is only a hint.

## Motion search and prediction

| Idea | Effect | Status |
|---|---|---|
| Score a whole fractional candidate at once instead of predicting tiles | 37% to 66% more throughput with all tools on, single thread | Adopted |
| 16-wide SAD with one bounds check | 22.0 to 14.0 ns for a full block | Adopted |
| Keep the second pass of the diagonal half-sample filter in 16 bits | With the next two rows, 6% to 9% in Live. Alone, 4% to 5% on three of four diagonal benchmarks and no measurable change in whole encodes | Replaced by exact 32-bit sums, as in AVX2, with the same output |
| Interpolate one 8×8 chroma block when all tiles share a vector | See above | Adopted |
| Load a visible luma block without replicating edges | See above | Adopted |
| Interpolate packed 8-sample chroma rows, and score 13 staggered positions in one batch | 8% to 22% in ZeroLatency, 3% to 10% in Live | Adopted |
| Score the four diamond neighbours together | 3% to 5% fewer instructions | Adopted |
| Share six filtered rows between fractional neighbours | 1% to 6% fewer instructions | Adopted |
| NEON versions of the remaining scalar motion entries | Same output, needed for new search paths | Adopted |
| Stop a diamond batch halfway with a SAD lower bound | 24% of batches skipped, but no clip got faster | Rejected |
| Reconstruct DC-only blocks row by row | 0.2% to 3.5% slower | Rejected |

## Transform and reconstruction

- The 8×8 inverse transform in NEON gave 4% on the slowest Recording point and about 1% on games. Adopted.
- The 8×8 forward transform is also in NEON. It saved up to 10% of the instructions in Live together with shorter CAVLC and CABAC paths. Adopted.
- Transform and quantize inter residuals of two 4×4 blocks together, and skip reconstruction for empty blocks. Adopted.

## Deblocking

- **Problem:** The chroma edges were filtered one line at a time.
- **Idea:** Collect the four strengths of an edge and filter all eight chroma lines at once. Transpose for vertical edges.
- **Result:** 0.4% to 5% in Live, unclear in ZeroLatency.
- **Status:** Adopted. Blocks with uniform motion and no residual skip their inner edges.

## CABAC

- **Problem:** Coding coefficient levels was the largest single cost at high rates.
- **Idea:** Keep a 64-bit lower bound and write 32 bits at a time. Delay words of all ones until the carry is known.
- **Result:** 2% to 5.5% faster in Live, more at high rates.
- **Status:** Adopted. Keeping the interval in registers across the bins of a residual block came later, in `mac-dev4`.

## Build settings

Thin LTO with one code generation unit gave about 4% in Live. Cargo takes profiles only from the workspace root, so applications must set them too. `target-cpu=native` gave no consistent gain on Apple Silicon.

## Rules for new kernels

1. The scalar version defines the result. Compare both on edges, limits and random input.
2. Verify that the whole stream is identical before measuring speed.
3. A faster microbenchmark is not enough. Several kernels won in isolation and lost in the encoder.

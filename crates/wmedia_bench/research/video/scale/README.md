# CPU conversion and resizing, 2026-12-28

English | [简体中文](README.zh.md)

## Portable SIMD implementation

Working snapshot based on `7be16dc`. EPYC and Axion on GCP Linux followed by M1. Rust 1.100.1 release, one thread, warm 1080p buffers and the host load guard. Six rounds rotated the previous build, this build and libyuv 1991. Times are medians per frame, 300 frames per round for layout changes and 12 for the other operations. The last column gives throughput relative to libyuv in a separate [bench](../../../README.md#cpu-pixel-conversion) run of six rounds of 300 frames each.

| CPU | Operation | Previous µs | Current µs | Time change | Repeat vs libyuv |
|---|---|---:|---:|---:|---:|
| EPYC | `i420-nv12` | 82.77 | 81.71 | -1.3% | 98.2% |
| Axion | `i420-nv12` | 120.95 | 117.0 | -3.3% | 96.6% |
| M1 | `i420-nv12` | 81.34 | 80.6 | -0.9% | 105.3% |
| EPYC | `nv12-i420` | 84.91 | 83.62 | -1.5% | 94.2% |
| Axion | `nv12-i420` | 88.27 | 78.03 | -11.6% | 91.8% |
| M1 | `nv12-i420` | 89.71 | 92.52 | 3.1% | 110.4% |
| EPYC | `rgba-i420` | 16730.66 | 9007.82 | -46.2% | — |
| Axion | `rgba-i420` | 11642.4 | 5723.53 | -50.8% | — |
| M1 | `rgba-i420` | 9002.12 | 4744.1 | -47.3% | — |
| EPYC | `i420-half` | 4732.79 | 74.25 | -98.4% | 95.5% |
| Axion | `i420-half` | 3187.11 | 68.16 | -97.9% | 79.7% |
| M1 | `i420-half` | 2825.88 | 47.32 | -98.3% | 106.9% |
| EPYC | `nv12-rgba` | 5238.87 | 3259.99 | -37.8% | — |
| Axion | `nv12-rgba` | 3935.86 | 2401.01 | -39.0% | — |
| M1 | `nv12-rgba` | 3158.75 | 2145.25 | -32.1% | — |

For exact bilinear halving with even output dimensions, sum each 2×2 cell and round once. This also removes general filter addressing, so SIMD alone cannot explain the gain. Axion still misses 90% in the repeat. The general floating-point RGBA to I420 path remains far behind libyuv. The two sampling orders for `nv12-rgba` differ, so compare only the two wmedia builds.

Keep AVX2 interleaving on x86-64. On EPYC, Criterion estimated 29.01 ns for the portable kernel and 27.26 ns for AVX2 at 960 pairs per row, then 28.25 and 27.99 ns at 961 pairs. The frame effect is small. Splitting on both architectures and interleaving on ARM use the library implementation.

Each host compared 4,920 conversions against the earlier build with the same seed. Cases included 11 dimensions, odd edges, padded rows with an unpadded last row, two filters, three color settings, YUVA and YUY2. All 34,723,908 output bytes per host including padding matched. Independent color, sampling and boundary tests check the rules. All five bench cases recorded zero maximum error against the portable implementation and zero allocations per conversion.

On M1 the first NV12 split comparison cost 3.1% more. A separate 12-round rotation took 102.37 µs before and 104.07 µs after (+1.7%). The second measurement fell within the 3% band. Keep the common path and track this direction separately from packing.

## Earlier third-party comparison

**Keep the existing product converter.** The strongest candidate, `yuv` 0.8.23, was 42× faster than wmedia on EPYC for RGBA to I420. Only EPYC reached 90% of libyuv throughput. The same input with a shorter final row exposed a separate correctness problem. `pic-scale` 0.7.18 uses a different sampling rule for reductions. Both remain behind the private bench feature.

## Native measurements

[Reproduction commands](../../../README.md#cpu-pixel-conversion). Working snapshot based on `849ff75`, Rust 1.100.1 release, libyuv 1991 from the 2026-12-09 source archive. GCP AMD EPYC 7B13 and Google Axion first, then Apple M1. One thread, generated 1080p input, six alternating or rotating rounds of 60 frames, host load guard enabled. Times are median microseconds per frame. The last column divides median candidate throughput by median native throughput. A dash indicates no Rust candidate for that operation. Results cover the named kernels and warm buffers only.

| CPU | Operation | wmedia µs | libyuv µs | Candidate µs | Candidate / libyuv |
|---|---|---:|---:|---:|---:|
| EPYC | RGBA → I420 | 16575.7 | 420.1 | 391.7 | 107.2% |
| Axion | RGBA → I420 | 11594.4 | 471.3 | 956.2 | 49.3% |
| M1 | RGBA → I420 | 8836.4 | 364.0 | 687.4 | 53.0% |
| EPYC | I420 → 960×540 | 4649.9 | 72.0 | 1059.4 | 6.8% |
| Axion | I420 → 960×540 | 3215.7 | 60.6 | 1024.0 | 5.9% |
| M1 | I420 → 960×540 | 2787.3 | 48.4 | 785.9 | 6.2% |
| EPYC | NV12 → 640×360 RGBA | 5221.4 | 172.8 | 594.1 | 29.1% |
| Axion | NV12 → 640×360 RGBA | 3939.2 | 170.1 | 692.4 | 24.6% |
| M1 | NV12 → 640×360 RGBA | 3124.2 | 139.1 | 470.1 | 29.6% |
| EPYC | I420 → NV12 | 85.1 | 84.3 | — | — |
| Axion | I420 → NV12 | 122.5 | 110.0 | — | — |
| M1 | I420 → NV12 | 81.1 | 83.8 | — | — |
| EPYC | NV12 → I420 | 88.5 | 85.0 | — | — |
| Axion | NV12 → I420 | 92.6 | 73.7 | — | — |
| M1 | NV12 → I420 | 74.4 | 109.9 | — | — |

Both layout directions matched exactly. In a separate six-round check with 500 frames per round, packing and splitting reached 97.6% and 93.7% on EPYC and 89.5% and 78.8% on Axion. Axion packing is close to the line. These Linux runs do not establish Windows performance.

## Compatibility

- **RGBA → I420.** Balanced BT.709 limited conversion and libyuv each differed by at most one code from scalar. The candidate changed 776,220 visible bytes on EPYC and 1,095,180 on both Arm hosts. With 16 padding bytes per input row, omitting only the final padding changed the result on three of four white images (2×2, 5×3, 128×4 and 1920×8). The [probe](../../../examples/scale_cpu/candidates.rs) uses the same library on both sides. Inspect the row-pair iteration in [yuv 0.8.23](https://docs.rs/crate/yuv/0.8.23/source/src/rgba_to_yuv.rs). This blocks adoption even on EPYC.
- **I420 half size.** libyuv matched wmedia exactly. The wider Bilinear reduction in pic-scale had a maximum error of 73 codes and mean absolute error of 16.02 on this pattern. Separate Area and Box probes on both cloud CPUs reached 146 and 44.01. The candidate timings compare different filters.
- **NV12 preview.** Both staged alternatives first scale NV12 and then reconstruct RGB. Wmedia samples each original plane at output centers. An asymmetric constant patch passed within two codes, but the high-frequency pattern differed by up to 255 codes. These ratios describe different work and cannot qualify a replacement. The pattern measures numerical differences, not perceived quality.
- All Rust paths recorded zero allocations in three warm calls. Peak setup bytes for the candidates were 0, 78,384 and 401,064 respectively. The preview includes a reusable 345,600-byte intermediate image. Native allocations were not instrumented.

## WebAssembly probe on M1

A separate WASI experiment used Node 24.22.1 with V8 (`--no-liftoff --no-wasm-lazy-compilation`). This measures WebAssembly execution outside a browser. Compile the same Rust example for `wasm32-wasip1` with `-Ctarget-feature=+simd128`. Build the pinned libyuv static target with WASI SDK 35, the same CMake options, `-DLIBYUV_DISABLE_RELAXEDSIMD=ON` and `-mno-relaxed-simd`. Link the same C++ driver with `-O3 -std=c++17 -fno-exceptions -msimd128`. Launch each module under Node WASI preview1. For libyuv, the native Rust parent only handles pipes and comparison. The timer runs inside the module. Use three rounds of 30 frames under the same load guard. Keep these measurements outside native histories.

| Operation | wmedia µs | libyuv µs | Candidate µs | Candidate / libyuv |
|---|---:|---:|---:|---:|
| RGBA → I420 | 18089.1 | 650.2 | 2925.6 | 22.2% |
| I420 → 960×540 | 5405.7 | 52.3 | 1389.7 | 3.8% |
| NV12 → 640×360 RGBA | 6204.3 | 192.9 | 900.5 | 21.4% |
| I420 → NV12 | 87.7 | 81.1 | — | — |
| NV12 → I420 | 88.3 | 82.5 | — | — |

The stride probe reproduced three mismatches. The published [Wasm kernels](https://docs.rs/crate/yuv/0.8.23/source/src/wasm32/) cover YUV to packed RGB. RGBA to I420 lacks a dedicated Wasm SIMD path. The scaling comparisons have the same sampling limitations as the native runs.

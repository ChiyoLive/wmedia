# Windows CABAC, partition reconstruction and 8×8 transforms

The baseline is the [previous native build](windows_simd.md). The CABAC encoder now handles up to seven renormalization steps per bin using a table generated at compile time from the arithmetic rules. The table records the resolved prefix, pending carry count and high bit of the interval. The RBSP writer buffers full 32-bit words. Tests compare context updates, pending carries and output bytes with the previous one-bit implementation and check alignment and rollback at word boundaries.

Both tracks copy full input tiles with fixed-width reads, reuse a prediction across partitions with the same vector, and clear nonzero counts by uncoded group. The High profile additionally uses AVX2 for 8×8 integer transforms. Both transform passes retain 32-bit signed lanes and the original horizontal-first rounding order.

## Kernel measurements

Criterion central estimates for one 8×8 block on this system. The scalar column uses the portable implementation with compiler optimization. Transform speedups apply only to blocks using the large basis.

| Kernel | Scalar ns | AVX2 ns | Speedup |
|---|---:|---:|---:|
| Forward | 36.71 | 25.36 | 1.45× |
| Inverse | 37.89 | 25.15 | 1.51× |

Run `cargo bench --locked -p wmedia_dsp --bench h264 -- '_8x8' --warm-up-time 0.4 --measurement-time 1 --sample-size 40 --noplot`. [Kernel estimates](windows_cabac_kernels.csv) also include the existing chroma interpolation for reference.

## Process throughput

Use the [same build and run commands](windows_veryfast.md#reproduction) as the preceding comparison. Base is the previous **native** build, timed again here. Release uses the portable build with runtime dispatch. Native adds target-cpu=native, ThinLTO and one codegen unit. Four threads, affinity 0xfff, i5-13400F, Windows MSVC. Each row shows three-run medians for 120 frames at 60 Hz. The order was base/release/native/x264, then the reverse, then release/x264/base/native. Change compares the two native builds. The final column gives internal encoder fps separately from whole-process fps.

| Clip | Track | Base | Release | Native | x264 veryfast | Change | Native / x264 | Encode fps B / R / N |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| camera1080 | live | 147.7 | 148.6 | 159.8 | 84.9 | +8.2% | 188.1% | 169.7 / 171.1 / 188.5 |
| camera1080 | zero | 218.0 | 212.8 | 226.2 | 177.9 | +3.8% | 127.1% | 261.2 / 255.3 / 273.4 |
| game1080 | live | 142.8 | 144.8 | 157.5 | 104.8 | +10.3% | 150.3% | 163.8 / 165.9 / 182.2 |
| game1080 | zero | 190.3 | 192.5 | 201.9 | 210.0 | +6.1% | 96.2% | 223.6 / 226.1 / 238.4 |
| screen1080 | live | 419.6 | 414.3 | 439.3 | 258.3 | +4.7% | 170.0% | 648.4 / 631.3 / 695.6 |
| screen1080 | zero | 716.6 | 704.8 | 728.6 | 332.6 | +1.7% | 219.1% | 1474.3 / 1406.4 / 1546.7 |
| camera720 | live | 289.1 | 290.1 | 314.9 | 192.1 | +8.9% | 164.0% | 335.0 / 336.7 / 369.8 |
| camera720 | zero | 408.2 | 400.2 | 420.1 | 372.5 | +2.9% | 112.8% | 490.6 / 478.6 / 509.2 |
| game720 | live | 277.7 | 282.9 | 298.8 | 224.0 | +7.6% | 133.4% | 318.7 / 326.3 / 347.0 |
| game720 | zero | 385.8 | 381.8 | 400.3 | 439.6 | +3.8% | 91.1% | 459.0 / 454.6 / 481.0 |
| screen720 | live | 759.8 | 764.7 | 796.9 | 507.2 | +4.9% | 157.1% | 1150.3 / 1171.9 / 1256.3 |
| screen720 | zero | 1262.7 | 1248.8 | 1305.3 | 646.8 | +3.4% | 201.8% | 2480.0 / 2409.4 / 2592.7 |

## Quality and coverage

Entries show wmedia / x264 veryfast. All nine wmedia runs per input and mode matched the [previously decoded stream](windows_filter_quality.csv) by SHA-256. Its quality figures carry forward. FFmpeg decoded and scored each median-speed x264 stream against the I420 input. PSNR is the overall average, SSIM is All and VMAF is the arithmetic frame mean. Target rates were 4 Mbps at 720p and 8 Mbps at 1080p, with a one-second VBV and GOP limit 60. Actual output rates differ, particularly on screen content.

| Clip | Track | Mbps | PSNR dB | SSIM | VMAF |
|---|---|---:|---:|---:|---:|
| camera1080 | live | 7.813 / 7.932 | 43.877 / 44.018 | 0.979686 / 0.982786 | 91.29 / 87.74 |
| camera1080 | zero | 7.873 / 7.655 | 41.867 / 42.288 | 0.971572 / 0.976939 | 84.55 / 82.80 |
| game1080 | live | 7.978 / 8.116 | 40.764 / 42.090 | 0.982037 / 0.987880 | 99.23 / 99.72 |
| game1080 | zero | 8.047 / 7.293 | 37.973 / 38.711 | 0.971258 / 0.975095 | 95.93 / 97.07 |
| screen1080 | live | 1.088 / 3.651 | 47.231 / 53.972 | 0.997144 / 0.999381 | 95.27 / 96.96 |
| screen1080 | zero | 1.231 / 3.680 | 45.773 / 49.135 | 0.996149 / 0.998576 | 94.99 / 96.39 |
| camera720 | live | 3.872 / 3.849 | 42.041 / 42.496 | 0.971699 / 0.976935 | 91.21 / 89.71 |
| camera720 | zero | 3.912 / 3.758 | 40.382 / 40.742 | 0.961757 / 0.968994 | 85.47 / 85.06 |
| game720 | live | 3.996 / 4.081 | 38.387 / 39.846 | 0.975787 / 0.983471 | 98.69 / 99.45 |
| game720 | zero | 4.029 / 3.759 | 36.912 / 36.319 | 0.968068 / 0.964434 | 97.20 / 95.82 |
| screen720 | live | 0.746 / 1.944 | 46.890 / 51.461 | 0.997310 / 0.999112 | 95.54 / 96.78 |
| screen720 | zero | 0.821 / 2.069 | 46.082 / 46.861 | 0.996728 / 0.998115 | 95.36 / 96.03 |

The [six regression inputs](../datasets/v1.csv) come from only three works. The encoder still uses the [existing empirical search and skip thresholds](windows_motion.md#heuristic-sensitivity). No threshold was selected or changed in this round. Bitstream identity checks for decision changes on these inputs. It cannot establish how well those existing defaults generalize. Short process runs also include different front-end costs for FFmpeg and the Rust driver.

[Raw timing and hashes](windows_cabac.csv) · [Quality and hashes](windows_cabac_quality.csv)

# Windows AVX2 edge filtering and integer search

The baseline is the [previous native build](windows_chroma.md). The new kernels use x86-64 intrinsics with runtime AVX2 dispatch. For a weak boundary, each of four strengths covers four luma lines or two chroma lines. The kernel processes the full edge, with a separate enable mask for zero-strength segments. External strong edges still use the scalar line filter. Full 16×16 diamonds reuse each source row for all four integer candidates. The local partition search packs the 16 even-row, even-column samples of each 8×8 tile into an XMM register. The original bounded search handles borders and clipped ranges.

## Kernel measurements

Criterion central estimates in ns per complete operation, release build on the same i5-13400F. Each filter fixture uses QP 36, mixed strengths 1/2/3/2, and a smooth active boundary. Data are hot in cache. The luma baseline runs four calls to the previous SIMD kernel. Chroma compares with the scalar DSP table. The diamond comparison prices all four positions at distance two without an early exit. The previous encoder can stop individual candidates early. None of these ratios directly predicts frame throughput.

| Operation | Reference | Reference ns | Batch ns | Speedup |
|---|---|---:|---:|---:|
| Luma, vertical | 4 SIMD calls | 57.21 | 46.70 | 1.22× |
| Luma, horizontal | 4 SIMD calls | 56.63 | 29.33 | 1.93× |
| Chroma, vertical | Scalar | 76.09 | 30.34 | 2.51× |
| Chroma, horizontal | Scalar | 81.35 | 18.99 | 4.28× |
| Four integer SADs | 4 SIMD calls | 47.25 | 37.55 | 1.26× |

Run with `cargo bench --locked -p wmedia_dsp --bench h264 -- 'edge16|edge8|diamond_|cross_' --warm-up-time 0.3 --measurement-time 1 --sample-size 40 --noplot`. The [estimates](windows_simd_kernels.csv) also include the subpixel cross already enabled in the baseline.

## Process throughput

Use the [same build and run commands](windows_veryfast.md#reproduction) as the preceding comparison. Base is the previous **native** build, timed again here. Release uses the portable build with runtime dispatch. Native adds target-cpu=native, ThinLTO and one codegen unit. Four threads, affinity 0xfff, i5-13400F, Windows MSVC. Each row shows three-run medians for 120 frames at 60 Hz. The order was base/release/native/x264, then the reverse, then release/x264/base/native. Change compares the two native builds. The final column gives internal encoder fps separately from whole-process fps.

| Clip | Track | Base | Release | Native | x264 veryfast | Change | Native / x264 | Encode fps B / R / N |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| camera1080 | live | 128.7 | 138.3 | 143.8 | 85.8 | +11.7% | 167.7% | 145.6 / 157.8 / 165.0 |
| camera1080 | zero | 190.0 | 197.3 | 218.0 | 167.1 | +14.8% | 130.5% | 223.7 / 242.1 / 262.7 |
| game1080 | live | 134.7 | 132.3 | 144.4 | 103.1 | +7.2% | 140.1% | 152.7 / 150.2 / 165.4 |
| game1080 | zero | 184.8 | 182.9 | 195.6 | 206.8 | +5.9% | 94.6% | 217.7 / 213.1 / 230.6 |
| screen1080 | live | 401.2 | 409.4 | 422.0 | 256.7 | +5.2% | 164.4% | 599.7 / 618.2 / 649.8 |
| screen1080 | zero | 682.4 | 676.4 | 726.0 | 326.8 | +6.4% | 222.1% | 1368.0 / 1350.5 / 1479.4 |
| camera720 | live | 260.0 | 271.5 | 290.3 | 191.7 | +11.7% | 151.4% | 296.3 / 311.4 / 335.7 |
| camera720 | zero | 363.6 | 382.3 | 406.2 | 371.0 | +11.7% | 109.5% | 429.8 / 455.7 / 488.6 |
| game720 | live | 268.5 | 265.8 | 280.6 | 223.6 | +4.5% | 125.5% | 307.1 / 303.5 / 323.5 |
| game720 | zero | 366.2 | 359.3 | 387.0 | 434.2 | +5.7% | 89.1% | 432.3 / 428.9 / 459.4 |
| screen720 | live | 698.3 | 733.9 | 763.6 | 508.6 | +9.3% | 150.1% | 1074.7 / 1091.8 / 1164.8 |
| screen720 | zero | 1179.8 | 1217.7 | 1279.5 | 638.7 | +8.5% | 200.3% | 2226.0 / 2357.5 / 2528.4 |

## Quality and coverage

Entries show wmedia / x264 veryfast. All nine wmedia runs per input and mode matched the [previously decoded stream](windows_filter_quality.csv) by SHA-256. Its quality figures carry forward. FFmpeg decoded and scored each median-speed x264 stream against the I420 input. PSNR is the overall average, SSIM is All and VMAF is the arithmetic frame mean. Target rates were 4 Mbps at 720p and 8 Mbps at 1080p, with a one-second VBV and GOP limit 60. Actual output rates differ, particularly on screen content.

| Clip | Track | Mbps | PSNR dB | SSIM | VMAF |
|---|---|---:|---:|---:|---:|
| camera1080 | live | 7.813 / 7.932 | 43.877 / 44.018 | 0.979686 / 0.982786 | 91.29 / 87.74 |
| camera1080 | zero | 7.873 / 7.651 | 41.867 / 42.289 | 0.971572 / 0.976940 | 84.55 / 82.81 |
| game1080 | live | 7.978 / 8.112 | 40.764 / 42.083 | 0.982037 / 0.987868 | 99.23 / 99.72 |
| game1080 | zero | 8.047 / 7.298 | 37.973 / 38.709 | 0.971258 / 0.975058 | 95.93 / 97.06 |
| screen1080 | live | 1.088 / 3.640 | 47.231 / 53.944 | 0.997144 / 0.999377 | 95.27 / 96.96 |
| screen1080 | zero | 1.231 / 3.686 | 45.773 / 49.139 | 0.996149 / 0.998577 | 94.99 / 96.39 |
| camera720 | live | 3.872 / 3.849 | 42.041 / 42.496 | 0.971699 / 0.976935 | 91.21 / 89.71 |
| camera720 | zero | 3.912 / 3.759 | 40.382 / 40.737 | 0.961757 / 0.968975 | 85.47 / 84.98 |
| game720 | live | 3.996 / 4.062 | 38.387 / 39.836 | 0.975787 / 0.983433 | 98.69 / 99.45 |
| game720 | zero | 4.029 / 3.752 | 36.912 / 36.325 | 0.968068 / 0.964461 | 97.20 / 95.84 |
| screen720 | live | 0.746 / 1.934 | 46.890 / 51.470 | 0.997310 / 0.999113 | 95.54 / 96.76 |
| screen720 | zero | 0.821 / 2.081 | 46.082 / 46.875 | 0.996728 / 0.998128 | 95.36 / 96.05 |

The [six regression inputs](../datasets/v1.csv) come from only three works. The encoder still uses the [existing empirical search and skip thresholds](windows_motion.md#heuristic-sensitivity). No threshold was selected or changed in this round. Bitstream identity checks for decision changes on these inputs. It cannot establish how well those existing defaults generalize. Short process runs also include different front-end costs for FFmpeg and the Rust driver.

[Raw timing and hashes](windows_simd.csv) · [Quality and hashes](windows_simd_quality.csv)

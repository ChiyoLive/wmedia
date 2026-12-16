# Chroma and subpixel search on Windows

AVX2 now filters an entire 8×8 chroma prediction for a shared vector. Four 4×4 blocks share the forward transform and AC quantization kernel. Raw DC coefficients go through the existing separate transform. Blocks with no AC need only a constant reconstruction offset. For an interior integer seed, one pass computes the staggered SAD for the centre and eight axial neighbours. A shifted second pass still uses individual candidates. Border handling, candidate ordering, the full-resolution check and rate control are unchanged.

## Process throughput

Use the [same build and run commands](windows_veryfast.md#reproduction) as the preceding comparison. Base is the previous **native** build, timed again here. Release uses the portable build with runtime dispatch. Native adds target-cpu=native, ThinLTO and one codegen unit. Four threads, affinity 0xfff, i5-13400F, Windows MSVC. Each row shows three-run medians for 120 frames at 60 Hz. The order was base/release/native/x264, then the reverse, then release/x264/base/native. Change compares the two native builds. The final column gives internal encoder fps separately from whole-process fps.

| Clip | Track | Base | Release | Native | x264 veryfast | Change | Native / x264 | Encode fps B / R / N |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| camera1080 | live | 106.7 | 110.9 | 121.0 | 81.7 | +13.4% | 148.1% | 119.0 / 124.9 / 137.2 |
| camera1080 | zero | 152.5 | 167.8 | 167.6 | 154.3 | +9.9% | 108.6% | 176.9 / 199.5 / 199.4 |
| game1080 | live | 105.6 | 114.8 | 123.4 | 97.0 | +16.8% | 127.2% | 118.4 / 129.7 / 141.1 |
| game1080 | zero | 141.4 | 165.0 | 169.2 | 185.9 | +19.7% | 91.0% | 161.8 / 193.9 / 199.6 |
| screen1080 | live | 305.4 | 331.4 | 365.5 | 241.2 | +19.7% | 151.6% | 427.4 / 485.2 / 548.4 |
| screen1080 | zero | 582.6 | 593.5 | 641.6 | 295.3 | +10.1% | 217.3% | 1096.0 / 1125.4 / 1295.1 |
| camera720 | live | 204.5 | 223.1 | 239.6 | 169.6 | +17.2% | 141.3% | 241.1 / 254.1 / 274.4 |
| camera720 | zero | 279.0 | 332.2 | 328.5 | 324.5 | +17.7% | 101.2% | 327.2 / 394.0 / 392.8 |
| game720 | live | 216.0 | 239.6 | 245.9 | 209.3 | +13.8% | 117.5% | 244.6 / 275.2 / 282.3 |
| game720 | zero | 292.2 | 338.3 | 341.1 | 397.1 | +16.7% | 85.9% | 339.4 / 402.2 / 409.7 |
| screen720 | live | 578.8 | 640.6 | 672.8 | 455.2 | +16.2% | 147.8% | 810.5 / 943.0 / 1007.7 |
| screen720 | zero | 1012.6 | 1091.6 | 1112.6 | 572.8 | +9.9% | 194.2% | 1757.0 / 2016.5 / 2117.5 |

## Quality and coverage

Entries show wmedia / x264 veryfast. All nine wmedia runs per input and mode matched the [previously decoded stream](windows_filter_quality.csv) by SHA-256. Its quality figures carry forward. FFmpeg decoded and scored each median-speed x264 stream against the I420 input. PSNR is the overall average, SSIM is All and VMAF is the arithmetic frame mean. Target rates were 4 Mbps at 720p and 8 Mbps at 1080p, with a one-second VBV and GOP limit 60. Actual output rates differ, particularly on screen content.

| Clip | Track | Mbps | PSNR dB | SSIM | VMAF |
|---|---|---:|---:|---:|---:|
| camera1080 | live | 7.813 / 7.932 | 43.877 / 44.018 | 0.979686 / 0.982786 | 91.29 / 87.74 |
| camera1080 | zero | 7.873 / 7.652 | 41.867 / 42.291 | 0.971572 / 0.976955 | 84.55 / 82.85 |
| game1080 | live | 7.978 / 8.116 | 40.764 / 42.085 | 0.982037 / 0.987868 | 99.23 / 99.72 |
| game1080 | zero | 8.047 / 7.285 | 37.973 / 38.713 | 0.971258 / 0.975088 | 95.93 / 97.07 |
| screen1080 | live | 1.088 / 3.663 | 47.231 / 53.954 | 0.997144 / 0.999377 | 95.27 / 96.97 |
| screen1080 | zero | 1.231 / 3.683 | 45.773 / 49.132 | 0.996149 / 0.998575 | 94.99 / 96.38 |
| camera720 | live | 3.872 / 3.849 | 42.041 / 42.496 | 0.971699 / 0.976935 | 91.21 / 89.71 |
| camera720 | zero | 3.912 / 3.757 | 40.382 / 40.743 | 0.961757 / 0.969013 | 85.47 / 85.05 |
| game720 | live | 3.996 / 4.054 | 38.387 / 39.828 | 0.975787 / 0.983440 | 98.69 / 99.45 |
| game720 | zero | 4.029 / 3.760 | 36.912 / 36.315 | 0.968068 / 0.964366 | 97.20 / 95.82 |
| screen720 | live | 0.746 / 1.943 | 46.890 / 51.477 | 0.997310 / 0.999114 | 95.54 / 96.77 |
| screen720 | zero | 0.821 / 2.090 | 46.082 / 46.872 | 0.996728 / 0.998120 | 95.36 / 96.04 |

The [six regression inputs](../datasets/v1.csv) come from only three works. The encoder still uses the [existing empirical search and skip thresholds](windows_motion.md#heuristic-sensitivity). No threshold was selected or changed in this round. Bitstream identity checks for decision changes on these inputs. It cannot establish how well those existing defaults generalize. Short process runs also include different front-end costs for FFmpeg and the Rust driver.

[Raw timing and hashes](windows_chroma.csv) · [Quality and hashes](windows_chroma_quality.csv)

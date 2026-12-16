# Fractional motion on Windows x86-64

The AVX2 path reuses unrounded horizontal six-tap sums across adjacent rows. A 16×16 diagonal prediction needs 21 horizontal rows instead of 96. Staggered search advances by two rows and can still stop when the SAD reaches its bound. An integer seed needs no edge extension. All coding decisions, rates and default tuning values are unchanged.

## Regression measurements

Intel Core i5-13400F, Windows, Rust 1.95.0 MSVC. Baseline A uses the encoder and DSP from 934d744. B changes the AVX2 implementation. Both use the same rational-rate driver built with `cargo build --locked --release -p wmedia_bench --features rayon`. Use the [six regression inputs](../datasets/v1.csv) with their published I420 hashes, 120 frames at 60 Hz. The two sizes of each source are correlated.

Use a fresh working directory per job and absolute executable and input paths. Clear WMEDIA_BENCH_* overrides. Example commands for one 1080p input follow. For 720p use 720 and 4000000. Each run uses four slices and four workers, with process affinity mask 0xfff. Compare whole stream SHA-256 across runs. Time the command through process exit and collect encode_fps separately.

```powershell
& $exe --track zero modes 8000000 1080 120 $inputPath
& $exe --track live aq 8000000 1080 120 $inputPath
& $exe --track recording aq 27 1080 120 $inputPath
```

Median encode fps across AB, BA, AB. The [individual runs](windows_motion.csv) include process fps, bytes, and nearest-rank p99 in ms. ZeroLatency uses encode time and buffered modes include queue residence. All six streams per row had the same hash. These are short screens under desktop load. Small differences can reverse on repetition.

| Source | ZeroLatency A → B | Live A → B | Recording A → B |
|---|---:|---:|---:|
| camera720 | 259.1 → 283.5 | 197.0 → 213.9 | 112.0 → 105.9 |
| camera1080 | 144.9 → 151.7 | 98.6 → 104.5 | 60.2 → 59.2 |
| game720 | 252.8 → 258.5 | 204.6 → 205.5 | 152.9 → 166.7 |
| game1080 | 117.4 → 123.6 | 99.4 → 101.4 | 76.8 → 82.2 |
| screen720 | 1167.6 → 1205.6 | 665.7 → 659.6 | 838.3 → 865.5 |
| screen1080 | 729.2 → 744.9 | 376.6 → 394.9 | 441.2 → 440.9 |

Both camera Recording medians fell on the first screen. Six additional alternating pairs per camera starting with BA are included as pairs 4–9. These yielded 118.1 → 125.0 fps at 720p and 61.5 → 63.0 at 1080p. Pooling all nine pairs gives +6.0% and +2.8% respectively. Keep the initial results visible given the timing variability.

## Heuristic sensitivity

The encoder sees pixels, dimensions and timestamps. Review found no benchmark source identifiers in the encoder's decisions. Some choices are empirical and could favor the [three familiar sources](../datasets/README.md). Examples include the cut detector's mean luma change above 32 in lookahead.rs, the active skip MSE caps of 16 and 24 in picture/skip.rs, and the motion defaults in tuning.rs. The three-bit zero-motion surcharge in Tuning::live_game() and the cadence experiments are opt-in. The [policy study](policy_review.md) documents different quality effects across games and cameras.

For an isolated check, keep four diamond moves and partition threshold 180. The motion cutoff is the bit price times the visible block area divided by the exit divisor. Smaller divisors allow earlier exits. Run the same Live command on A with --verify and WMEDIA_BENCH_SEARCH set to 4,4,180 or 4,6,180 and compare to the default 4,5,180. The [quality runs](windows_search.csv) include actual stream sizes and FFmpeg PSNR average and SSIM All against the original. The decoded I420 hash matched the encoder reconstruction in every run.

| Source | SSIM at 4 | SSIM at 5 | SSIM at 6 |
|---|---:|---:|---:|
| camera1080 | 0.979430 | 0.979686 | 0.979703 |
| game1080 | 0.981787 | 0.982037 | 0.982500 |
| screen1080 | 0.997120 | 0.997144 | 0.997148 |

The game shows the largest response. Actual bytes also changed. A single 8 Mbps target cannot establish a BD-rate win or justify changing the default. Keep unrelated works out of development and freeze candidate settings before independent evaluation.

## Follow-up on deblocking

A fresh comparison uses the fractional-motion build above as its baseline. The candidate filters four luma lines together on the AVX2 path, skips edges below the first active QP and checks residuals before motion differences on inter boundaries. Timing settings match the first screen. Compare the two columns within this experiment because desktop load changed between screens.

The four-line microbenchmark at QP 36 and strength 2 measured 34.7 → 15.2 ns on vertical boundaries and 40.8 → 14.6 ns on horizontal boundaries. Run with `cargo bench --locked -p wmedia_dsp --bench h264 -- weak_` to compare scalar and detected kernels.

The [timing data](windows_filter.csv) cover three pairs per point. The [quality data](windows_filter_quality.csv) use separate --verify runs with the same stream hashes as both builds. FFmpeg N-121656-g222127418b decoded every frame to I420. The decoded bytes matched the internal reconstruction by SHA-256. Metrics compare the decoded frames with the original I420 at the same resolution and rate. PSNR is FFmpeg average, SSIM is All and VMAF is the arithmetic mean of all 120 frames using vmaf_v0.6.1. Rates include all Annex B bytes.

| Source | Mode | Before fps | After fps | Change | Mbps | PSNR dB | SSIM | VMAF |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| camera1080 | live | 108.8 | 115.3 | +6.0% | 7.813 | 43.877 | 0.979686 | 91.288 |
| camera1080 | zero | 157.8 | 173.5 | +10.0% | 7.873 | 41.867 | 0.971572 | 84.555 |
| camera1080 | recording | 67.1 | 71.7 | +6.9% | 16.401 | 46.673 | 0.987623 | 97.101 |
| game1080 | live | 110.8 | 115.4 | +4.1% | 7.978 | 40.764 | 0.982037 | 99.228 |
| game1080 | zero | 146.8 | 148.7 | +1.3% | 8.047 | 37.973 | 0.971258 | 95.933 |
| game1080 | recording | 84.8 | 88.9 | +4.9% | 12.566 | 43.034 | 0.988333 | 99.810 |
| screen1080 | live | 388.5 | 411.5 | +5.9% | 1.088 | 47.231 | 0.997144 | 95.266 |
| screen1080 | zero | 957.6 | 969.6 | +1.3% | 1.231 | 45.773 | 0.996149 | 94.995 |
| screen1080 | recording | 468.8 | 468.3 | -0.1% | 1.158 | 48.493 | 0.997723 | 95.733 |
| camera720 | live | 221.7 | 238.5 | +7.6% | 3.872 | 42.041 | 0.971699 | 91.214 |
| camera720 | zero | 311.8 | 338.0 | +8.4% | 3.912 | 40.382 | 0.961757 | 85.475 |
| camera720 | recording | 125.0 | 135.2 | +8.2% | 9.326 | 45.296 | 0.984309 | 97.714 |
| game720 | live | 225.2 | 228.5 | +1.5% | 3.996 | 38.387 | 0.975787 | 98.686 |
| game720 | zero | 300.3 | 306.2 | +2.0% | 4.029 | 36.912 | 0.968068 | 97.198 |
| game720 | recording | 175.3 | 178.0 | +1.6% | 6.631 | 41.246 | 0.986132 | 99.750 |
| screen720 | live | 714.8 | 737.3 | +3.2% | 0.746 | 46.890 | 0.997310 | 95.541 |
| screen720 | zero | 1516.4 | 1534.3 | +1.2% | 0.821 | 46.082 | 0.996728 | 95.359 |
| screen720 | recording | 891.2 | 901.1 | +1.1% | 0.659 | 46.552 | 0.997079 | 95.333 |

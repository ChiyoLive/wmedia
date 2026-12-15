# P2.4.1 NEON motion kernels

## Scope

On little-endian AArch64 with NEON, `DspFns::detect()` selects vectorized interior luma prediction and candidate scoring. The encoder still chooses the same search candidates, sample grid, costs, QP and coding modes. Default CAVLC with integer search remains the control. The results below measure throughput with identical bytes. Compression efficiency, lookahead and B-frame experiments are separate from this comparison.

- The [kernels](../../wmedia_dsp/src/h264/motion/neon.rs) handle all 16 quarter-sample phases. A 4×4 prediction loads only four bytes at each tap. A 16-wide SAD evaluates two eight-pixel spans per selected row. Staggered sampling reduces even columns on row 0, odd columns on row 2 and so on. Both grids retain the per-row early exit.
- The six-tap filter keeps signed intermediate values in the range −2,550 to 10,710. The diagonal pass widens to 32 bits before multiplication, rounds once and saturates to a byte. Quarter samples average the appropriate rounded values.
- Vector loads use bounds-checked slices. Feature-gated calls are the only unsafe operations. Scalar code handles missing filter margins, narrower SAD blocks and chroma prediction. Integer copies and full integer SAD retain the existing inline paths.

## Real footage

Apple M1, macOS arm64, rustc 1.98.1, release builds, one thread, GOP 60, QP 30 and 30 fps inputs. Compare the P2.3 encoder at `f679e3f` with `3f52e89`. Run three pairs per clip and tool set in the order scalar/NEON, NEON/scalar, scalar/NEON. No profiling or compilation during the timed runs. The table shows median throughput and the median of three nearest-rank per-run p95 frame times. Time covers submission through packet receipt. [All 36 measurements](p241_runs.csv) include missed frame budgets, bitrate and quality.

| Clip | Tools | Scalar fps | NEON fps | Change | Scalar p95 ms | NEON p95 ms |
|---|---|---:|---:|---:|---:|---:|
| Camera | `aq` | 139.508 | 229.902 | +64.8% | 9.44 | 5.18 |
| Game | `aq` | 25.458 | 42.198 | +65.8% | 48.63 | 29.78 |
| Screen | `aq` | 82.363 | 112.603 | +36.7% | 14.03 | 10.37 |
| Camera | `baseline` | 594.309 | 598.420 | +0.7% | 1.90 | 1.90 |
| Game | `baseline` | 83.417 | 83.816 | +0.5% | 14.71 | 14.62 |
| Screen | `baseline` | 197.396 | 196.958 | -0.2% | 5.70 | 5.78 |

`aq` enables CABAC, fractional motion search, mode decisions and variance AQ. `baseline` keeps the default integer configuration. On game footage, the number of frames exceeding 1/30 s fell from 90–93 per 120 frames to 3 in each NEON run. Peak frame time still reached 36.62 ms. The default path did not exercise fractional luma search. All three default medians changed by less than 1%. These short clips on a single machine cannot establish 1080p60 performance or matched-speed quality against x264.

Every run matched its original Annex B stream, per-frame packet lengths, PTS, DTS, random access flags and reconstructed planes. FFmpeg independently decoded each stream to the same visible pixels. PSNR, SSIM, VMAF and bitrate were unchanged within each input and tool setting.

## Kernel timings

[Criterion results](p241_kernels.csv) give median nanoseconds per call and 95% bootstrap confidence intervals. Both tables ran in the same executable against the [P2.3 fixtures](../../wmedia_dsp/benches/h264.rs). The two edge cases deliberately exercise fallback. Horizontal and diagonal filter results were also tested against the independent pixel formulas. DSP tests ran on arm64 and on an x86_64 macOS build under Rosetta to exercise scalar selection.

| Fixture | Scalar ns | Detected ns | Speedup |
|---|---:|---:|---:|
| `half_sad` | 1348.25 | 131.71 | 10.24× |
| `quarter_sad` | 4766.98 | 460.04 | 10.36× |
| `quarter_staggered` | 1227.57 | 241.00 | 5.09× |
| `luma_horizontal` | 84.88 | 24.45 | 3.47× |
| `luma_diagonal` | 256.77 | 65.44 | 3.92× |
| `luma_quarter` | 299.98 | 75.89 | 3.95× |
| `quarter_edge` | 2298.97 | 2295.42 | 1.00× |
| `luma_edge` | 554.90 | 569.62 | 0.97× |

## Continuous bitrate changes

Both builds encoded the same 9,000 frames of Foreman with all tools enabled. Across four 75-second stages at 1,500, 750, 500 and 1,200 kbit/s, the harness checked PTS, DTS, forced IDR placement on rate changes and the VBV balance for every packet. The elementary streams, 1,368,576,000 reconstructed bytes and per-second counters matched exactly. Independent FFmpeg decoding matched both reconstructions. All 264 overlapping ten-second windows were within ±5% of their targets. The counters also matched the [P2.2 data](p22_soak.csv).

## Reproduction

Use the [P2.1 packed I420 inputs and fingerprints](p21_review.md#reproduction) and [P2.3 comparison commands](p23_review.md#end-to-end-comparison). Use 352×288 for 300 camera frames, 1280×720 for 120 game frames and 1080×708 for 120 screen frames. Save both release builds and repeat for `--probe aq 30` and `--probe baseline 30`.

```sh
cargo test --release --locked -p wmedia_dsp
cargo bench --locked -p wmedia_dsp --bench h264 -- motion --warm-up-time 0.3 --measurement-time 1 --sample-size 30 --nresamples 10000 --noplot
```

For the [continuous CBR protocol](p21_review.md#continuous-cbr), build `cargo build --release --locked -p wmedia_bench --example soak` at both revisions. Set `before` and `after` to the saved example binaries and use fresh directories.

```sh
"$before" target/control foreman.yuv aq
"$after" target/vector foreman.yuv aq
cmp target/control/stream.264 target/vector/stream.264
cmp target/control/recon.yuv target/vector/recon.yuv
cmp target/control/seconds.csv target/vector/seconds.csv
ffmpeg -v error -xerror -err_detect explode -i target/vector/stream.264 -fps_mode passthrough -pix_fmt yuv420p -f rawvideo pipe:1 | cmp - target/vector/recon.yuv
```

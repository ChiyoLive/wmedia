# R24 Live motion costs on Apple M1

## Why change the metric?

The [camera diagnosis](../r21/README.md#where-the-ssim-difference-appears) located much of the low-rate SSIM difference in low-variance luma regions. In the [previous Live candidate](../r22/README.md) each P motion candidate competes on the sum of four 4×4 Hadamard costs per 8×8 quadrant. For a constant residual that cost is half the absolute error sum. A smooth but wrong displacement can look inexpensive even when no coefficient will correct it. The resulting P picture also predicts an earlier B picture.

We tested the root mean square error (RMS) of the luma prediction within each quadrant. For a constant residual it matches the sum of absolute differences after scaling by the area. A concentrated error receives a higher cost. The metric uses only source samples and candidate predictions already available during motion search.

## Implementation

The optional `MotionTuning::paired_rms` switch requires High profile, subpixel motion and mode decision. It defaults to false.

- On P pictures serving as future B-group anchors, macroblocks at QP 20 and above use the new cost after integer and fractional search. The search retains unrounded vectors from the left, top, top-right and collocated blocks even below the partition search threshold. Invalid and duplicate candidates are skipped. Each quadrant costs `floor(sqrt(64 × SSE))` times 26/16 below QP 32 or 30/16 from QP 32, rounded to the nearest integer. Ordinary P pictures retain their previous policy.
- B pictures use the same quadrant cost with a multiplier of one. This applies to temporal direct prediction, individual lists, their average, spatial probes and split comparisons. The previous bit prices, local search threshold, deblocking, packet budgets and queue limits still apply.
- The [portable implementation](../../../wmedia_dsp/src/h264/motion.rs) uses integer square roots. The [NEON kernel](../../../wmedia_dsp/src/h264/motion/neon.rs) widens the squared byte differences, accumulates four quadrant sums, and computes four roots together. It corrects a root rounded up across an integer boundary by comparing its square with the input. Tests include every possible quadrant energy through 4,161,600, a mixed quadrant fixture and randomized comparisons with scalar output.

## Candidate selection

The [700 preliminary encodes](screens.csv) use reconstructed I420, actual Annex B lengths and a VBV check. They provide no timing or VMAF evidence. Each row records its prototype and underscore-separated parameters. All use the R22 Live settings unless indicated below.

| Prototype | Parameters in order |
|---|---|
| r24neighbour | First macroblock QP, hint mask (1 spatial, 2 collocated), bonus for the predicted vector and penalty for other non-skip vectors in estimated bits |
| r24feedback | Recovery in frames, minimum nominal QP and B offset when pooling feedback for a P and its single B picture |
| r24noise | First QP, RMS share in sixteenths, DC weight in sixty-fourths, maximum source variance, SATD multiplier in sixteenths above that variance |
| r24norm | First QP, alternative metric share in sixteenths, metric and its multiplier in sixteenths. Metric 0 uses SAD, 1 uses scaled RMS, 2 adds the squared residual sum under the root, 3 uses absolute residual sum, 4 adds twice the squared sum under the root. |
| r24tier | First QP, RMS multipliers in sixteenths below and from QP 36, paired anchors only, extra candidate mask (1 unrounded hints, 2 diagonal quarter samples) |
| r24fine | Tier parameters plus the QP separating the two multipliers, using NEON. Seven-field variants also override the existing paired search QP. |
| r24bnorm | Six fine parameters plus B RMS multiplier in sixteenths and local search threshold |

Keeping spatial and collocated hints alone moved camera720 SSIM BD-rate from +14.529% to +14.075%. Pooling pair feedback over 60 frames with offset 12 gave +13.926% at 720p but worsened 1080p to +17.525%. Replacing P SATD with SAD from QP 32 gave +15.426% and +16.580%. We discarded those alternatives.

The chosen P rule alone yielded +10.323% and +10.554%. Adding B RMS scoring with a four-unit local search threshold yielded +9.852% and +9.835%. Raising the threshold to five worsened both to +10.342% and +10.303%. We kept the threshold at four and the R21 paired search cutoff at 34.

## Independent Live quality

The [control replay](replay.csv) matched all 88 hashes with RMS off. The final binary reproduced the eight selected camera prototype streams. The [40 candidate streams](live.csv) were independently decoded with FFmpeg, compared byte for byte with reconstruction and measured against the original source. The maximum was 11 pictures in flight, with packet totals and Live VBV credit checked in decode order. Enabling RMS changed 26 streams.

The [BD-rate curves](live-curves.csv) use the same x264 veryfast measurements as [R22](../r22/live.csv) and integrate over the common range at actual bitrates. Each of the three columns must be at most +10% before rounding. Positive numbers mean more bits at matched quality. R23 preserved the R22 Live stream hashes.

| Input | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| camera720 | −3.884% | +9.852% | −12.471% |
| camera1080 | −7.069% | +9.835% | −18.796% |
| game720 | −2.115% | −5.655% | −4.952% |
| game1080 | −1.689% | +0.222% | −4.147% |
| screen720 | −49.301% | −44.795% | −44.039% |
| screen1080 | −49.360% | −43.603% | −43.955% |
| Ananta | +35.418% | +32.755% | +11.296% |
| CDEF Dance | −2.668% | +6.704% | −0.074% |
| EXVS | +4.108% | +5.601% | +0.571% |
| Zero AD | +25.979% | +25.550% | +18.021% |

All six fixed inputs pass the three quality limits, up from four. The two SSIM margins are only 0.148 and 0.165 percentage points on the camera clips. Both sizes derive from the same source. The games improved on all metrics. The screens and EXVS retained their previous streams. Two of four selected development clips pass quality. Ananta regressed on VMAF and Zero AD regressed on all metrics. The other 17 development clips, validation and test sets are outside this comparison.

## Timing against x264 veryfast

All builds, tests, quality checks and comparisons ran serially. The [load guard](../tracks_protocol.md#timing-isolation) checks CPU activity before the first encoder and across every process in an AB, BA, AB group. Each side uses three new processes. The first sweep discarded 27 groups, the repeat discarded seven and the direct comparison discarded one. The first sweep resumed after three 120-second preflight timeouts and two sets of five rejected groups, keeping completed points and restarting the attempt counter for the interrupted point. Thresholds stayed unchanged.

The table uses independent extrema of per-point medians. CPU is seconds per second of input. The repeat includes all flagged points, the top camera and game rates, all screen rates, CDEF Dance and Zero AD.

| Sweep | Speed passes | Min fps | Min vs x264 | Max CPU | Max RSS MiB | Max p99 ms |
|---|---:|---:|---:|---:|---:|---:|
| Fixed first | 24/24 | 85.758 | 100.090% | 2.247 | 59.578 | 149.252 |
| Fixed repeat | 11/12 | 88.465 | 91.909% | 2.200 | 59.594 | 142.319 |
| Selected development first | 15/16 | 132.762 | 92.242% | 1.403 | 66.375 | 122.892 |
| Selected development repeat | 6/8 | 145.719 | 92.728% | 1.254 | 66.109 | 121.491 |

Three points missed at least once. The gate uses the ratio of unrounded process medians and requires 95% of the reference and 60 fps on every point.

| Input | Mbps | First vs x264 | Repeat vs x264 | Passing pairs out of three, first / repeat |
|---|---:|---:|---:|---:|
| camera720 | 8 | 100.090% | 91.909% | 2 / 1 |
| CDEF Dance | 4 | 95.170% | 94.988% | 2 / 2 |
| CDEF Dance | 16 | 92.242% | 92.728% | 1 / 1 |

On camera720 the candidate changed from 199.653 to 200.715 fps while x264 changed from 199.473 to 218.386 fps. Both groups passed the load checks. The speed miss stands. Five of six fixed and one of four selected development clips passed every measured speed and quality check. Keep the option disabled by default.

[First summary](live-timing-summary.csv) · [Processes](live-timing.csv) · [Load](live-timing-load.csv) · [Repeat summary](live-repeat-summary.csv) · [Processes](live-repeat.csv) · [Load](live-repeat-load.csv)

## Cost relative to R23

In a separate [direct comparison](live-ab.csv) with [load logs](live-ab-load.csv), the control uses the R23 release and the R22 Live settings. The candidate uses the same settings with paired RMS enabled. These changes are relative to the control median at each point. The two configurations produce different streams.

| Input | Mbps | Throughput change | CPU time change |
|---|---:|---:|---:|
| camera720 | 4 | −17.88% | +22.37% |
| camera720 | 8 | −14.30% | +19.29% |
| camera1080 | 8 | −16.85% | +21.21% |
| camera1080 | 16 | −18.16% | +26.16% |
| game720 | 8 | −3.82% | +4.06% |
| game1080 | 16 | −4.13% | +5.50% |
| CDEF Dance | 8 | −9.86% | +12.03% |
| CDEF Dance | 16 | −8.23% | +9.04% |
| Zero AD | 2 | +2.08% | −2.14% |

## Reproduction

Start with [R22 Live](../r22/README.md#reproduction), including `WMEDIA_BENCH_LIVE_MIDPOINT=1`. Add `WMEDIA_BENCH_PAIRED_RMS=1` for R24. The R24 release SHA-256 is `8ef2152c9ed86e94ffb3ec349de24348d275fd180c31dc8d223346a0d9756ac3`. The R23 control is `ab90f2d91a53bb7ce758386fd94ef87a25228561fccd52fb087119fde366d479`. The macOS workspace run passed 225 Rust tests, 37 Python tests and Clippy with warnings denied. To recompute the archived curves and speed checks from the repository root, run the following commands.

```bash
B=crates/wmedia_bench
R="$B/results/r24"
cargo build --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
target/release/examples/track_bd --full-precision "$R/live.csv"
for run in timing repeat; do
  python3 "$B/tools/report.py" "$R/live.csv" "$R/live-$run.csv" --load-log "$R/live-$run-load.csv"
done
```

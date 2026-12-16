# R12 H.264 temporal direct prediction on Apple M1

The [R11 diagnosis](../r11/README.md) identified a large luma error in predicted camera frames. Forcing B pictures while retaining spatial direct prediction made the lowest rate much worse. R12 tests a new way to derive the two vectors of a disposable B macroblock from the motion recorded in the following P picture.

## Encoder change

Enable `b_prediction.temporal_direct_min_qp` in an RDO session. The default remains spatial direct. The slice header and encoder make the temporal choice together on each attempt, including VBV retries. A flat group with a one-frame gap to each anchor has a distance scale factor of 128. Halve each signed component of the collocated vector with half-sample ties toward positive infinity. Subtract that original component from the result to obtain the second vector. Intra blocks imply zero motion. Retain explicit prediction if the reference is older, the subblocks disagree, the block uses fine partitions or either projection is unavailable. Groups spanning a flash, longer intervals and pyramid branches retain spatial direct prediction.

A direct block carries zero motion differences into the entropy contexts. The neighbouring prediction state still needs the actual vectors. After quantization a direct block with no coefficients becomes B_Skip. At macroblock QP 48 and above, temporal mode raises the motion price cap from 12 to 40. At the lowest rate, a cap of 12 allowed explicit signalling to consume most of the budget. The final Live configuration keeps the default conventional pairing ceiling of 32 and raises the moving ceiling from 40 to 44. It drops the previous limit on long displacements. All other settings, including four workers, four slices and the ten-frame lookahead, follow [R10](../r10/README.md). No clip-specific options or validation or test clips were used.

## Live quality

The [40 decoded points](live.csv) use the same x264 veryfast reference rows as [R10](../r10/live.csv). Every candidate passed the frame count, queue, VBV and byte-for-byte FFmpeg reconstruction checks. Each quality column compares the [old](../r10/live-curves.csv) and [new](live-curves.csv) BD-rate percentages. Each metric independently requires at most +10% using actual rates. Both camera resolutions come from the same original CIF clip. The last four rows are selected native development inputs.

| Input | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| camera720 | 11.211 → 5.372 | 27.717 → 18.955 | 1.794 → −5.773 |
| camera1080 | 7.008 → 3.127 | 29.540 → 23.806 | −6.733 → −12.727 |
| game720 | 0.607 → 1.813 | 0.122 → −1.461 | −1.898 → −1.037 |
| game1080 | 1.027 → 2.416 | 8.866 → 4.402 | −3.690 → −1.522 |
| screen720 | −48.878 → −48.878 | −44.230 → −44.230 | −44.397 → −44.397 |
| screen1080 | −48.990 → −48.990 | −43.279 → −43.279 | −44.344 → −44.344 |
| ananta | 52.912 → 51.738 | 66.020 → 62.342 | 27.729 → 21.649 |
| cdef-dance | −0.768 → −1.098 | 9.017 → 8.380 | 1.042 → 0.002 |
| exvs | 5.941 → 5.954 | 8.758 → 8.771 | 2.248 → 2.260 |
| zero-ad | 75.023 → 79.273 | 50.606 → 51.994 | 32.011 → 31.876 |

Four of six fixed curves and two of four selected development curves pass. Camera720 at 1 Mbps changed from 976.28 kbps and SSIM 0.912446 to 891.688 kbps and 0.920381. At 8 Mbps it used fewer bits and lost absolute quality. Game SSIM improved at both resolutions while PSNR and VMAF lost ground. Zero AD worsened by 4.250 percentage points in PSNR BD-rate. The results do not support enabling this policy by default.

## Experiments that determined the settings

The preliminary screens below use encoder reconstruction and omit VMAF. None of their timings enter the reports.

- [Filter and chroma offsets](f.csv) vary equal alpha and beta offsets in syntax units (`f`) or the two chroma QP offsets (`c`). At 720p the best positive filter step lowered Live camera SSIM BD-rate by just 0.018 points. The original offsets remain.
- [8×8 coefficient screen](b.csv) varies the AC or DC rounding bias in sixty-fourths (`a`, `d`), rounds larger magnitudes to nearest (`n1`), changes the correlation threshold in quarters (`h`) or uses the existing trellis weight (`t`). A larger AC bias of 30 raised camera SSIM BD-rate to +48.616%.
- [Group length screen](g.csv) sets the maximum B count (`g`), vector price cap (`p`), macroblock QP where the cap rises from 12 (`k`), controller pairing ceiling (`q`) and disposable offset (`x`). The `b1` suffix component allows all pan distances. Extending the temporal prototype to two and three B pictures at the same settings raised camera720 SSIM BD-rate from +18.976% to +27.637% and +46.718%. Only one-frame distances on both sides were implemented in the product.
- The first [full decode](a-live.csv) allowed pairs through controller QP 51. Its [game720 VMAF curve](a-live-curves.csv) reached +9.849%, with a severe per-point loss at 1 Mbps. The [schedule screen](plan.csv) varies minimum temporal slice QP, long-path percentage at 24 pixels, moving pair QP ceiling and B QP offset in that order. Limiting moving pairs to 44 restored game720 SSIM at 1 Mbps from 0.871710 to 0.915320. The [first speed check](a-trial-summary.csv) used the earlier build and settings. See [runs](a-trial.csv) and [load checks](a-trial-load.csv).
- A [faster variant](early.csv) ended both the list search and split search when direct SAD was at most 64 times the motion price. Its [camera720 SSIM curve](early-curves.csv) worsened to +19.320%. Speed relative to x264 at 8 Mbps was [94.961%](early-timing-summary.csv) and [96.982%](early-repeat-summary.csv). The first result misses the unrounded gate. The retained design keeps the 40-unit shortcut for the list search and still considers splits. See [first runs](early-timing.csv), [load](early-timing-load.csv), [repeat runs](early-repeat.csv) and [repeat load](early-repeat-load.csv).

## Reusing fractional predictions

Keep the two list predictions and their rounded average when probing split shapes. This avoids two new motion compensations. Both builds ran the final Live settings at 8 Mbps for 720p and 16 Mbps for 1080p. All 48 bitstream hashes matched the corresponding decoded candidate. Each change uses the ratio of medians across three runs per side in AB, BA, AB order. The load guard rejected one entire group in the second experiment.

| Input | Throughput change | CPU per input second | p99 change |
|---|---:|---:|---:|
| camera720 | +0.35% / +0.68% | −0.46% / −0.87% | −0.74% / −2.00% |
| camera1080 | +0.86% / +0.63% | −1.06% / −1.07% | −0.25% / −0.73% |
| game720 | +1.52% / +0.48% | −1.10% / −0.72% | −5.37% / −0.07% |
| game1080 | +2.41% / +0.54% | −1.55% / −0.58% | +1.09% / −0.57% |

[First runs](share-ab.csv) and [load checks](share-ab-load.csv) · [Repeat runs](share-ab-repeat.csv) and [load checks](share-ab-repeat-load.csv)

## Live throughput

Every point used three fresh x264 and three candidate processes in AB, BA, AB order. Each of the 40 candidate timing groups matched the decoded hash. The driver deferred starts until background activity was at most 0.8 CPU cores over one second. It rejected four whole groups for exceeding the 1.0-core average or 1.5-core single-run limit and reran them. The [first report](live-timing-summary.csv) and [independent repeats](live-repeat-summary.csv) retain the separate medians. See [runs](live-timing.csv), [load](live-timing-load.csv), [repeat runs](live-repeat.csv) and [repeat load](live-repeat-load.csv).

| Input | Mbps | First fps | Repeat fps | First vs x264 | Repeat vs x264 |
|---|---:|---:|---:|---:|---:|
| camera1080 | 16 | 90.551 | 90.608 | 106.507% | 107.183% |
| camera1080 | 8 | 116.12 | 115.367 | 129.532% | 128.248% |
| camera720 | 8 | 200.115 | 200.798 | 94.28% | 94.116% |
| cdef-dance | 2 | 182.401 | 181.411 | 92.152% | 91.459% |
| cdef-dance | 4 | 175.019 | 175.54 | 91.68% | 93.539% |
| exvs | 2 | 117.006 | 117.761 | 98.473% | 98.535% |
| game1080 | 16 | 123.94 | 124.137 | 116.284% | 112.083% |
| game1080 | 8 | 148.133 | 148.674 | 130.863% | 131.306% |
| game720 | 8 | 266.731 | 267.092 | 101.984% | 101.829% |
| zero-ad | 16 | 132.952 | 131.277 | 95.981% | 94.196% |
| zero-ad | 4 | 175.289 | 174.545 | 98.179% | 97.803% |
| zero-ad | 8 | 153.26 | 152.509 | 95.058% | 94.998% |

The fixed set passed 23/24 speed points. Both screen clips and both games passed all gates. The camera720 point missed 95% of the reference by 1.53 and 1.89 fps. One pair out of three passed in the first group and two in the repeat. The ratio of medians failed in both groups. Maximum pictures in flight was 11 including the input under submission.

The four selected development inputs passed 11/16 speed points on the first attempt. Two Zero AD points changed outcome on repeat. The 8 Mbps and 16 Mbps repeats measured 94.998% and 94.196% of the reference. Keeping both decisions gives 9/16 consistent passes. EXVS alone passed all four speed points and all quality metrics. CDEF Dance passed the quality gates but missed every speed point. The full development set and Windows AVX2 performance remain open.

## Recording and compatibility

With the new prediction option left off, all [88 historical candidate hashes](default-replay.csv) matched. The replay covered 40 Live, 24 Recording and 24 ZeroLatency points. ZeroLatency never uses B pictures. Its earlier speed measurements remain unchanged in the report history.

For a separate [24-point Recording run](recording.csv), use the [R9 Recording settings](../r9/README.md#reproduction) plus only `WMEDIA_BENCH_B_TEMPORAL=0`. Keep the original pan limit and both P references. Compare the [old](../r9/recording-curves.csv) and [new](recording-curves.csv) curves against identical x264 medium reference points.

| Input | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| camera720 | 24.350 → 22.055 | 32.430 → 29.048 | 12.459 → 9.889 |
| camera1080 | 20.351 → 19.268 | 34.370 → 33.319 | 1.962 → −0.022 |
| game720 | 32.290 → 33.411 | 42.958 → 44.536 | 38.228 → 39.849 |
| game1080 | 31.240 → 32.254 | 51.021 → 52.258 | 25.416 → 26.870 |
| screen720 | 6.433 → 6.433 | 16.831 → 16.831 | 21.306 → 21.306 |
| screen1080 | 3.405 → 3.405 | 14.736 → 14.736 | 13.191 → 13.191 |

Every camera metric improved, every game metric regressed and all six SSIM curves remained outside the limit. Maximum pictures in flight was 41. At CRF 22 the two selected 1080p inputs passed both speed checks in both groups. Camera1080 reached 62.266 and 62.176 fps. Game1080 reached 84.860 and 84.817 fps. The load guard rejected one repeat group before retrying. The other 22 speed points were not remeasured with temporal prediction. Retain spatial direct as the Recording baseline.

[First report](recording-timing-summary.csv), [runs](recording-timing.csv), [load checks](recording-timing-load.csv) · [Repeat report](recording-repeat-summary.csv), [runs](recording-repeat.csv), [load checks](recording-repeat-load.csv)

## Reproduction

Follow the [R10 Live build and settings](../r10/README.md#reproduction). Set the following variables for the candidate before the quality run. Keep this environment for timing. The earlier QP 51 experiment used `51,51` instead.

```bash
unset WMEDIA_BENCH_B_PAN
export WMEDIA_BENCH_B_TEMPORAL=0
export WMEDIA_BENCH_B_PAIR_QP=32,44
```

Finish all builds and functional and quality checks before comparisons. Use the [load guard](../tracks_protocol.md#timing-isolation) and a fresh log for every run. The following commands replay the archived quality and speed calculations after building the release example `track_bd`.

```bash
B=crates/wmedia_bench
R="$B/results/r12"
target/release/examples/track_bd --full-precision "$R/live.csv"
for mode in live recording; do
  for run in "$mode-timing" "$mode-repeat"; do
    python3 "$B/tools/report.py" "$R/$mode.csv" "$R/$run.csv" --load-log "$R/$run-load.csv"
  done
done
```

| Release build | SHA-256 |
|---|---|
| Initial temporal, before pixel reuse | `59ad08c5e082fe621657919b9d6b12b301e782acdc1a5ebb7cb9ed226bec9dd3` |
| Final | `f47ad34c673870aac81975d1f136beeb2cb3eaddcc05852c6565c9bb35631ff7` |
| Early exit experiment | `fdef0ad7a9c29da9b2b9835448c3c68bdeee7c1f00d78d03129f6183c1e36bac` |

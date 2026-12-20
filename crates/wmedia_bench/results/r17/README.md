# R17 Live H.264 stationary regions on Apple M1

## Why the slower point mattered

In [R16](../r16/README.md), Zero AD at 2 Mbps improved in quality but slowed down by 7.36% against R15. A separate frame trace showed expensive P pictures throughout the near-static opening. The source previews agreed while reconstruction error at coarse QP made many bands fail the stationary test. A band tests 256 samples against the reconstructed reference. The usual limit is five differences larger than the local QP-dependent tolerance.

The optional `Tuning::live_still_misses` setting changes this limit for a short, confirmed still run in reordered Live ABR with RDO. The previous and current source previews must differ by less than one luma level on average, as must each of the next three steps. Preview distances use integer arithmetic. A short tail, forced IDR, rate change or end of GOP interrupts the run. The override excludes the IDR itself, flash pictures and pictures already receiving the dedicated repeat offset.

The candidate allows 40 misses among 256 band samples. A qualifying band can try the existing stationary skip thresholds and shorter motion search. Each accepted P_Skip still checks the inferred motion and all three planes against the reconstructed reference. The override applies to one picture and its retries. No extra frames are retained. The default is `None`. This is independent of the R16 transition switch. All comparisons below keep the latter enabled.

## Selecting the threshold

The [reconstruction screen](still.csv) used four Zero AD rates for each setting. This preliminary check omitted independent decoding and VMAF. We then compared three settings with the R16 executable at 2 Mbps. Each row uses three fresh processes per side. The prototype checks an environment variable on the eligible P pictures. The final encoder reads its tuning structure.

| Allowed misses | Control fps | Prototype fps | Control CPU s/s | Prototype CPU s/s | Runs and guard |
|---:|---:|---:|---:|---:|---|
| 10 | 164.03 | 166.91 | 0.954 | 0.925 | [Runs](probe-10.csv) · [Load](probe-10-load.csv) |
| 20 | 162.85 | 196.82 | 0.958 | 0.837 | [Runs](probe-20.csv) · [Load](probe-20-load.csv) |
| 40 | 161.73 | 212.63 | 0.967 | 0.782 | [Runs](probe-40.csv) · [Load](probe-40-load.csv) |

## Restricting the change to low credit

The broader prototype applied the 40-sample limit without a credit check. It changed 57 of 109 streams. On screen1080 at 16 Mbps, the rate fell from 1,455 to 1,444 kbps and PSNR fell by 0.198 dB. On screen720 at 1 Mbps it spent 394.52 versus 393.52 kbps and lost 0.030 dB. The largest increase in SSIM BD-rate on the development set was 1.246 percentage points on Not Broken. The broader policy was discarded.

[Prototype points](broad-live.csv) and [curves](broad-live-curves.csv) · [Development points](broad-native.csv) and [curves](broad-native-curves.csv)

The final policy requires at most 65% remaining buffer credit, the same threshold as R16's temporary still-picture QP adjustment. This confines the relaxed test to periods when recovering bits is useful. All 24 fixed streams now match R16, as do 82 of the 85 development streams, including the extra Mini Metro point.

## Decoded quality

The [replay](replay.csv) covers 109 distinct Live candidate streams. The [fixed and selected comparison](live.csv) shares four development clips with the [full development sweep](native.csv). The 40 fixed and selected points also reproduced their R16 SHA-256 values with the new setting disabled. Identical streams reuse decoded quality. Changed streams underwent strict FFmpeg decoding, byte comparison against reconstruction, PSNR, SSIM and VMAF measurements, timing checks, verification of the one-second buffer and a peak of 11 pictures in flight. The x264 veryfast reference rows are identical to R16. No validation or test clips were used.

The [fixed and selected curves](live-curves.csv) retain four fixed passes and two selected development passes. The [full development curves](native-curves.csv) retain 14 PSNR, 10 SSIM and 16 VMAF passes. The same 10 of 21 clips meet all three limits. Each metric must independently reach at most +10% per clip at equal quality. The [protocol](../tracks_protocol.md) uses actual Annex B rates, SSIM in dB and unrounded BD-rate results.

Only three points changed from R16. Each cell gives R16 → final.

| Input and target | Actual kbps | PSNR dB | SSIM | VMAF |
|---|---:|---:|---:|---:|
| Zero AD 2 Mbps | 2589.352 → 2576.760 | 29.511 → 29.676 | 0.854070 → 0.857034 | 60.297 → 60.410 |
| Zero AD 4 Mbps | 4915.104 → 4915.876 | 31.635 → 31.626 | 0.904736 → 0.904580 | 70.768 → 70.724 |
| Ohka Art 2 Mbps | 1019.766 → 1019.249 | 41.695 → 41.692 | 0.984394 → 0.984388 | 89.790 → 89.787 |

Zero AD moves from +28.266% to +28.174% PSNR, +27.533% to +27.494% SSIM and +19.231% to +19.263% VMAF. It still misses all three limits. Ohka Art retains −1.826% PSNR and +5.564% SSIM to three decimals, with VMAF moving from −0.464% to −0.463%. Camera720 and camera1080 still miss SSIM at +18.955% and +23.806%.

## Timing on Apple M1

Builds, tests, decoding and throughput measurements ran serially. Each speed point used three fresh pairs in AB, BA, AB order. The wall rate includes startup and drain. It must reach both 60 fps and 95% of the reference median. The guard waits for at most 0.8 background cores and discards a whole group for a mean above 1.0 or a single run above 1.5. One camera720 group at 2 Mbps reached 2.392 background cores during a run and was discarded. The repeats had no rejections.

| First sweep | Speed | Quality and speed | Min fps | Min vs x264 | Max CPU s/s | Max RSS MiB | Max p99 ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| Six fixed clips | 24/24 | 4/6 | 105.089 | 108.917% | 1.772 | 59.266 | 125.666 |
| Four selected development clips | 16/16 | 2/4 | 131.224 | 97.318% | 1.408 | 66.438 | 118.476 |

The extrema are independent. Unpaced latency includes queue residence. [Initial summary](live-timing-summary.csv) · [Raw measurements](live-timing.csv) · [Load](live-timing-load.csv)

The [17 independent repeats](live-repeat-summary.csv) all passed. These covered every screen and Zero AD point, the highest camera and game rates at both resolutions and CDEF Dance at 16 Mbps. CDEF Dance was closest to the relative speed limit at 97.318% and 99.240%. [Repeat runs](live-repeat.csv) · [Load](live-repeat-load.csv)

| Zero AD target | First fps | Repeat fps | First vs x264 | Repeat vs x264 | Throughput change vs R16 | CPU change vs R16 | p99 change vs R16 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 2 Mbps | 208.452 | 209.783 | 110.724% | 112.103% | +31.62% | −19.08% | −12.07% |
| 4 Mbps | 200.570 | 205.725 | 112.084% | 114.981% | +1.78% | −1.98% | +1.09% |
| 8 Mbps | 188.596 | 188.422 | 118.904% | 118.064% | −1.79% | +0.85% | −0.64% |
| 16 Mbps | 153.853 | 153.463 | 112.245% | 111.357% | −2.12% | +1.26% | +2.15% |

The last three columns use a [separate build comparison](live-ab.csv) with its own [load record](live-ab-load.csv). Only the 2 Mbps point shows a large speed improvement. The 8 and 16 Mbps streams were unchanged. The single comparison at each higher rate cannot establish a repeatable speed effect there.

Ohka Art at 2 Mbps was the only changed point outside the selected clips. The 600-picture, 30 Hz capture reached 435.657 and 441.264 fps, or 424.423% and 435.007% of x264. These two measurements do not certify the full ladder.

[Ohka Art summary](native-timing-summary.csv) · [Runs](native-timing.csv) · [Load](native-timing-load.csv) · [Repeat summary](native-repeat-summary.csv) · [Runs](native-repeat.csv) · [Load](native-repeat-load.csv)

## Reproduction

Follow the [R16 settings](../r16/README.md#reproduction), including the [R12 Live configuration](../r12/README.md#reproduction). Use the same environment for all inputs. Leave the new setting unset for the control and set it to 40 for the candidate. Follow the [timing protocol](../tracks_protocol.md#timing-isolation) after completing quality checks. To recalculate the archived reports, run the following commands from the repository root.

```bash
export WMEDIA_BENCH_LIVE_TRANSITIONS=1
export WMEDIA_BENCH_LIVE_STILL_MISSES=40
B=crates/wmedia_bench
R="$B/results/r17"
cargo build --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
for table in live native; do
  target/release/examples/track_bd --full-precision "$R/$table.csv"
  for run in timing repeat; do
    python3 "$B/tools/report.py" "$R/$table.csv" "$R/$table-$run.csv" --load-log "$R/$table-$run-load.csv"
  done
done
```

| Build | SHA-256 |
|---|---|
| R16 | `f36850a0c27134d36aac5e2f2343b95bbba73c7871acf286a07c8aca9a963238` |
| Threshold probe | `4efdc6edb6ad890cac8af8ea113274b57ab9944996f033a65cab26d8676d7bb2` |
| Without credit check | `16d3a9c216a766396f564e8558cc4a52068e2e697fcf344afa1f4774a3dc84a4` |
| Final | `d4e2dac8cfea228be4d4ef227969a2483c1a66462c0c9a14e3dc4f6a4cf4dcdc` |

# R16 Live H.264 scene transitions on Apple M1

## Where the bits went

On Zero AD at 4 Mbps, the two IDRs consumed 779,368 bytes, almost 60% of the stream. The picture changed abruptly near frame 80. Luma mean squared error on P pictures averaged 135.83, compared with 15.01 on the two IDRs. On Ananta the old encoder scheduled a 265,623-byte P picture at frame 40 ahead of B picture 39. The new layout had a similar brightness distribution to the old one.

The [breakdown by picture type](planes.csv) uses FFprobe and FFmpeg on nine points, including fresh x264 veryfast encodes. Threaded x264 can vary across runs. These diagnostics do not replace the archived quality references. On camera720 at 4 Mbps, mean luma SSIM for P pictures was 0.9745 versus 0.9765 for x264. The B-picture gap was wider at 0.9629 versus 0.9709. Picture counts and display positions differ between encoders.

[Original packet traces](before.csv) and [candidate traces](after.csv) are in decode order. Display indices start at zero. The point column here uses Mbps. The diagnostic samples every 907th luma byte up to the last four rows. Change is the mean absolute difference from the previous display frame. Detail averages absolute differences at offsets of four pixels and four rows. The last column counts differences of at least eight as a percentage of samples. Encoder decisions use their own grid.

## Live ABR policy

The optional policy reuses the 32×18 luma preview. Each sample averages a 2×2 patch. All distances are integer means of absolute differences. Live retains ten frames of lookahead, four slices, four workers and a GOP limit of 60.

- A change of at least 40 followed by a change of at most four can start an IDR even when the histograms match. A queued rate change or forced IDR on that following frame prevents confirmation.
- B groups cannot cross a step of 32 or more. Two consecutive changes of at least 32 can raise the intervening P picture's feedback QP by up to 12, capped at 44. This limits spending when adjacent references have little in common.
- When mean change rounds down to zero on arrival and on three more steps, an ordinary P picture can recover buffer credit. At 65% credit or less, its temporary QP increment is at most eight and stops at 34. The near-repeat feedback policy takes precedence. The packet limit and fractional refill are unchanged.

## Decoded results

The [replay](replay.csv) reproduced all 88 hashes with the policy disabled. The [Live ladder](live.csv) includes six fixed clips and four selected development clips. With the option enabled, 30 of 40 streams still matched the [prior decoded streams](../r12/live.csv). Every changed stream went through strict FFmpeg decoding, byte comparison with the encoder reconstruction, timestamp and buffer checks, and measurement of all three metrics. Peak outstanding input count was 11. No timing from these checks is used for comparisons.

The [curves](live-curves.csv) use actual Annex B rates and the same x264 veryfast reference rows on both sides. Each cell shows prior → candidate BD-rate in percent. Each metric must be at most +10% on each clip. SSIM uses the dB scale.

| Input | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| Zero AD | 79.273 → 28.266 | 51.994 → 27.533 | 31.876 → 19.231 |
| Ananta | 51.738 → 37.795 | 62.342 → 37.144 | 21.649 → 13.379 |
| EXVS | 5.954 → 6.872 | 8.771 → 9.148 | 2.260 → 2.450 |

The fixed set keeps four quality passes. Camera720 and camera1080 still miss SSIM at +18.955% and +23.806%. EXVS and CDEF Dance retain their passes. EXVS loses some quality at 8 and 16 Mbps. Zero AD and Ananta remain above all three limits.

Zero AD illustrates why a better curve can still mean worse quality at one setting. At 8 Mbps the encoder spends 21.8% fewer bits and loses 2.60 VMAF. At 4 Mbps it spends 5.9% fewer bits and gains 3.10 dB PSNR. The target is an ABR setting with one second of VBV credit. These two-second windows can differ substantially from target.

| Target Mbps | Actual kbps | PSNR dB | SSIM | VMAF |
|---:|---:|---:|---:|---:|
| 2 | 2662 → 2589 | 27.655 → 29.511 | 0.83833 → 0.85407 | 59.76 → 60.30 |
| 4 | 5225 → 4915 | 28.539 → 31.635 | 0.88352 → 0.90474 | 69.78 → 70.77 |
| 8 | 9625 → 7531 | 34.598 → 33.785 | 0.94487 → 0.93603 | 81.33 → 78.73 |
| 16 | 14555 → 13001 | 37.114 → 37.067 | 0.96707 → 0.96677 | 88.25 → 88.52 |

## All 21 development clips

The [per-clip table](development.csv) gives the locked geometry, frame rate and length, changed stream count, minimum and maximum deviation from target on the original four points, quality curves and pass decisions. The [prior points](prior.csv) and [candidate points](native.csv) share the [R8 x264 reference rows](../r8/native.csv). Both use the R16 executable with only the new setting toggled, or the verified results for identical streams on the four selected inputs. The comparison covers 4,440 source pictures per pass. No validation or test inputs were used.

Each configuration completed 84 operating points plus the [Mini Metro extension](../r8/README.md#full-live-development-sweep). Both tools now share the same rate ladder for cropped heights. At 716 lines, Mini Metro uses 1, 2, 4 and 8 Mbps with 16 Mbps as the extra candidate point. Its SSIM BD-rate remains +39.322%. All 20 changed streams were decoded again. Of the 21 inputs, both [prior](prior-curves.csv) and [candidate](native-curves.csv) pass 14 PSNR, 10 SSIM and 16 VMAF curves. The same ten pass all three. These are development quality results. The speed experiment covers only four selected clips.

Three further clips changed beyond the selected inputs. QuizKnock SSIM improved from +20.505% to +11.652%, RWBY Ruby from −1.288% to −10.342%. Ohka Art regressed from +5.544% to +5.564%. At a target of 16 Mbps, Ohka Art averaged 4.897 Mbps and Shaka Apex 15.148 Mbps over 600 frames. Neither target deviation changed at that point.

## Timing

Builds, tests, quality runs and speed comparisons ran serially. Each point ran three pairs of fresh processes in AB, BA, AB order. The guard required at most 0.8 background cores before launch. A group mean over 1.0 or a run over 1.5 discarded the entire group. The median process rate including startup and drain must reach both 60 fps and 95% of x264 veryfast. Each minimum and maximum below is taken independently. CPU is seconds per second of input. Latencies are unpaced and include queue residence.

| Live inputs | Speed | Both quality and speed | Min fps | Min relative | Max CPU | Max RSS MiB | Max p99 ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| Fixed | 24/24 | 4/6 | 104.219 | 110.808% | 1.778 | 59.281 | 126.684 |
| Selected development | 15/16 | 2/4 | 133.143 | 84.970% | 1.394 | 66.453 | 120.312 |

The [first sweep](live-timing-summary.csv) discarded six busy groups. The [independent repeat](live-repeat-summary.csv) discarded none. It covered the highest rate on both camera and game resolutions, all eight Zero AD and Ananta points, and CDEF Dance at 16 Mbps. All 13 decisions held. CDEF Dance reached 98.503% and 99.293%. Zero AD at 2 Mbps reached only 84.970% and 86.137%. All six individual pairs at that point missed. The previous version had [mixed results](../r15/README.md) on this point.

[First runs](live-timing.csv) and [load record](live-timing-load.csv) · [Repeated runs](live-repeat.csv) and [load record](live-repeat-load.csv)

The [direct comparison with R15](live-ab.csv) discarded three groups under the [same load limits](live-ab-load.csv). The table shows percent changes in process throughput, CPU cost and median p99. The two binaries produced different streams. At 2 Mbps on Zero AD the extra CPU cost accompanies a quality improvement. During motion at frame 90 the encoder spent 7,971 bytes instead of 4,149 at the same slice QP of 51. This slowdown and the remaining quality misses keep the policy experimental.

| Clip | Mbps | Throughput | CPU | p99 |
|---|---:|---:|---:|---:|
| Zero AD | 2 | −7.36 | +9.84 | −1.58 |
| Zero AD | 4 | +2.14 | +0.17 | −11.70 |
| Zero AD | 8 | +6.52 | −5.76 | −18.78 |
| Zero AD | 16 | +2.77 | −3.25 | −19.63 |
| Ananta | 2 | −0.05 | +2.04 | −6.53 |
| Ananta | 4 | +1.91 | −0.11 | −2.49 |
| Ananta | 8 | +0.04 | +1.99 | +2.24 |
| Ananta | 16 | +0.98 | +3.32 | +4.21 |

## Exploratory trials

The [screening data](trials.csv) compare individual prototypes against the same Live baseline. The point column is in bits per second. Each row records the rate, mean slice QP, reconstruction PSNR and SSIM, SSIM in dB, disposable picture count and stream digest. These screens use the encoder's reconstruction and omit VMAF, independent decoding and speed judgments. A selected policy must still pass the separate decoded comparison. Variant fields appear in the following order.

| Binary | Variant fields and observation |
|---|---|
| r16probe | Skip MSE scale in eighths of squared lambda, minimum link weight. Relaxing skip checks for colocated zero motion degraded Ananta and camera720. |
| r16pool | Maximum B count, recovery frames for a single P+B pair, B QP offset. Pooling feedback over 24 frames with offset nine moved camera720 SSIM BD-rate from +18.955% to +18.663%. |
| r16hold | Quiet QP increment, maximum change, reused IDR protection, cut threshold. An uncapped increment of five degraded Zero AD at 2 Mbps from 27.655 to 26.241 dB. |
| r16aq | Spatial weight in quarters, temporal multiplier, P QP deadband. Removing AQ improved camera720 PSNR BD-rate to −1.186%. SSIM still missed at +18.183%. |
| r16anchor | Increment, maximum change, QP cap, cut threshold, required future steps. Blocking B pairs at a settled change captured the layout switch on Ananta. A maximum change of one also penalized screen content. |
| r16split | One disposable picture with temporal direct prediction from individual 8×8 quadrants. Camera720 SSIM reached +18.591%. The implementation was discarded. |
| r16credit | Same fields as r16anchor followed by maximum eligible credit in percent. Requiring mean change below one and credit at most 65% preserved the fixed screen hashes. |
| r16burst | Large change threshold, feedback pooling horizon, feedback QP increment. These runs inherit the credit settings 8, 0, 34, 40, 3, 65. |
| r16wide | Same fields as r16burst followed by the B-group step limit and minimum QP for a burst. The selected variant on Zero AD was `32_0_12_32_0`. |

## Reproduction

Start with the [R12 Live configuration](../r12/README.md#reproduction) and the [locked inputs](../../datasets/README.md). The control leaves `WMEDIA_BENCH_LIVE_TRANSITIONS` unset. Set it to `1` for the candidate. The original binary for the [R15 comparison](../r15/README.md) has SHA-256 `a6219526ae0c1bc3e9858772d56b9ff2ce903d6767f1a2508f0453f7caa5f5a9`. The R16 binary has SHA-256 `f36850a0c27134d36aac5e2f2343b95bbba73c7871acf286a07c8aca9a963238`.

```bash
B=crates/wmedia_bench
R="$B/results/r16"
cargo build --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
export WMEDIA_BENCH_LIVE_TRANSITIONS=1
python3 "$B/tools/tracks.py" live quality --split dev --tools aq-tree-b-rdo-angles --side candidate > candidate.csv
for table in live prior native; do
  target/release/examples/track_bd --full-precision "$R/$table.csv"
done
for run in live-timing live-repeat; do
  python3 "$B/tools/report.py" "$R/live.csv" "$R/$run.csv" --load-log "$R/$run-load.csv"
done
```

The development command covers the original four points. Keep the additional Mini Metro measurement at 16 Mbps using the [R8 extension procedure](../r8/README.md#reproduction) in the same Live environment. Use the [timing protocol](../tracks_protocol.md#timing-isolation) with a fresh load log after all quality checks finish.

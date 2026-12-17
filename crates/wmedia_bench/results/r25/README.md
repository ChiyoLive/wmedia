# R25 Live search and midpoint allocation on Apple M1

## Selecting the search by nominal QP

[R24](../r24/README.md) passed every fixed quality curve. Its 8 Mbps camera720 repeat ran at 91.909% of x264 veryfast throughput. Even at stable encoder speed, variation in reference speed was enough to change the outcome. CDEF Dance missed at 4 and 16 Mbps. In a separate replay of 20 R24 streams we checked the packet hashes and the QP recorded for each picture. On the top rate of both camera clips all 58 P pictures serving as future anchors used QPs 22–25. At the next lower rate all used QPs 27–30. CDEF Dance at 16 Mbps had 50 such anchors at QPs 21–25.

Fine quantization can correct a prediction error in the residual. The [new policy](../../../wmedia_h264_enc/src/tuning.rs) spends less time on motion search there. It applies only when both paired RMS and midpoint allocation are enabled for Live ABR with RDO. It uses no input identifiers, frame sizes or bitrate cutoffs.

- For a single B picture between adjacent anchors, use each picture's own nominal QP before offsets and VBV retries. Below QP 26 the future P picture uses its ordinary SATD search, while the B picture uses SAD. The P picture keeps its offset. A positive B offset receives an additional reduction of one at QP 25 and two at QP 24 or less. The offset cannot cross zero. For example, the configured offset of nine becomes three at QP 24, four at 25 and five at 26.
- At nominal QP 26 and above the R24 metric policy still applies. The candidate separately reduces the existing paired search threshold from 34 to 32. This controls the early exits of P motion search at the current slice QP, including retries.

## Experiments

The [36 exploratory encodes](screens.csv) use actual Annex B lengths, reconstructed I420 and the Live budget check. They omit VMAF. The two prototypes used the R24 settings with the following overrides. Fields are separated by underscores.

| Binary | Fields in order |
|---|---|
| r25limits | Minimum nominal QP for P RMS, minimum for B RMS, partition threshold, intra threshold, fractional refinement threshold, local B search threshold, nominal QP below which the four threshold overrides apply |
| r25adjust | Minimum nominal QP for P RMS, minimum for B RMS, maximum additional midpoint discount below 26, local B search threshold below 26, paired search minimum slice QP |

Replacing only the top rate in each R24 camera curve gives a preliminary estimate of the tradeoff. Doubling the partition and intra thresholds below 26 raised SSIM BD-rate to +10.300% and +11.378%. Reverting to SATD on P pictures alone gave +9.681% and +10.276%. Using SATD on P and SAD on B with the two-step discount gave +9.742% and +9.851%. We also screened the other three rates with the earlier search refinement at 32. The final camera streams matched the selected prototype hashes at all eight points.

We timed two prototypes against R24 separately from quality runs. Each used three fresh processes per side, switching order for the middle pair. All four groups passed the load check. These figures measure throughput relative to R24. They do not count toward the x264 gate.

| Fine-QP metrics | camera720 8 Mbps | CDEF Dance 16 Mbps |
|---|---:|---:|
| [P SATD, B RMS](pilot-26_0_2_4_34.csv) · [load](pilot-26_0_2_4_34-load.csv) | +17.75% | +6.48% |
| [P SATD, B SAD](pilot-26_26_2_4_34.csv) · [load](pilot-26_26_2_4_34-load.csv) | +21.88% | +7.74% |

## Quality and stream checks

The [control replay](replay.csv) includes 40 Live streams from the R24 binary and 24 each for ZeroLatency and Recording from the new binary. All matched the respective verified hashes. The [40 Live encodes](live.csv) from the R25 binary changed 16 streams. Each passed the packet and one-second VBV checks and matched FFmpeg decoding byte for byte. The maximum number of pictures in flight was 11.

The [BD-rate curves](live-curves.csv) use the same x264 veryfast reference rows as R24 and PCHIP integration at actual bitrates. Each metric must stay at or below +10% before rounding.

| Clip | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| camera720 | −4.196% | +9.459% | −12.672% |
| camera1080 | −7.431% | +9.381% | −18.722% |
| game720 | −1.805% | −5.606% | −4.917% |
| game1080 | −1.064% | +0.740% | −3.894% |
| screen720 | −49.301% | −44.795% | −44.039% |
| screen1080 | −49.360% | −43.603% | −43.955% |
| Ananta | +36.133% | +32.958% | +11.455% |
| CDEF Dance | −2.560% | +6.800% | −0.007% |
| EXVS | +4.108% | +5.601% | +0.571% |
| Zero AD | +25.978% | +25.548% | +18.019% |

Both camera SSIM margins improved but remain below one percentage point. Both resolutions come from the same source. Both games, CDEF Dance and Ananta regressed on all three measures. Ananta and Zero AD exceed all three limits.

## Timing against x264 veryfast

Builds, tests, quality checks and timing ran serially. Each point used three new processes per encoder in AB, BA, AB order with the [background load limits](../tracks_protocol.md#timing-isolation) unchanged. The first point waited through three 120-second preflight timeouts. The first sweep rejected one group and the repeat rejected one. Each column below reports its own extreme across point medians. CPU is seconds per second of input. Energy was unavailable.

| Sweep | Speed passes | Min fps | Min vs x264 | Max CPU | Max RSS MiB | Max p99 ms |
|---|---:|---:|---:|---:|---:|---:|
| Fixed first | 24/24 | 107.190 | 107.261% | 1.743 | 59.375 | 117.720 |
| Fixed repeat | 12/12 | 107.141 | 109.526% | 1.746 | 59.359 | 116.600 |
| Selected development first | 15/16 | 131.564 | 94.433% | 1.406 | 66.328 | 125.666 |
| Selected development repeat | 8/8 | 151.571 | 96.162% | 1.186 | 66.375 | 124.424 |

The repeat covered all flagged points, the highest camera and game rates, all screen rates, CDEF Dance and Zero AD. The speed gate requires at least 60 fps and 95% of x264 on each point.

| Previous miss | Mbps | First vs x264 | Repeat vs x264 | Pairs passing out of three, first / repeat |
|---|---:|---:|---:|---:|
| camera720 | 8 | 107.261% | 109.526% | 3 / 3 |
| CDEF Dance | 4 | 94.433% | 96.162% | 2 / 3 |
| CDEF Dance | 16 | 96.967% | 99.956% | 3 / 3 |

At 4 Mbps CDEF Dance ran at 179.748 versus 190.343 fps, then 180.905 versus 188.125 fps. The first miss stands. All six fixed clips passed every measured quality and speed gate. Only EXVS passed both among the four selected development clips. The other 17 development clips and the validation and test splits remain unmeasured with this configuration. The options remain off by default.

[First summary](live-timing-summary.csv) · [Processes](live-timing.csv) · [Load](live-timing-load.csv) · [Repeat summary](live-repeat-summary.csv) · [Processes](live-repeat.csv) · [Load](live-repeat-load.csv)

## Direct comparison with R24

The separate [nine-point run](live-ab.csv) used the R24 release and settings as the control. The [load guard](live-ab-load.csv) rejected five groups. Differences compare medians within each point. The two builds can produce different streams. A single sweep cannot establish small changes reliably.

| Input | Mbps | Throughput change | CPU time change |
|---|---:|---:|---:|
| camera720 | 4 | +7.01% | −1.71% |
| camera720 | 8 | +17.33% | −16.16% |
| camera1080 | 8 | +0.04% | −0.03% |
| camera1080 | 16 | +23.18% | −21.88% |
| game720 | 8 | +7.18% | −5.61% |
| game1080 | 16 | +3.41% | −2.07% |
| CDEF Dance | 8 | −2.46% | +2.42% |
| CDEF Dance | 16 | +9.12% | −8.17% |
| Zero AD | 2 | −1.60% | +1.54% |

## Reproduction

Use the [R24 settings](../r24/README.md#reproduction) on commit `640049d` and override `WMEDIA_BENCH_PAIRED_SEARCH_QP=32`. The R25 release SHA-256 is `22a01c763f073cf01937b23933fb034497e427264657388c5539f5282a77ea60`. The R24 control is `8ef2152c9ed86e94ffb3ec349de24348d275fd180c31dc8d223346a0d9756ac3`. The workspace passed 226 Rust tests, 37 Python tests and Clippy with warnings denied on macOS. Recompute the archived results from the repository root.

```bash
B=crates/wmedia_bench
R="$B/results/r25"
cargo build --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
target/release/examples/track_bd --full-precision "$R/live.csv"
for run in timing repeat; do
  python3 "$B/tools/report.py" "$R/live.csv" "$R/live-$run.csv" --load-log "$R/live-$run-load.csv"
done
```

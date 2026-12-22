# R15 H.264 chroma and motion search on Apple M1

All three candidates passed the 24 fixed speed points in the first sweep. Only ZeroLatency also passed every fixed quality curve. A clip passes when all four speed points and all three BD-rate metrics pass. Each minimum and maximum in the table is taken independently across the first sweep. CPU is seconds per second of video. Latencies are per-process p99 medians in unpaced runs, including queue residence.

| Mode and inputs | Speed | Quality | Both | Min fps | Min vs reference | Max CPU | Max RSS MiB | Max p99 ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| ZeroLatency fixed | 24/24 | 6/6 | 6/6 | 203.003 | 97.640% | 0.922 | 19.219 | 8.916 |
| Live fixed | 24/24 | 4/6 | 4/6 | 105.565 | 108.017% | 1.765 | 59.250 | 126.032 |
| Recording fixed | 24/24 | 0/6 | 0/6 | 70.087 | 143.658% | 2.850 | 149.062 | 620.813 |
| Live selected development | 15/16 | 2/4 | 2/4 | 132.543 | 93.752% | 1.403 | 66.469 | 143.161 |

## What changed

Two profiles of the previous release at 4 Mbps on camera720 and game1080 showed frequent samples in chroma residual coding, P_Skip checks and motion search. The profiles ran separately from timing. R15 keeps the [ZeroLatency](../r14/README.md#policy), [Live](../r12/README.md#reproduction) and [Recording](../r9/README.md#reproduction) configurations unchanged.

- Both chroma planes now keep predictions in eight rows of eight bytes through motion compensation, averaging and residual preparation. The encoder copies rows directly when all quantized coefficients are zero. Cropped source edges still replicate the last visible sample.
- NEON interpolates eight chroma samples at a time. The transform works on two adjacent 4×4 tiles and extracts both DC terms before AC quantization. The encoder applies the chroma DC transform separately. The [kernel tests](../../../wmedia_dsp/tests/motion.rs) cover all sixteen tile masks, untouched output slots and randomized scalar comparisons.
- The integer search skips repeated full-pixel candidates after rounding. For projected refinement, an interior NEON batch supplies all thirteen staggered SAD scores. The encoder checks the displacement range once and visits half samples first as before. It still verifies the shortlist with full SAD. Crops, borders and restricted ranges retain the individual candidate checks.

The [replay](replay.csv) matched all 88 verified candidate SHA-256 values. The quality data therefore come from the decoded [ZeroLatency](../r14/tier.csv), [Live](../r12/live.csv) and [Recording](../r9/recording.csv) streams. This covers six fixed inputs per mode plus four selected Live development inputs. Each input has four operating points.

## Implementation trials

Each comparison uses three fresh processes per side in AB, BA, AB order. Percentages compare medians of process throughput or CPU seconds per second of video. Both sides produced the same streams.

| Change and control | Points | Throughput change | CPU change | Rejected groups |
|---|---:|---:|---:|---:|
| [Packed chroma vs R14](uv-ab.csv) · [load](uv-ab-load.csv) | 4 ZeroLatency | +4.76% to +6.88% | −7.37% to −5.51% | 1 |
| [Chroma and search vs R14](axis-ab.csv) · [load](axis-ab-load.csv) | 5 ZeroLatency | +8.30% to +21.81% | −17.59% to −9.35% | 0 |
| [Chroma and search vs R14](axis-live-ab.csv) · [load](axis-live-ab-load.csv) | 3 Live | +3.31% to +10.38% | −9.12% to −4.10% | 0 |
| [DC-only row reconstruction vs chroma and search](fine-ab.csv) · [load](fine-ab-load.csv) | 4 ZeroLatency | −3.50% to −0.24% | +2.64% to +3.82% | 2 |

The last prototype also added local assertions for the source and reference footprints before NEON loads. The final release keeps the assertions and drops the extra row reconstruction. These comparisons use different controls and cannot be added together.

## Timing protocol

The [load guard](../tracks_protocol.md#timing-isolation) waits for at most 0.8 background cores before starting a group. It discards all six processes if the mean exceeds 1.0 core or any individual run exceeds 1.5. Builds, tests, replay and timing ran serially. Repeats use fresh processes and retain the first result. The throughput gates apply to the median wall rate including startup and drain, at least 60 fps and at least 95% of the reference median. All three BD-rate limits apply independently at +10%. Decisions use unrounded measurements.

## ZeroLatency vs OpenH264 2.7.0

The [first sweep](zero-timing-summary.csv) and [full repeat](zero-repeat-summary.csv) each passed all 24 speed points. R14 had 19 consistent passes. These five points had at least one miss in R14.

| Input | Mbps | First / repeat fps | First / repeat vs OpenH264 | Passing pairs out of 3 |
|---|---:|---:|---:|---:|
| camera720 | 1 | 662.922 / 666.928 | 104.970% / 105.674% | 3 / 3 |
| camera720 | 2 | 556.679 / 548.317 | 101.100% / 102.300% | 3 / 3 |
| camera720 | 4 | 459.476 / 465.137 | 97.640% / 97.165% | 2 / 3 |
| game720 | 4 | 569.005 / 568.710 | 101.947% / 102.190% | 3 / 3 |
| game1080 | 4 | 297.402 / 297.530 | 103.514% / 103.441% | 3 / 3 |

The first attempt to start timing timed out after 120 busy seconds before launching an encoder. Each full sweep then rejected two groups. The first camera720 group at 4 Mbps included a pair at 94.522%. Its median CPU time per input second was 0.406 s against OpenH264's 0.348 s. At the same bitrate game720 took 0.313 s against 0.239 s. Higher throughput can still cost more CPU time. The narrowest quality margin remains 0.222 percentage points on camera1080 SSIM. The two resolutions share one camera source.

[First processes](zero-timing.csv) and [load](zero-timing-load.csv) · [Repeat processes](zero-repeat.csv) and [load](zero-repeat-load.csv)

## Live vs x264 veryfast

All 24 fixed points passed in all three individual pairs. The four top camera and game rates repeated successfully. The [quality curves](../r12/live-curves.csv) still miss SSIM on camera720 (+18.955%) and camera1080 (+23.806%). The game and screen clips pass all three metrics at both resolutions.

All 16 selected development points were measured twice. CDEF Dance and EXVS passed all speed and quality checks in both sweeps. Ananta passed all speed points but missed SSIM by 52.342 percentage points. Zero AD at 2 Mbps passed only one pair in each group. Its full curve misses all three quality gates, with PSNR BD-rate at +79.273%. The [first sweep](live-timing-summary.csv) discarded four groups and the [repeat](live-repeat-summary.csv) discarded one. The rejected Zero AD group averaged 1.210 background cores and peaked at 2.146.

[First processes](live-timing.csv) and [load](live-timing-load.csv) · [Repeat processes](live-repeat.csv) and [load](live-repeat-load.csv)

## Recording vs x264 medium

The [full sweep](recording-timing-summary.csv) rejected two busy groups. All 24 points passed in every accepted pair. The two 1080p CRF 22 [repeats](recording-repeat-summary.csv) also passed. Camera1080 delivered 70.087 and 70.363 fps, game1080 delivered 97.112 and 96.955 fps. The [six SSIM penalties](../r9/recording-curves.csv) range from +14.736% on screen1080 to +51.021% on game1080. On the latter, CRF 37 produced 3.257 Mbps at SSIM 0.968377, close in bitrate to x264 at CRF 27 with 3.275 Mbps and SSIM 0.979129. The formal comparison integrates over the common quality range.

[First processes](recording-timing.csv) and [load](recording-timing-load.csv) · [Repeat processes](recording-repeat.csv) and [load](recording-repeat-load.csv)

## Third measurement of borderline points

Every point flagged for repetition in either external sweep received one more group. All three groups passed the load check. The table keeps the first two medians in view even when the third changes the decision.

| Mode | Input | Mbps | First | Repeat | Third | Passing pairs across all nine |
|---|---|---:|---:|---:|---:|---:|
| ZeroLatency | camera720 | 4 | 97.640% | 97.165% | 98.576% | 7 |
| Live | cdef-dance | 16 | 95.739% | 98.637% | 97.146% | 8 |
| Live | zero-ad | 2 | 93.752% | 91.984% | 96.093% | 4 |

Zero AD at 2 Mbps changes decision. The candidate reached 174.636, 171.947 and 174.050 fps while x264 reached 186.274, 186.932 and 181.127 fps. The third candidate was slightly slower than the first. The reference slowed enough to cross the threshold. The conservative count remains 15/16 Live development speed points. At the fastest measured reference median the candidate needs 177.585 fps to pass. The load guard cannot eliminate scheduling or thermal variation.

ZeroLatency [report](zero-third-summary.csv), [processes](zero-third.csv) and [load](zero-third-load.csv) · Live [report](live-third-summary.csv), [processes](live-third.csv) and [load](live-third-load.csv)

## Final ZeroLatency build vs R14

Both releases use the same search policy. All ten groups passed the load checks. These are the five points that missed at least once in R14. Each entry gives the first and second independent change relative to the R14 median.

| Input | Mbps | Throughput change | CPU change | p99 change |
|---|---:|---:|---:|---:|
| camera720 | 1 | +11.83% / +13.71% | −12.06% / −13.71% | −6.04% / −4.62% |
| camera720 | 2 | +11.55% / +11.77% | −11.38% / −11.81% | −3.25% / −2.43% |
| camera720 | 4 | +1.91% / +11.90% | −6.55% / −10.63% | +4.73% / −8.24% |
| game720 | 4 | +8.38% / +9.44% | −9.41% / −10.05% | −2.06% / −3.57% |
| game1080 | 4 | +11.21% / +5.41% | −11.52% / −8.40% | −3.14% / −2.58% |

Throughput improved and CPU usage fell in both comparisons at every point. The camera720 p99 change at 4 Mbps switched sign. A tail latency improvement there remains unproven.

[First comparison](zero-ab.csv) and [load](zero-ab-load.csv) · [Second comparison](zero-ab-repeat.csv) and [load](zero-ab-repeat-load.csv)

## Reproduction

Use the [track protocol](../tracks_protocol.md) with four workers, four slices, 120 frames and separate environments for each mode. Use the [R10 ZeroLatency settings](../r10/README.md#reproduction) with `WMEDIA_BENCH_FAST_SEARCH_QP=27`, the [R12 Live settings](../r12/README.md#reproduction) and the [R9 Recording settings](../r9/README.md#reproduction). Peak outstanding inputs including the current frame were 1, 11 and 41 respectively. Complete all build, test and stream checks before timing. Use a separate load log per run.

The following commands recompute the external reports from archived measurements. Each report checks process order, complete pairs, accepted load groups and the verified wmedia and OpenH264 hashes. Threaded x264 can produce different bytes across processes.

```sh
set -e
cargo build --offline --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
B=crates/wmedia_bench
R="$B/results/r15"
for mode in zero live recording; do
  case "$mode" in
    zero) quality="$B/results/r14/tier.csv" ;;
    live) quality="$B/results/r12/live.csv" ;;
    recording) quality="$B/results/r9/recording.csv" ;;
  esac
  for pass in timing repeat third; do
    run="$R/$mode-$pass"
    if [ "$mode-$pass" = recording-third ]; then continue; fi
    python3 "$B/tools/report.py" "$quality" "$run.csv" --load-log "$run-load.csv" | diff -u "$run-summary.csv" -
  done
done
```

| Build | SHA-256 |
|---|---|
| R14 control | `664a8ae644f42221967d23499547e5092d1b1ad441e0af4de9db668e9b137e3d` |
| Packed chroma | `b4648857d50d8d4035a65d1dfdcbae21fb0eafafb043bc5f45381a3ca1625820` |
| Chroma and search | `8ffb4950e1ea043440253c4d85a30888775f5fd2597f6e1d3a4b96f7221523eb` |
| DC-only reconstruction | `7e89dc3b4c6765c322534e548157e0cb343535b32e7c27835b277a94b2fe9989` |
| Final | `a6219526ae0c1bc3e9858772d56b9ff2ce903d6767f1a2508f0453f7caa5f5a9` |

Only the configured candidates on this Apple M1 were timed. The fixed clips are short, unpaced regressions. Four selected Live development inputs cannot establish performance across the 21-source development set. Windows AVX2 execution, long rate-control runs, energy measurements and held-out evaluation after a configuration freeze remain open.

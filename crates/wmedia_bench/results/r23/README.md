# R23 H.264 progress on Apple M1

## Product gaps

These [fixed regression](../tracks_protocol.md) results use the measured configuration for each track. The first sweep covers four points on each of six clips. The repeat column counts points tested again. Minimum fps and minimum relative throughput include repeats and may occur on different inputs. Each clip must pass all speed checks and all three BD-rate limits. These configurations require explicit tuning. Their results come from separate release builds.

| Track and build | Speed | Repeat | Min fps | Min vs reference | Clips passing all checks |
|---|---:|---:|---:|---:|---:|
| [ZeroLatency R15](../r15/README.md) | 24/24 | 24/24 | 202.576 | 97.165% | 6/6 |
| [Live R21](../r21/README.md) | 24/24 | 12/12 | 102.439 | 105.299% | 4/6 |
| [Live R22 experiment](../r22/README.md) | 24/24 | 12/12 | 102.003 | 105.018% | 4/6 |
| [Recording R20](../r20/README.md) | 24/24 | 9/9 | 69.682 | 142.772% | 0/6 |

The table below counts individual quality checks passing at +10% or less. A clip failing one metric cannot pass on the strength of another.

| Curves | PSNR | SSIM | VMAF | Worst BD-rate |
|---|---:|---:|---:|---|
| [ZeroLatency](../r14/tier-curves.csv) | 6/6 | 6/6 | 6/6 | camera1080 SSIM +9.778% |
| [Live R21](../r21/live-curves.csv) | 6/6 | 4/6 | 6/6 | camera1080 SSIM +19.832% |
| [Live R22](../r22/live-curves.csv) | 6/6 | 4/6 | 6/6 | camera1080 SSIM +16.711% |
| [Recording](../r20/recording-curves.csv) | 2/6 | 0/6 | 2/6 | game1080 SSIM +49.566% |

- ZeroLatency has a 0.222 percentage point margin on its closest quality check. The two camera sizes use the same underlying source. Preserve both the [bitstream checks](../r15/replay.csv) and the narrow camera720 speed margin when changing shared code.
- Live has two distinct camera issues. The [per-window analysis](../r21/README.md#where-the-ssim-difference-appears) identifies smooth luma regions at low rates. At higher rates disposable B pictures account for much of the difference. R22 improved both camera curves but left SSIM 4.529 and 6.711 percentage points above the limit. Its [CDEF Dance repeat](../r22/live-repeat-summary.csv) also missed the speed gate on a development input.
- Recording needs better compression across content types. The two screen clips already meet PSNR, the cameras meet VMAF and the games miss every limit. More search is possible at some operating points. The [camera1080 CRF 22 repeat](../r20/recording-repeat-summary.csv) leaves only 9.682 fps above the absolute minimum. Measure extra work there before expanding it across the ladder.

Recent Live and Recording experiments cover four of the 21 development clips. R21 Live passes two and R20 Recording [misses all four](../r20/dev-curves.csv). Recheck the full development set when selecting a candidate. Keep validation and test inputs sealed until the configurations are frozen.

## R23 CABAC output

A two-second macOS sample of the R22 Live executable on CDEF Dance at 16 Mbps found 216 top-of-stack samples in CABAC level coding, 129 in 8×8 residual coding and 106 in smaller coefficient coding. Explicit B-picture candidate selection accounted for 37 samples. Profiling ran separately from timing on the input repeated ten times. We chose to reduce the frequency of output handling shared by all these arithmetic coding paths.

The arithmetic coder now keeps a 64-bit lower bound. Before each update it holds at most 31 pending shifts. A renormalization adds at most seven. The interval needs nine more bits and the carry needs one, so 48 bits suffice. The encoder transfers a 32-bit word when ready, defers all-one words until the carry is resolved, and accounts for every shift immediately when comparing coding decisions. The CAVLC path is unchanged.

The [tests](../../../wmedia_h264_enc/src/picture/cabac.rs) compare a short unbounded interval against all 32 possible tail lengths. Another test forces six consecutive deferred words and both carry outcomes. The full release test run passed 221 Rust tests and 37 benchmark tool tests. The [replay](replay.csv) matched 24 [ZeroLatency](../r14/tier.csv), 40 [Live R22](../r22/live.csv) and 24 [Recording R20](../r20/recording.csv) packet hashes. We reuse the independently decoded curves for these streams.

## Direct comparison with R22

Builds, tests, profiling, replay and all timed groups ran serially. The [timing protocol](../tracks_protocol.md#timing-isolation) uses three fresh processes per side in AB, BA, AB order. Percentages below compare process medians. Each internal comparison ran once. All six points improved in both throughput and CPU time. The size of a small gain can vary between runs.

| Track | Input | Mbps or CRF | R22 fps | R23 fps | Throughput change | CPU time change |
|---|---|---:|---:|---:|---:|---:|
| Live | camera720 | 8 | 227.00 | 231.21 | +1.85% | −2.12% |
| Live | game1080 | 16 | 142.88 | 150.74 | +5.50% | −4.58% |
| Live | CDEF Dance | 8 | 184.42 | 190.03 | +3.04% | −2.55% |
| Live | CDEF Dance | 16 | 148.10 | 152.64 | +3.07% | −2.77% |
| Recording | camera720 | 22 | 148.21 | 152.09 | +2.62% | −3.13% |
| Recording | game1080 | 22 | 95.54 | 100.16 | +4.84% | −4.89% |

The [Live comparison](word-live-ab.csv) discarded [two groups](word-live-ab-load.csv). A preflight timeout interrupted the first attempt after the first rejection. On resumption, the guard restarted its attempt counter. The [Recording comparison](word-recording-ab.csv) discarded [one group](word-recording-ab-load.csv). No rejected run contributes to a median.

## Targeted comparisons with x264

All three pairs at each measured point met both speed limits in each sweep. The first Live sweep discarded two busy groups. Neither the Live repeat nor the Recording sweeps rejected any groups. The prior 94.961% CDEF Dance result remains in the R22 archive. These checks establish the speed of R23 at the points below only.

| Mode and input | Mbps or CRF | First fps | First vs x264 | Repeat fps | Repeat vs x264 |
|---|---:|---:|---:|---:|---:|
| Live camera720 | 8 | 235.647 | 108.361% | — | — |
| Live game1080 | 16 | 152.525 | 136.128% | — | — |
| Live CDEF Dance | 8 | 194.929 | 107.432% | 195.698 | 109.799% |
| Live CDEF Dance | 16 | 158.033 | 100.243% | 156.526 | 100.415% |
| Recording camera1080 | 22 | 73.254 | 205.699% | 73.819 | 207.537% |

- Live [first summary](live-timing-summary.csv), [processes](live-timing.csv), [load](live-timing-load.csv), [repeat summary](live-repeat-summary.csv), [processes](live-repeat.csv) and [load](live-repeat-load.csv).
- Recording [first summary](recording-timing-summary.csv), [processes](recording-timing.csv), [load](recording-timing-load.csv), [repeat summary](recording-repeat-summary.csv), [processes](recording-repeat.csv) and [load](recording-repeat-load.csv).

## Reproduction

Use the [Live R22 settings](../r22/README.md#reproduction) on both builds for Live, and [Recording R20 settings](../r20/README.md#reproduction) on both for Recording. The R23 release SHA-256 is `ab90f2d91a53bb7ce758386fd94ef87a25228561fccd52fb087119fde366d479`. The control SHA-256 is `9efc1c53acefe0bb840334dee6e9be7690c580bcfc104e2f8123dd14df7788aa`. Recompute the external comparisons from the repository root.

```bash
B=crates/wmedia_bench
R="$B/results/r23"
cargo build --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
for run in timing repeat; do
  python3 "$B/tools/report.py" "$B/results/r22/live.csv" "$R/live-$run.csv" --load-log "$R/live-$run-load.csv"
  python3 "$B/tools/report.py" "$B/results/r20/recording.csv" "$R/recording-$run.csv" --load-log "$R/recording-$run-load.csv"
done
```

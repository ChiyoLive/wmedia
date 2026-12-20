# R13 H.264 throughput on Apple M1

## What changed

- NEON diagonal half-sample prediction now computes all eight lanes in signed 16-bit arithmetic. For symmetric pairs a, b, c of horizontal filter values, rewrite a − 5b + 20c as (a − b) + 4(c − b) + 16c. Two arithmetic shifts by two discard the four bits below the final rounding boundary. A halving add keeps the intermediate sum in range. The last shift by six rounds once and clips to bytes. The full-width load checks the six-tap footprint once per vector.
- When all four B chroma tiles use the same motion and active lists, interpolate an 8×8 region per active reference. Average the two predictions after interpolation. Split vectors still use the tile path.
- Load a full luma block without replicating edges when all rows and columns are visible. Record chroma AC presence during quantization. When an entire plane has no AC syntax to emit, clear its neighbour counts together. Preserve luma Intra16x16 DC handling, chroma DC and all syntax for partially coded groups.

The [motion tests](../../../wmedia_dsp/tests/motion.rs) exercise the values immediately below, on and above every diagonal rounding transition, extreme tap combinations and short final rows. The [encoder test](../../../wmedia_h264_enc/src/picture.rs) checks one-way and two-way B predictions against independently interpolated tiles. No encoder option, lookahead depth or bit allocation changed.

## Bitstream checks

All [88 candidate hashes](replay.csv) matched the previously decoded streams. This covers 72 fixed points plus 16 selected Live development points, 120 frames each. The quality measurements below come from those earlier runs. The six fixed clips include two resolutions of each of three sources. The four development inputs are a targeted sample. Neither set establishes performance on held-out sources.

| Mode | Settings | Decoded streams | BD-rate curves |
|---|---|---|---|
| ZeroLatency | [R10](../r10/README.md#reproduction) | [24 points](../r10/zero.csv) | [6 curves](../r10/zero-curves.csv) |
| Live | [R12](../r12/README.md#reproduction) | [40 points](../r12/live.csv) | [10 curves](../r12/live-curves.csv) |
| Recording | [R9](../r9/README.md#reproduction) | [24 points](../r9/recording.csv) | [6 curves](../r9/recording-curves.csv) |

## Measurement procedure

Each point uses three fresh processes per side in AB, BA, AB order with four workers and four slices. Build, test, stream replay and throughput runs were separate and serial. The [load guard](../tracks_protocol.md#timing-isolation) waits for a one-second sample at or below 0.8 background cores. A group above 1.0 background cores on average or 1.5 during any process is discarded in full. Every accepted candidate process must reproduce its decoded hash. The runs include startup and drain. Compare the two process medians, retaining both decisions when a point is repeated.

For the speed check, require at least 60 fps and at least 95% of the external reference. For each input, require BD-rate at most +10% separately for PSNR, SSIM in dB and VMAF using actual rates. A clip needs all four speeds and all three quality checks. Decisions precede display rounding. ZeroLatency uses OpenH264 2.7.0, Live uses x264 veryfast and Recording uses x264 medium.

## Paired Live trials

All columns compare with the same R12 binary at the same settings. Each successive prototype adds a change to the previous column. The final build includes formatting and the new tests. These independent groups estimate a combined effect. Their differences cannot isolate the effect of a single step. Throughput changes use ratios of median wall fps. CPU changes use seconds per second of input. The p99 column compares the median of the three per-process p99 values.

| Input | Mbps | Whole chroma | + NEON luma | + load and counts | Final | Final CPU | Final p99 |
|---|---:|---:|---:|---:|---:|---:|---:|
| camera720 | 8 | +0.99% | +5.92% | +10.37% | +7.70% | −8.95% | −6.08% |
| camera1080 | 16 | +1.27% | +5.99% | +8.44% | +8.99% | −9.50% | −8.65% |
| game720 | 8 | +1.98% | +3.42% | +6.75% | +5.62% | −7.14% | −2.16% |
| game1080 | 16 | −3.54% | +5.11% | +9.53% | +11.10% | −10.87% | −6.33% |

[Chroma runs](chroma-ab.csv) and [load](chroma-ab-load.csv) · [Luma runs](filter-ab.csv) and [load](filter-ab-load.csv) · [Combined runs](clear-ab.csv) and [load](clear-ab-load.csv) · [Final runs](live-ab.csv) and [load](live-ab-load.csv)

The chroma-only experiment regressed on game1080. With all changes together, both builds improved throughput and CPU cost on all four inputs. On camera720 at 8 Mbps, two final groups failed the load checks before the accepted group measured 201.30 fps for R12 and 216.81 fps for R13.

## Live vs x264 veryfast

The fixed set passed all 24 speed points, up from 23 in R12. All four high-rate repeats passed. The minimum first-pass throughput was 98.161 fps. The lowest ratio was camera720 at 8 Mbps, previously 94.280% and 94.116%. Both games and both screens passed every quality and speed check. The two cameras still exceed the SSIM limit by 8.955 and 13.806 percentage points.

The four selected development clips passed 13/16 speed points, up from 11/16 initially and 9/16 after repeats in R12. All nine repeated development decisions held. CDEF Dance passed quality but missed two speeds. Ananta passed all four speeds but failed quality. Zero AD missed both quality and the 2 Mbps speed point. EXVS alone passed both gates.

| Input | Mbps | First fps | Repeat fps | First vs x264 | Repeat vs x264 |
|---|---:|---:|---:|---:|---:|
| camera720 | 8 | 218.883 | 216.269 | 105.483% | 101.817% |
| camera1080 | 16 | 98.161 | 97.719 | 114.986% | 115.157% |
| game720 | 8 | 284.639 | 284.247 | 112.443% | 107.910% |
| game1080 | 16 | 135.493 | 134.794 | 122.320% | 122.029% |
| cdef-dance | 8 | 165.090 | 164.571 | 93.182% | 92.511% |
| cdef-dance | 16 | 136.518 | 135.716 | 88.757% | 88.215% |
| zero-ad | 2 | 159.823 | 159.583 | 84.958% | 85.291% |

The guard rejected three groups in the first sweep and one on repeat. One CDEF Dance repeat at 4 Mbps measured 2.1502 background cores on average and 4.1344 at peak. After rejection and retry the accepted throughput ratio was 99.916%, compared with 98.872% initially.

[First report](live-timing-summary.csv), [runs](live-timing.csv), [load](live-timing-load.csv) · [Repeat report](live-repeat-summary.csv), [runs](live-repeat.csv), [load](live-repeat-load.csv)

## ZeroLatency vs OpenH264

First-pass speed improved from 11/24 in R10 to 13/24. The guard rejected three groups in the first pass and one in the repeat. All 13 repeated decisions held, including the two new passes. Both screen clips met every gate. All six quality curves pass. The minimum first-pass throughput was 136.006 fps. The limiting requirement is speed relative to OpenH264.

| Input | Mbps | First fps | Repeat fps | First vs OpenH264 | Repeat vs OpenH264 |
|---|---:|---:|---:|---:|---:|
| camera720 | 8 | 285.696 | 300.733 | 74.686% | 75.523% |
| camera1080 | 16 | 136.006 | 135.853 | 85.847% | 86.352% |
| game720 | 1 | 651.899 | 656.060 | 97.528% | 95.645% |
| game720 | 8 | 430.355 | 432.168 | 90.378% | 90.104% |
| game1080 | 2 | 312.630 | 308.483 | 100.662% | 97.104% |
| game1080 | 16 | 194.007 | 192.473 | 103.924% | 104.182% |

The camera720 high-rate point needs another 27.2% and 25.8% throughput at the respective reference speeds. Candidate CPU time per input second was about 57% higher than OpenH264 on both runs there. Game720 at 1 Mbps passed the repeat by only 0.645 percentage points. These short runs do not establish a large margin.

[First report](zero-timing-summary.csv), [runs](zero-timing.csv), [load](zero-timing-load.csv) · [Repeat report](zero-repeat-summary.csv), [runs](zero-repeat.csv), [load](zero-repeat-load.csv)

## Recording vs x264 medium

All 24 speed points passed. Three groups were discarded in the first sweep. The four CRF 22 repeats passed without rejection. Camera1080 at CRF 22 improved from 62.116 and 61.772 fps in R9 to 66.160 and 66.678 fps. At 66.160 fps, the difference between the process time per frame and the 60 fps budget is about 1.55 ms. This is an average over 120 frames. The slowest relative throughput was game720 at CRF 22.

| Input | CRF | First fps | Repeat fps | First vs x264 | Repeat vs x264 |
|---|---:|---:|---:|---:|---:|
| camera720 | 22 | 141.671 | 141.538 | 174.446% | 172.452% |
| camera1080 | 22 | 66.160 | 66.678 | 190.080% | 191.249% |
| game720 | 22 | 189.550 | 191.104 | 137.083% | 139.415% |
| game1080 | 22 | 91.867 | 91.795 | 148.028% | 148.520% |

Every clip still exceeds +10% SSIM BD-rate. The penalties range from +14.736% on screen1080 to +51.021% on game1080. The R12 temporal direct experiment worsened both games, so this run used the R9 spatial direct configuration.

[First report](recording-timing-summary.csv), [runs](recording-timing.csv), [load](recording-timing-load.csv) · [Repeat report](recording-repeat-summary.csv), [runs](recording-repeat.csv), [load](recording-repeat-load.csv)

## Paired ZeroLatency and Recording trials

These additional comparisons use the R12 release executable with the same options as the final executable. They isolate implementation changes from historical variation in external reference speeds. Each point had one accepted group. The guard rejected one Recording group.

| Mode | Input | Point | Throughput change | CPU change | p99 change |
|---|---|---|---:|---:|---:|
| ZeroLatency | camera720 | 8 Mbps | +6.89% | −7.54% | −5.57% |
| ZeroLatency | camera1080 | 16 Mbps | +5.33% | −5.75% | −1.46% |
| ZeroLatency | game720 | 8 Mbps | +7.84% | −6.86% | −1.82% |
| ZeroLatency | game1080 | 16 Mbps | +5.12% | −5.58% | −2.82% |
| Recording | camera1080 | CRF 22 | +7.26% | −7.24% | −7.52% |
| Recording | game1080 | CRF 22 | +7.59% | −7.24% | −6.95% |

[ZeroLatency runs](zero-ab.csv) and [load](zero-ab-load.csv) · [Recording runs](recording-ab.csv) and [load](recording-ab-load.csv)

## Where to look next

Two diagnostic macOS `sample` runs used 1 ms sampling for two seconds on camera720 at 8 Mbps, outside the timing sweeps. The R12 Live run repeated the input four times. Its largest named compute leaves were macroblock coding (289 samples), NEON row prediction (271) and the picture encode loop (223). This motivated the interpolation work.

The R13 ZeroLatency run repeated the input six times. The encode loop accounted for 468 top-of-stack samples, macroblock coding 220, [deblocking](../../../wmedia_h264_enc/src/picture/filter.rs) 198, [NEON inter transform and quantization](../../../wmedia_dsp/src/h264/motion/neon.rs) 152, motion search 130, chroma blocks 129 and CAVLC residual coding 105. Several separate SAD and refinement functions also contribute to motion search. Inlining, thread waits and multiple workers prevent interpreting these counts as wall-time percentages. Measure the cost of candidate evaluation, filtering and quantization individually before trading quality for fewer searches.

## Reproduction

Use the [track protocol](../tracks_protocol.md) and the three linked settings above, starting with a clean benchmark environment for each mode. Use the same binary for all three modes. The optional temporal direct setting is on only for Live. Slice balancing is on for ZeroLatency and Live. Run the stream checks before timing. Include all fixed inputs, plus Ananta, CDEF Dance, EXVS and Zero AD for Live. Keep new load logs for each comparison. Repeat every flagged point, all changed speed decisions, the highest rate or lowest CRF on each camera and game, and the previously sensitive Live cases. Retain the original groups.

Recreate the reports in order from the release example and the archived data.

```bash
set -e
cargo build --offline --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
B=crates/wmedia_bench
R="$B/results/r13"
for mode in live zero recording; do
  case "$mode" in
    live) q=r12 ;;
    zero) q=r10 ;;
    recording) q=r9 ;;
  esac
  for pass in timing repeat; do
    run="$R/$mode-$pass"
    python3 "$B/tools/report.py" "$B/results/$q/$mode.csv" "$run.csv" --load-log "$run-load.csv" | diff -u "$run-summary.csv" -
  done
done
```

| Release build | SHA-256 |
|---|---|
| R12 control | `f47ad34c673870aac81975d1f136beeb2cb3eaddcc05852c6565c9bb35631ff7` |
| B chroma | `733cc5e9d9298381c379c7b71a8462557fcac6f00ce120fdca725239fec647b8` |
| Plus NEON luma | `e692c52deee341750e4d8eec004cb82303001a3c774a14253738df5c4e34ab4a` |
| Plus load and counts | `78052abe8467bdf4ca7f7941ac9f3fc93aa4703cee22b7ab224cadb4a3719595` |
| Final | `82509d8d697a2bcc5a4b71aa33b0e7d3537bcbf97cb79b02893d873f7550efca` |

All runs used one Apple M1. Windows and WebAssembly compile checks do not establish throughput or SIMD behaviour on other machines. The full development set, validation and test splits, energy, long-duration rate changes and paced latency remain open.

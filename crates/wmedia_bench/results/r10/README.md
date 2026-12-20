# R10 H.264 slice balancing on Apple M1

This experiment keeps four slices and four workers. It sets slice heights from the IDR picture and keeps those boundaries through all dependent pictures. The policy is opt-in. The [R9 settings and quality references](../r9/README.md) serve as the control. All inputs contain 120 frames at 60 Hz. The four additional Live clips are selected development inputs. No validation or test clips were used.

## Where workers wait

A diagnostic build timed the work inside each slice, including preparation, coding and filtering. The table sums P-picture trial times in milliseconds by slice from top to bottom. The measurements include work on retries. The final two columns sum the per-trial maximum and average across slices. The gap estimates potential savings from redistributing work. Scheduling and synchronization can reduce the actual savings. The probe adds logging overhead, so the separate load-checked trials below determine throughput.

| Mode and input | Point | Trials | Slice 1 | Slice 2 | Slice 3 | Slice 4 | Sum of maxima | Sum of means |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Live game720 | 8 Mbps | 75 | 118.4 | 243.6 | 245.5 | 304.3 | 307.7 | 227.9 |
| Live game1080 | 16 Mbps | 94 | 310.3 | 585.3 | 685.2 | 794.5 | 804.8 | 593.8 |
| Live camera720 | 8 Mbps | 77 | 342.4 | 347.7 | 360.9 | 438.4 | 441.3 | 372.3 |
| Live cdef-dance | 16 Mbps | 68 | 417.7 | 603.7 | 458.4 | 328.6 | 604.0 | 452.1 |
| Live zero-ad | 2 Mbps | 118 | 249.8 | 456.9 | 570.0 | 534.0 | 578.6 | 452.7 |
| ZeroLatency game720 | 8 Mbps | 118 | 104.8 | 191.4 | 238.0 | 320.3 | 320.3 | 213.6 |
| ZeroLatency camera720 | 8 Mbps | 118 | 296.7 | 335.9 | 327.3 | 396.1 | 397.0 | 339.0 |
| Recording camera1080 | CRF 22 | 81 | 1199.4 | 1369.9 | 1415.1 | 1470.4 | 1480.5 | 1363.7 |

Game footage had the heaviest bottom slice. CDEF Dance had the heaviest second slice. A fixed bias toward one part of the image would be sensitive to content.

## Choosing the layout

At each IDR, sample 16 horizontal luma differences two pixels apart per complete macroblock column in each row. Distribute the cumulative cost across the requested slice count, rounding to whole macroblock rows. The layout uses no timing feedback. The first IDR after reset computes the new layout independently. Keep the committed reference buffers until the new IDR fits the stream budget.

- The [first policy](a-live.csv) added 48 to the sum of differences capped at 96. It [missed game1080](a-live-curves.csv) at +10.161% SSIM. It also moved a boundary by one row at the second IDR on both game inputs. Their [paired trials](a-ab.csv) gained 11.06% and 11.94% throughput at 720p and 1080p respectively, with 27.03% and 23.59% more peak RSS. See the [load checks](a-ab-load.csv).
- The [second policy](b-live.csv) lowered the cap to 48 and the base to 32. It assigned 16, 12, 9 and 8 rows at 720p on the game clip, and 24, 19, 13 and 12 rows at 1080p. The two game clips kept the same boundaries across both IDRs. [Game1080 SSIM](b-live-curves.csv) reached +8.866%.
- The final policy uses the second cost model. After the first IDR it keeps an existing layout if every proposed boundary is within one row. This avoids allocating new pictures for small changes. Larger changes can still temporarily require two sets of buffers.

## Quality against the same reference streams

Each row shows control → balanced BD-rate percentages. Positive numbers indicate more bytes at equal quality. The [protocol](../tracks_protocol.md) requires each of PSNR, SSIM in dB and VMAF to meet the +10% limit independently. Both sides use actual Annex B rates and the same reference rows as R9. All 64 balanced streams in the final quality run passed strict FFmpeg decoding and byte comparison with the encoder reconstruction. Clock values from these runs are excluded from throughput results.

### Live against x264 veryfast

The [40 points](live.csv) and [curves](live-curves.csv) retain all four fixed quality passes. CDEF Dance joins EXVS on the selected development subset. The camera SSIM gaps remain above +27%. Zero AD regressed by 6.088 percentage points on PSNR and 0.878 on SSIM. It remains outside all three limits.

| Clip | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| camera720 | 11.657 → 11.211 | 28.159 → 27.717 | 2.191 → 1.794 |
| camera1080 | 7.398 → 7.008 | 30.102 → 29.540 | −6.749 → −6.733 |
| game720 | 0.420 → 0.607 | −0.918 → 0.122 | −2.438 → −1.898 |
| game1080 | 1.975 → 1.027 | 9.320 → 8.866 | −3.164 → −3.690 |
| screen720 | −48.874 → −48.878 | −44.132 → −44.230 | −44.378 → −44.397 |
| screen1080 | −48.899 → −48.990 | −43.111 → −43.279 | −44.344 → −44.452 |
| ananta | 54.123 → 52.912 | 66.099 → 66.020 | 27.250 → 27.729 |
| cdef-dance | −1.617 → −0.768 | 11.293 → 9.017 | 0.933 → 1.042 |
| exvs | 6.017 → 5.941 | 8.813 → 8.758 | 2.542 → 2.248 |
| zero-ad | 68.935 → 75.023 | 49.728 → 50.606 | 32.011 → 31.632 |

### ZeroLatency against OpenH264 2.7.0

The [24 points](zero.csv) retain [six quality passes](zero-curves.csv). Game1080 loses some of its margin on all three metrics. The tightest quality result remains camera1080 SSIM.

| Clip | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| camera720 | 3.000 → 2.802 | 1.982 → 1.807 | 1.425 → 0.963 |
| camera1080 | 4.619 → 4.679 | 7.946 → 7.943 | −0.687 → −0.801 |
| game720 | −31.231 → −33.121 | −35.335 → −37.496 | −27.777 → −29.809 |
| game1080 | −8.006 → −3.589 | −11.880 → −7.320 | −8.418 → −3.024 |
| screen720 | −31.107 → −32.608 | −31.118 → −32.590 | −28.193 → −30.059 |
| screen1080 | −35.243 → −35.287 | −34.676 → −34.656 | −33.783 → −33.849 |

## Isolating slice layout

Both modes use identical settings within each pair except for `WMEDIA_BENCH_BALANCE_SLICES`. The final trials use the same executable on both sides. Each point runs uniform, balanced, balanced, uniform, uniform, balanced. The control hashes must match R9, and the balanced hashes must match the new quality run. The primary and repeat columns report separate three-run medians. Percentage pairs give changes in CPU seconds per second of input, peak RSS and latency for the first trial and the repeat. Negative changes in these cost columns are favorable.

All fixed points below use 8 Mbps at 720p or 16 Mbps at 1080p except ZeroLatency camera1080 at 4 Mbps. CDEF Dance uses 16 Mbps and EXVS uses 2 Mbps.

| Mode and clip | First fps | Repeat fps | CPU | RSS | p95 | p99 |
|---|---:|---:|---:|---:|---:|---:|
| live camera1080 | 90.55 → 89.77 | 90.32 → 90.51 | +0.77% / -0.61% | +3.72% / +3.66% | +1.33% / -1.04% | +0.28% / -0.80% |
| live camera720 | 190.81 → 196.67 | 188.03 → 197.20 | +1.19% / +0.02% | +3.30% / +3.24% | -2.02% / -5.07% | -3.33% / -2.56% |
| live cdef-dance | 116.87 → 129.03 | 116.04 → 128.63 | +0.03% / -0.08% | +3.55% / +3.70% | -5.47% / -7.74% | -9.33% / -8.84% |
| live exvs | 117.00 → 117.45 | 117.23 → 117.34 | -0.99% / -0.94% | +4.74% / +4.71% | -1.27% / +0.46% | -2.03% / +0.95% |
| live game1080 | 104.37 → 119.49 | 104.84 → 120.07 | -0.38% / -0.99% | +3.78% / +3.78% | -17.32% / -17.08% | -17.45% / -17.26% |
| live game720 | 234.47 → 262.69 | 224.71 → 261.17 | -0.63% / -3.47% | +3.94% / +4.05% | -13.83% / -15.88% | -13.68% / -15.60% |
| zero camera1080 | 215.96 → 217.10 | 220.50 → 216.82 | +0.01% / +1.25% | +13.84% / +13.84% | -1.50% / +2.08% | +3.70% / +5.64% |
| zero camera720 | 266.14 → 281.01 | 264.84 → 280.14 | -0.06% / -0.39% | +11.28% / +11.42% | -4.06% / -5.56% | -15.73% / -1.82% |
| zero game1080 | 148.49 → 180.76 | 148.30 → 181.21 | +2.44% / +2.76% | +13.99% / +13.97% | -9.29% / -12.10% | +12.36% / +17.00% |
| zero game720 | 317.54 → 400.66 | 320.75 → 407.84 | +0.75% / +0.08% | +11.55% / +11.57% | -17.67% / -22.85% | +10.78% / +11.30% |

For Live, game1080 throughput improved 14.49% and 14.53%, with little change in CPU work. Game720 improved 12.03% and 16.22%. The uniform control was slower in the second trial. Camera1080 moved in opposite directions by less than 1%. See the [first runs](live-ab.csv), [load checks](live-ab-load.csv), [repeats](live-ab-repeat.csv) and [repeat load checks](live-ab-repeat-load.csv). One repeat group was discarded for load.

For ZeroLatency, game1080 throughput improved 21.73% and 22.19%. Game720 improved 26.18% and 27.15%. The p95 latency fell but p99 rose on both clips. The [first runs](zero-ab.csv) and [repeats](zero-ab-repeat.csv) also show higher peak memory. See the [first](zero-ab-load.csv) and [repeat](zero-ab-repeat-load.csv) load checks.

In a [separate frame trace](tail.csv) with [load checks](tail-load.csv), the two slowest balanced frames were IDRs 0 and 60 in all six game runs. Each 120-frame sample uses the second slowest frame for p99. The second IDR took 4.76–4.87 ms at 720p and 10.48–10.59 ms at 1080p. The worst uniform 1080p sample took 19.86 ms on the first frame. These short trials do not establish worst-case latency. To repeat the trace, keep each ZeroLatency run's latency.csv and sort by descending encode_ns. The archive retains the four slowest frames per run.

With balancing disabled, a separate [release replay](replay.csv) matched all 88 R9 candidate hashes across the three modes and 10,560 frames. This includes all 24 Recording points. The replay measured no new Recording speed or quality curves.

## External throughput

Each point uses the [protocol's load limits](../tracks_protocol.md#timing-isolation) and three alternating pairs. The reference runs first, then second, then first. The speed flag requires a process median of at least 60 fps and at least 95% of the reference median. The table reports the minima over each set of point medians. All accepted candidate hashes and all OpenH264 hashes matched the verified quality streams. Builds, tests, quality and timing jobs ran separately.

| Mode and inputs | Speed passes | Lowest fps | Lowest relative speed | Quality passes | Both requirements |
|---|---:|---:|---:|---:|---:|
| Live fixed | 23/24 | 90.318 | 93.541% | 4/6 | 4/6 |
| Live selected development | 11/16 | 113.089 | 80.403% | 2/4 | 1/4 |
| ZeroLatency fixed | 11/24 | 127.436 | 69.145% | 6/6 | 2/6 |

The [Live report](live-timing-summary.csv) and [11 repeats](live-repeat-summary.csv) agreed on every repeated decision. Game720 at 8 Mbps reached 99.835% and 100.293% of x264 veryfast. Game1080 at 16 Mbps reached 107.257% and 108.010%. Both clips now meet the four speed and three quality requirements, along with screen720 and screen1080. The only fixed speed miss was camera720 at 8 Mbps, with 93.541% and 93.024%. At the repeat reference speed, wmedia needs about 2.1% more throughput there. EXVS passed all gates in the selected development set. CDEF Dance passed quality but missed all four speed points. See the [first runs](live-timing.csv), [first load checks](live-timing-load.csv), [repeat runs](live-repeat.csv) and [repeat load checks](live-repeat-load.csv). The two logs include three and one rejected groups respectively.

The [ZeroLatency report](zero-timing-summary.csv) and [12 repeats](zero-repeat-summary.csv) also agreed on every repeated decision. Game1080 at 16 Mbps passed at 97.641% and 95.398%. Camera1080 at 4 Mbps passed at 95.396% and 95.455%. Both margins are small and two of three pairs passed in each repeat. Only the screen inputs passed all four operating points. At 8 Mbps camera720 used about 70% more CPU time per second of input than OpenH264 and still needs about 37% higher throughput. See the [first runs](zero-timing.csv), [first load checks](zero-timing-load.csv), [repeat runs](zero-repeat.csv) and [repeat load checks](zero-repeat-load.csv). Each log includes one rejected group.

## Reproduction

Start in a clean shell for each mode. Use the [locked clips](../../datasets/README.md), [external encoder versions](../tracks_protocol.md) and [R9 configuration](../r9/README.md#reproduction). For Live include every R9 buffered and Live override. For ZeroLatency use only the ZeroLatency settings from [compare_builds.py](../../tools/compare_builds.py). The final benchmark binary has SHA-256 `7805243a7119bf7b975b6d6e21ee2c60040b22121ecc80a747e63dd918c2276d` on the measurement host. The R9, A and B binary hashes are recorded separately for comparison.

| Build | SHA-256 |
|---|---|
| R9 | `fd4cbc31238829281ecf08964de5e6a5d883d0b6520f849383ec7c436f485724` |
| A | `136991da1815574d6f6acd72aabdee47ae50e8b955d4f206c96406a8bb41a3a5` |
| B | `92dd042197b5287ac1a31e6f07eabb8d8fdf713fbf22150f7e7a703e36f4f82d` |

From the repository root, set `D` to the directory of prepared regression clips, `M` to `live` or `zero`, and `OH` to the OpenH264 wrapper path for ZeroLatency. Use Bash for the optional arguments. For the four native Live clips, specify the prepared files and `--format 1920x1080@60 --frames 120`. Preserve the archived x264 rows to avoid ABR variation.

```bash
B=crates/wmedia_bench
R="$B/results/r10"
cargo build --offline --locked --release -p wmedia_bench --features rayon --bins --example track_bd
args=(--tools aq-tree-b-rdo-angles)
if [ "$M" = zero ]; then args=(--tools modes --openh264 "$OH"); fi
export WMEDIA_BENCH_BALANCE_SLICES=1
python3 "$B/tools/tracks.py" "$M" quality "$D"/{camera,game,screen}{720,1080}.yuv \
  "${args[@]}" --side candidate > "$M-candidate.csv"
awk -F, 'NR == 1 || ($4 == "reference" && $2 ~ /^(camera|game|screen)(720|1080)$/)' "$R/$M.csv" > "$M-ref.csv"
target/release/examples/track_bd --full-precision "$M-ref.csv" "$M-candidate.csv"
```

Complete quality, builds and tests before starting the [load-checked timing groups](../tracks_protocol.md#timing-isolation). Use a fresh log on each run. For a repeat use one clip and `--point` in bits per second. Check the same candidate stream hashes with the report tool. To verify the archived external comparisons, repeat the last loop below for each mode.

```bash
python3 "$B/tools/tracks.py" "$M" confirm "$D"/{camera,game,screen}{720,1080}.yuv \
  "${args[@]}" --load-log "$M-load.csv" > "$M-time.csv"
python3 "$B/tools/report.py" "$R/$M.csv" "$M-time.csv" --load-log "$M-load.csv"
for run in timing repeat; do
  python3 "$B/tools/report.py" "$R/$M.csv" "$R/$M-$run.csv" \
    --load-log "$R/$M-$run-load.csv" > "$M-$run-check.csv"
  cmp "$M-$run-check.csv" "$R/$M-$run-summary.csv"
done
```

These short Apple M1 samples leave the full native development sweep, held-out inputs after freeze, long-run rate behavior, energy and Windows throughput open. Recording retains the R9 settings. Its quality gap needs a separate experiment.

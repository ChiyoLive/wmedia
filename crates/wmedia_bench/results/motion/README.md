# Motion and allocation experiments on Apple M1

These are quality diagnostics using the [comparison protocol](../tracks_protocol.md). Each point includes the entire Annex B stream. FFmpeg decoded every recorded candidate and its pixels matched the encoder reconstruction. Quality runs write reconstructions and can overlap other work. Ignore their timing fields for speed comparisons. No validation or test clips enter this study.

[Control](control.csv) uses `7216b5f`, four workers and four slices. ZeroLatency uses `modes` on the six fixed inputs against OpenH264 2.7.0. Live and Recording use `aq-tree-b-rdo-angles` on native development inputs against the pinned x264 veryfast and medium settings respectively. All excerpts in this directory have 120 frames. Use the dimensions and rates in the [lock file](../../datasets/wmedia-bench.lock.csv). Every variant reuses the exact external reference rows. Run the following from the workspace root to recompute BD-rate percentages on common quality ranges.

```sh
cargo build --release --locked -p wmedia_bench --features rayon --bins --example track_bd
for f in crates/wmedia_bench/results/motion/*.csv; do
    case "$f" in *_timing.csv|*_summary.csv) continue ;; esac
    echo "$f"
    target/release/examples/track_bd "$f"
done
```

## ZeroLatency

[Intra16](intra16.csv) uses `a1d75bb` and `WMEDIA_BENCH_CAVLC_I16=2`. All points retain immediate output and CAVLC. The new choice prices the largest adjacent luma change against twice the SATD bit price. One intra mode and a separate DC transform can cover the full macroblock.

| Input | Control SSIM % | Intra16 PSNR % | Intra16 SSIM % | Intra16 VMAF % |
|---|---:|---:|---:|---:|
| camera720 | +22.20 | +15.95 | +20.66 | +8.12 |
| camera1080 | +34.13 | +21.01 | +31.72 | +6.78 |
| game720 | −31.19 | −26.78 | −28.32 | −22.87 |
| game1080 | +11.00 | +7.77 | +7.41 | +6.68 |
| screen720 | −25.81 | −29.56 | −28.83 | −28.04 |
| screen1080 | −26.55 | −33.92 | −32.59 | −34.09 |

Four inputs clear all three quality limits. Both camera inputs miss PSNR and SSIM. Game720 loses some of its margin on each metric. At 2 Mbps on camera1080, PSNR goes from 29.30 to 30.33 dB. The reference reaches 35.84 dB at an actual 2.38 Mbps. The new candidate spends 1.96 Mbps.

## Buffered prediction

[Trace](trace.csv) uses `e8b7e4b` with `WMEDIA_BENCH_TEMPORAL_SEED=1`. [Pan](pan.csv) also sets `WMEDIA_BENCH_B_PAN=6` and `WMEDIA_BENCH_OVERLAP=1` on `ffa03dd`. A step with more than 6% of macroblocks translating over eight pixels on either axis limits the B group. [No B](no_b.csv) uses `e8b7e4b`, temporal seeding, parallel lookahead and `aq-tree-rdo-angles`. Disabling B pictures also changes reference management and anchor QP policy. The x264 reference retains its default B decisions.

| Recording input | Control SSIM % | Trace SSIM % | Pan SSIM % | No B SSIM % |
|---|---:|---:|---:|---:|
| freedoom | +107.59 | +103.88 | +62.01 | +61.91 |
| exvs | +79.62 | +75.61 | +75.59 | — |
| zero-ad | +42.89 | +42.18 | +29.36 | — |
| pac-man-256 | +69.84 | — | +82.78 | +86.73 |
| cdef-dance | +59.32 | — | +60.30 | +67.05 |

Dashes indicate unmeasured combinations. Long motion alone cannot identify every useful B picture. A blanket cutoff hurts the scrolling maze. Keep this control opt-in.

[Contrast](contrast.csv) uses `5b8d12d` with `WMEDIA_BENCH_STRUCTURAL_RDO=16`. Weighting the AC error of reconstructed candidates by local contrast reduces the Live cdef-dance SSIM gap from +29.97% to +28.17%. Both Recording changes stay within 0.1 percentage point on SSIM.

## Live packet budgets

The original candidate exhausted VBV credit on exvs at 2 Mbps and zero-ad at 2 and 4 Mbps. Those three points have no candidate row. Both curves fail. The [previously explored Live settings](live.csv) on `ff0b255` produced complete curves with the same VBV and no frame drops. This combined comparison does not identify any one setting as the cause.

```sh
export WMEDIA_BENCH_B_PARTITION=8 WMEDIA_BENCH_OVERLAP=1 WMEDIA_BENCH_VBV_SKIP=25,46,96
export WMEDIA_BENCH_SCROLL=256 WMEDIA_BENCH_INTRA_PROBE=12,250,6
export WMEDIA_BENCH_LIVE_STARTUP=12,16,200 WMEDIA_BENCH_REPEAT_FEEDBACK=6,6,60
```

SSIM gaps remain +15.31% on exvs, +60.50% on zero-ad and +31.09% on freedoom. No buffered curve here clears all three quality limits. These measurements cannot certify throughput.

## ZeroLatency feedback and skip pricing

[Feedback trial](zero_feedback.csv) repeats the entire Intra16 ladder. Each of the 24 verified stream hashes matched a second run of the integrated encoder with these settings.

```sh
export WMEDIA_BENCH_CAVLC_I16=2 WMEDIA_BENCH_INTER_PRICES=12,8,19
export WMEDIA_BENCH_ABR=43,60,6,60 WMEDIA_BENCH_COARSE=24,6
export WMEDIA_BENCH_SEARCH=4,8,90
```

| Input | PSNR % | SSIM % | VMAF % |
|---|---:|---:|---:|
| camera720 | +6.301 | +6.162 | +2.856 |
| camera1080 | +10.097 | +14.498 | +2.265 |
| game720 | −34.060 | −38.097 | −30.155 |
| game1080 | −7.713 | −11.119 | −7.709 |
| screen720 | −30.550 | −30.911 | −28.404 |
| screen1080 | −34.412 | −34.042 | −33.222 |

The combined candidate passes the three quality limits on five inputs. Camera1080 still misses two metrics. At its lowest target of 2 Mbps the candidate spends 2.43 Mbps and reaches 34.33 dB. This burst uses part of the initial one-second credit. Actual measured rates enter the curves. More blocks now reach motion search. Timing confirmation remains outstanding.

## ZeroLatency search and speed

On Apple M1, build the four-worker encoder at `9eec83e` and use the [track protocol](../tracks_protocol.md) with `zero`, `--tools modes` and the following overrides for all six inputs.

```sh
export WMEDIA_BENCH_CAVLC_I16=2 WMEDIA_BENCH_INTER_PRICES=12,8,19
export WMEDIA_BENCH_ABR=43,60,6,60 WMEDIA_BENCH_COARSE=24,6
export WMEDIA_BENCH_SEARCH=4,16,24 WMEDIA_BENCH_P_VECTOR_RATE=10
```

The [quality sweep](zero_search_quality.csv) reuses the pinned OpenH264 control. All [timed streams](zero_search_timing.csv) matched the verified hashes across AB, BA, AB repeats. Regenerate the [point report](zero_search_summary.csv) with `tools/report.py` using those two CSVs in that order.

| Input | PSNR % | SSIM % | VMAF % | Slowest median fps | Lowest relative speed % |
|---|---:|---:|---:|---:|---:|
| camera720 | +4.271 | +2.560 | +2.066 | 123.713 | 38.317 |
| camera1080 | +6.925 | +9.280 | +2.192 | 75.643 | 46.150 |
| game720 | −35.030 | −39.311 | −31.487 | 89.692 | 18.606 |
| game1080 | −7.972 | −11.800 | −6.661 | 66.627 | 23.342 |
| screen720 | −30.322 | −30.903 | −28.121 | 552.414 | 52.329 |
| screen1080 | −34.214 | −34.085 | −33.107 | 262.307 | 62.385 |

Each column reports its own minimum for speed. All 18 quality comparisons and all 24 absolute throughput checks pass. All 24 relative throughput checks fail the 95% threshold. On game720 at 8 Mbps the candidate uses 0.911 CPU seconds per second of video versus 0.279 for OpenH264. Its median throughput is also unusually low for that CPU cost. Track CPU work and wall time independently in follow-up experiments.

## ZeroLatency quiet bands

Use the preceding search settings plus `WMEDIA_BENCH_QUIET=96`. This candidate includes the batched NEON axial search and the chroma DC shortcut. The 24 control stream hashes stayed identical after both kernel changes. Instruction counts below come from `/usr/bin/time -l` on a single 120-frame candidate process per input at 1080p and 8 Mbps, in billions. Concurrent work was permitted in this diagnostic.

| Input | Search | Batched axial | Plus chroma DC |
|---|---:|---:|---:|
| camera | 59.68 | 56.20 | 54.24 |
| game | 39.64 | 37.61 | 36.05 |
| screen | 17.24 | 16.27 | 15.22 |

The [quiet-band quality sweep](quiet_quality.csv) passes all 18 comparisons. The camera streams remain identical. SSIM gaps are −11.436% and −39.233% on game1080 and game720. Both screen curves improve slightly, to −34.545% and −30.918%. The policy uses one setting on all inputs. It requires a quiet band and 96 exact matches among 256 luma probes before it changes skip pricing and the search budget.

The [paired repeats](quiet_timing.csv) cover the two screen inputs only. The [point report](quiet_summary.csv) shows seven of eight throughput passes. Screen720 at 1 Mbps reaches 572.061 fps, 61.119% of the reference. No overall speed pass.

## Quiet-band threshold sweep

Keep the search settings fixed and change only `WMEDIA_BENCH_QUIET` to `64` on `6aaac51`. Of the [24 quality points](quiet64_quality.csv), 15 reproduce the previous verified hashes. The other nine were decoded and measured again. [Paired timings](quiet64_timing.csv) cover all 24 points, with the screen inputs measured in a separate session. All timed stream hashes matched the quality runs. The [report](quiet64_summary.csv) gives the individual costs.

| Input | PSNR % | SSIM % | VMAF % | Throughput checks passed | Relative speed range % |
|---|---:|---:|---:|---:|---:|
| camera720 | +4.290 | +2.579 | +2.073 | 0/4 | 39.732–46.669 |
| camera1080 | +6.631 | +8.899 | +1.872 | 0/4 | 45.531–57.019 |
| game720 | −34.867 | −39.125 | −31.269 | 0/4 | 41.794–50.083 |
| game1080 | −7.510 | −11.433 | −6.313 | 0/4 | 46.817–57.750 |
| screen720 | −30.940 | −30.969 | −28.045 | 4/4 | 112.145–135.231 |
| screen1080 | −35.095 | −34.546 | −33.610 | 4/4 | 123.871–186.305 |

Screen720 at 1 Mbps now uses 0.105 CPU seconds per second of video, down from 0.167 at 96 matches. The slowest median across all inputs is 76.188 fps. The remaining 16 relative throughput misses keep ZeroLatency open.

## Live skip-budget isolation

The [one-factor sweep](skip_only.csv) uses the same controls as [the combined policy](live.csv). Enable only `WMEDIA_BENCH_VBV_SKIP=25,46,96` on the default buffered settings at `6aaac51`. All eight encodes complete, including EXVS at 2 Mbps and Zero AD at 2 and 4 Mbps. The corresponding baseline retries also failed in each of the three timing pairs.

| Input | PSNR % | SSIM % | VMAF % | Combined policy SSIM % |
|---|---:|---:|---:|---:|
| exvs | +53.782 | +86.281 | +33.893 | +15.31 |
| zero-ad | +87.039 | +76.811 | +35.347 | +60.50 |

At 2 Mbps on EXVS the isolated policy spends 2.820 Mbps and reaches 23.70 dB. The combined policy spends 2.797 Mbps and reaches 28.31 dB. Both use the same one-second buffer. Relaxing the skip test alone can recover VBV compliance on these inputs, with poor measured quality.

## Projected fractional motion and selective 8×8 probes

Use the quiet-band 64 configuration above with `WMEDIA_BENCH_PROJECTED=1` and `WMEDIA_BENCH_PARTITION_PROBE=16,6,2`. Combine the best horizontal and vertical offsets from the staggered SAD grid and verify the diagonal, best axis and predictor on all pixels. Search a quadrant independently if its SATD exceeds 16 times the bit price or exceeds both six times the bit price and twice the least quadrant SATD.

All [24 quality points](projected.csv) were independently decoded. The integrated switches reproduced the prototype quality hashes in all three [timing pairs](projected_timing.csv) per point. The [report](projected_summary.csv) uses median process throughput.

| Input | PSNR % | SSIM % | VMAF % | Throughput checks passed | Relative speed range % |
|---|---:|---:|---:|---:|---:|
| camera720 | +3.801 | +2.205 | +2.409 | 0/4 | 46.308–59.501 |
| camera1080 | +6.666 | +9.198 | +1.737 | 0/4 | 50.615–62.602 |
| game720 | −34.909 | −38.981 | −31.451 | 0/4 | 46.121–50.424 |
| game1080 | −8.199 | −12.160 | −6.230 | 0/4 | 45.651–65.824 |
| screen720 | −31.038 | −31.056 | −28.140 | 4/4 | 96.580–131.448 |
| screen1080 | −35.110 | −34.575 | −33.635 | 4/4 | 116.043–221.230 |

The minimum process median was 74.764 fps. The 95% relative target still fails on all 16 game and camera points. Mean CPU seconds per second of video across the four camera1080 points decreased from 2.078 to 2.007. Game1080 rose from 1.336 to 1.365. These runs used separate sessions, so small differences in wall time deserve a direct paired comparison before changing defaults.

## Four-way integer search on Apple Silicon

Keep the projected search settings and compare `dde0e75` with the NEON diamond kernel. Full interior macroblocks share their source loads across the four neighbours. Borders and partial macroblocks use the original bounded search. Candidate order and ties are unchanged. All 24 ZeroLatency candidate hashes matched [the verified sweep](projected.csv).

Retired instructions in billions from `/usr/bin/time -l` at 1080p, 8 Mbps and 120 frames, including process startup. The run order within each row was original, batch, batch, original. These are work measurements. They do not establish a throughput pass.

| Input | Original | Batch | Batch | Original | Mean reduction |
|---|---:|---:|---:|---:|---:|
| camera | 49.280 | 46.743 | 46.743 | 49.127 | 5.00% |
| game | 34.108 | 32.821 | 32.812 | 34.093 | 3.76% |
| screen | 5.073 | 4.892 | 4.884 | 4.961 | 2.56% |

The [three timing pairs per point](diamond_timing.csv) at `05a0f2c` reproduced the [projected quality hashes](projected.csv). The [point report](diamond_summary.csv) shows 24/24 medians above 60 fps, with a minimum of 76.464 fps. The same eight screen points meet the relative speed gate. All 16 camera and game points remain below 95%. Across the four 1080p points mean CPU time per second of video went from 2.007 to 1.884 seconds on camera and from 1.365 to 1.288 seconds on game. The two sessions used separate external reference runs.

## Shared interpolation rows

The NEON full-width SAD and motion compensation paths now share a rolling six-row filter for mixed subpixel phases. They preserve the unrounded horizontal values for the vertical pass. On the same three 1080p inputs and in the same order as the diamond experiment, mean retired instructions in billions changed from 46.78 to 43.91 on camera, 32.87 to 31.24 on game and 4.95 to 4.88 on screen. These comparisons use `1c4fca7` as the control.

The updated kernel reproduced the candidate stream hashes on the [24 ZeroLatency points](projected.csv), [16 Recording points](../development/anchor_path.csv) and [28 Live points](../development/live_path.csv). All three comparisons use the settings documented with the corresponding quality runs.

## ZeroLatency moving skip

Use `a626016` with the projected refinement and partition probe settings from the preceding diamond experiment, plus `WMEDIA_BENCH_MOVING_SKIP=80,6,145,64`. Bound the energy of the 16 signed 4×4 luma error sums and their peak magnitude before accepting a larger skip MSE at nonzero displacement. Keep the original stationary policy. Test chroma separately.

The [six decoded curves](moving_skip.csv) use the same OpenH264 quality controls. All 72 wmedia hashes from the [three timing pairs](moving_skip_timing.csv) matched their verified points. The [point report](moving_skip_summary.csv) uses a fresh reference timing in each pair.

| Input | PSNR % | SSIM % | VMAF % | Min fps | Min relative % |
|---|---:|---:|---:|---:|---:|
| camera1080 | 4.619 | 7.946 | -0.687 | 99.580 | 62.353 |
| camera720 | 3.000 | 1.982 | 1.425 | 212.233 | 51.411 |
| game1080 | -8.006 | -11.880 | -8.418 | 131.963 | 61.108 |
| game720 | -31.231 | -35.335 | -27.777 | 284.429 | 59.497 |
| screen1080 | -35.243 | -34.676 | -33.783 | 540.570 | 127.010 |
| screen720 | -31.107 | -31.118 | -28.193 | 1053.316 | 112.719 |

Camera1080 SSIM BD-rate improved from +9.198% to +7.946%. Game720 lost some quality margin. All 18 quality checks and 24 absolute speed checks passed. Only the eight screen points met the relative speed requirement. The moving skip policy remains opt-in.

At 1080p and 8 Mbps, separate instruction counts from `/usr/bin/time -l` for the same four-worker candidate are shown below. Each entry averages two processes in forward then reverse build order. The moving skip column uses the prototype with the same 24 stream hashes as the integrated policy. These counts exclude the reference and do not certify speed.

| Input | Before pruning (billion instructions) | Partition bound (billion instructions) | Bound and moving skip (billion instructions) |
|---|---:|---:|---:|
| camera1080 | 43.921 | 42.183 | 39.343 |
| game1080 | 31.182 | 29.592 | 27.282 |
| screen1080 | 4.923 | 4.829 | 4.873 |

The partition bound at `82d7ade` preserved 24 ZeroLatency, 28 Live and 16 Recording hashes. It sums the minimum distortion of each quadrant independently and adds the minimum vector and partition signalling cost. A split tied with the incumbent cannot win.

## Integer search radius diagnostic

A prototype on `6a346ab` used the same ZeroLatency settings as moving skip. On complete 16×16 blocks below QP 46 outside quiet bands, skip the four-, two- and one-pixel diamond scales if the current SAD including vector cost is at most the search bit price times 160, 96 and 56 respectively. Recheck after each scale. Preserve the normal subpixel and mode tests. The integrated experiment on `3a39bf0` reproduced all 24 [verified candidate streams](radius.csv) in each of the [three pairs](radius_timing.csv).

The [summary](radius_summary.csv) shows six quality passes and a minimum of 104.210 fps. Only the eight screen points passed the relative speed check. Camera1080 SSIM BD-rate rose from +7.946% to +8.949%. Game1080 fell from −11.880% to −12.636%.

Separate 1080p runs at 8 Mbps used the same binary with only the thresholds toggled. The table shows retired instructions in billions from `/usr/bin/time -l`. The small reductions do not justify a new setting. The public search policy remains unchanged.

| Clip | Off | On | On | Off |
|---|---:|---:|---:|---:|
| camera1080 | 37.750 | 37.149 | 37.229 | 37.697 |
| game1080 | 26.824 | 26.697 | 26.697 | 26.682 |
| screen1080 | 4.807 | 4.657 | 4.709 | 4.686 |

## Sparse 8×8 search on NEON

Compare `cee94fb` against the accelerated local search with the moving skip settings, using 1080p at 8 Mbps. Both search the same even rows and columns at steps of four, two and one whole pixel. The accelerated path requires all three scales to fit the motion limit and the entire reference macroblock to stay in bounds. Edges use the scalar search.

Each pair shows the mean from two processes per build in old/new/new/old order, in billions from `/usr/bin/time -l`. These are CPU work diagnostics.

| Input | Instructions | Cycles |
|---|---:|---:|
| camera1080 | 37.624 → 35.891 | 8.669 → 7.857 |
| game1080 | 26.703 → 26.461 | 6.194 → 5.915 |
| screen1080 | 4.733 → 4.561 | 1.277 → 1.159 |

The accelerated encoder reproduced all 24 [ZeroLatency](moving_skip.csv), 28 [Live](../development/live_run.csv) and 16 [Recording](../development/anchor_path.csv) stream hashes. The cross-target check compiles the scalar fallback on x86-64 macOS.

## ZeroLatency after partition and deblocking changes

Build `83a05b6` with the moving skip settings. The [24-point report](deblock_summary.csv) reuses [the decoded quality curves](moving_skip.csv). The [AB, BA, AB runs](deblock_timing.csv) reproduced every candidate hash. All 24 process medians exceeded 60 fps, with a minimum of 120.968 fps. Nine points reached 95% of OpenH264, up from eight. The added point was camera1080 at 2 Mbps. The changes also reproduced 92 Live and Recording hashes on the fixed clips and the development subsets in the buffered comparison.

Game720 at 2 Mbps ran at 252.378, 281.750 and 461.877 fps. The first two trials had p95 latencies above 10 ms. A [separate repeat of the game720 ladder](deblock_game720_timing.csv) gave 414.552, 410.846 and 454.362 fps at that point with matching hashes. The cause of the latency variation is unresolved. Both runs missed the relative speed target. The report keeps the original measurements.

## ZeroLatency slice balancing

> **Archived experiment.** The engineering branch retired dynamic slice boundaries. Use `72034ce` for the second run below.

Keep the moving skip settings and add `WMEDIA_BENCH_SLICE_BALANCE=60,8,1,7,15,4,3`. All inputs still use four workers, four slices, immediate output and the same OpenH264 control. Each GOP's first committed P picture supplies the row costs. The estimated peak has to fall by more than 8% to move a boundary. No measured timing feeds back into the bitstream.

The [six curves](balance.csv) were collected with the prototype and verified against FFmpeg. Build `1a71702` reproduced all 24 hashes. All 72 candidate streams in the [first timing run](balance_timing.csv) and all 72 in the [second run](staged_timing.csv) at `72034ce` matched those hashes. The second build releases old references as it copies their rows. RSS is the largest of the four point medians in MiB. Speed counts require both 60 fps and 95% of OpenH264.

| Input | PSNR % | SSIM % | VMAF % | Speed, first | Speed, second | RSS, first | RSS, second |
|---|---:|---:|---:|---:|---:|---:|---:|
| camera1080 | 4.471 | 7.732 | -0.892 | 1/4 | 0/4 | 28.25 | 17.719 |
| camera720 | 2.476 | 1.539 | 0.337 | 0/4 | 0/4 | 16.156 | 10.734 |
| game1080 | 0.099 | -4.544 | -2.805 | 1/4 | 0/4 | 28.797 | 20.188 |
| game720 | -34.065 | -37.985 | -31.416 | 1/4 | 0/4 | 16.266 | 12.203 |
| screen1080 | -35.309 | -34.662 | -33.925 | 4/4 | 4/4 | 26.312 | 19.141 |
| screen720 | -31.318 | -31.106 | -28.695 | 4/4 | 4/4 | 16.281 | 11.359 |

All six quality curves passed, although the game1080 SSIM margin narrowed. The [first run](balance_summary.csv) passed 11 speed points and the [second](staged_summary.csv) passed eight. The lowest process medians were 107.210 and 110.186 fps. The three additional relative passes in the first run did not repeat. Reference throughput also varied between runs. Only the two screen inputs cleared every gate in both runs.

## Early residual screening diagnostic

A local ZeroLatency prototype on `72034ce` used the moving skip settings without slice balancing. Before motion search it tested whether the inferred skip prediction would leave any coded luma after quantization and the normal 4×4 residual discard test. One variant also required zero coded chroma coefficients. At camera1080 and 4 Mbps, applying that variant to stationary and moving vectors reduced PSNR by 1.383 dB at 0.996 times the control bitrate. Restricting it to moving vectors reduced PSNR by 0.180 dB at 1.003 times the control bitrate. An empty residual at the inferred vector does not rule out a better motion match. These are single-point reconstruction diagnostics. The prototype was discarded.

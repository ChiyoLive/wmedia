# Time-based GOPs against rusty_h264 0.17.4 on Apple M1

[Product results](gop.md) · [Per-clip data](rusty-gop.csv) · [Protocol](protocol.md#compare-all-three-tracks-to-rusty_h264) · [Fixed 60-frame archive](rusty-tracks.md)

All **1,518** external controls across Fast, Balanced and Quality decoded successfully. Each preset covers 168 ZeroLatency, 170 Live and 168 Recording points. Both sides used the same two- or four-second limit at each input rate. The original 35 windows and seven additional continuous windows share some works and are reported separately. All inputs came from regression and development.

The CLI configuration (4×4) uses fewer bits than the Quality preset on all three measured Recording curves for 28 of the original 35 clips and five of the seven continuous clips. It still misses the SSIM limit against x264 medium on all seven continuous windows. The product controls remain OpenH264 and x264.

## Quality

Each metric shows the median wmedia BD-rate in percent at equal quality over the common range. Negative values favor wmedia. Parentheses give the count of defined curves for that metric. The wins column counts clips with negative BD-rate on all three metrics among the clips with three defined curves. Both wmedia schedules use the same verified external streams. We kept all points, including those above the one-second budget. The CSV records duplicate outputs, non-increasing curves and missing overlap.

### CLI configuration, four workers and four slices

| Windows | Mode | Preset | Wins among valid | PSNR | SSIM dB | VMAF |
|---|---|---|---:|---:|---:|---:|
| Original | ZeroLatency | Fast | 25/26 | -27.22 (26) | -22.43 (26) | -18.03 (26) |
| Original | ZeroLatency | Balanced | 19/26 | -11.66 (27) | -6.63 (27) | -8.71 (26) |
| Original | ZeroLatency | Quality | 16/26 | -5.42 (27) | -2.34 (27) | -3.17 (26) |
| Original | Live | Fast | 29/29 | -47.47 (30) | -50.79 (30) | -35.81 (29) |
| Original | Live | Balanced | 26/27 | -30.05 (31) | -31.05 (31) | -24.37 (27) |
| Original | Live | Quality | 28/29 | -25.86 (31) | -28.54 (31) | -24.03 (29) |
| Original | Recording | Fast | 34/34 | -36.82 (34) | -40.83 (34) | -34.55 (34) |
| Original | Recording | Balanced | 30/35 | -16.13 (35) | -18.15 (35) | -19.95 (35) |
| Original | Recording | Quality | 28/35 | -9.93 (35) | -12.99 (35) | -13.90 (35) |
| Continuous | ZeroLatency | Fast | 5/5 | -28.96 (5) | -25.64 (5) | -24.06 (5) |
| Continuous | ZeroLatency | Balanced | 3/5 | -5.51 (5) | -2.68 (5) | -2.40 (5) |
| Continuous | ZeroLatency | Quality | 2/5 | -5.42 (5) | -2.95 (5) | +0.56 (5) |
| Continuous | Live | Fast | 5/5 | -34.71 (6) | -39.19 (5) | -27.03 (6) |
| Continuous | Live | Balanced | 4/5 | -18.40 (5) | -24.45 (5) | -23.81 (5) |
| Continuous | Live | Quality | 4/5 | -10.89 (6) | -18.29 (5) | -21.08 (5) |
| Continuous | Recording | Fast | 7/7 | -36.76 (7) | -41.10 (7) | -36.14 (7) |
| Continuous | Recording | Balanced | 5/7 | -11.33 (7) | -18.84 (7) | -18.81 (7) |
| Continuous | Recording | Quality | 5/7 | -6.79 (7) | -14.88 (7) | -16.95 (7) |

### Machine configuration, eight workers and eight slices

| Windows | Mode | Preset | Wins among valid | PSNR | SSIM dB | VMAF |
|---|---|---|---:|---:|---:|---:|
| Original | ZeroLatency | Fast | 25/26 | -24.63 (26) | -19.05 (26) | -14.29 (26) |
| Original | ZeroLatency | Balanced | 16/26 | -9.60 (27) | -3.43 (27) | -6.01 (26) |
| Original | ZeroLatency | Quality | 10/26 | -2.69 (27) | +1.75 (27) | -0.20 (26) |
| Original | Live | Fast | 29/29 | -44.85 (30) | -48.45 (30) | -35.16 (29) |
| Original | Live | Balanced | 26/27 | -28.30 (31) | -29.62 (31) | -22.69 (27) |
| Original | Live | Quality | 28/29 | -23.84 (31) | -26.55 (31) | -20.89 (29) |
| Original | Recording | Fast | 34/34 | -35.36 (34) | -37.43 (34) | -31.53 (34) |
| Original | Recording | Balanced | 26/35 | -12.23 (35) | -16.19 (35) | -17.00 (35) |
| Original | Recording | Quality | 23/35 | -5.89 (35) | -10.54 (35) | -11.93 (35) |
| Continuous | ZeroLatency | Fast | 5/5 | -27.97 (5) | -24.36 (5) | -23.43 (5) |
| Continuous | ZeroLatency | Balanced | 3/5 | -4.76 (5) | -1.58 (5) | -1.68 (5) |
| Continuous | ZeroLatency | Quality | 1/5 | -3.49 (5) | +0.68 (5) | +2.31 (5) |
| Continuous | Live | Fast | 5/5 | -31.57 (6) | -37.29 (5) | -25.10 (6) |
| Continuous | Live | Balanced | 4/5 | -17.90 (5) | -22.20 (5) | -23.56 (5) |
| Continuous | Live | Quality | 4/5 | -9.05 (6) | -15.88 (5) | -18.72 (5) |
| Continuous | Recording | Fast | 7/7 | -34.75 (7) | -39.54 (7) | -35.23 (7) |
| Continuous | Recording | Balanced | 5/7 | -6.27 (7) | -10.88 (7) | -15.73 (7) |
| Continuous | Recording | Quality | 5/7 | -3.27 (7) | -9.09 (7) | -13.81 (7) |

## Buffering and rate control

For both streaming modes rusty_h264 returns a single access unit per input. It uses one slice and no B pictures, future frames or MB-tree queue. Live in wmedia uses ten future frames and permits B pictures. The table counts points where the rusty_h264 stream would exceed the one-second buffer budget used by wmedia, computed from packet sizes and frame rate in decode order. The last two columns give the highest debt on any point, in megabits. This is a diagnostic for these settings.

| Windows | Preset | ZeroLatency over | Live over | ZeroLatency peak | Live peak |
|---|---|---:|---:|---:|---:|
| Original | Fast | 21/140 | 17/141 | 17.94 | 14.08 |
| Original | Balanced | 21/140 | 15/141 | 14.51 | 11.65 |
| Original | Quality | 20/140 | 15/141 | 14.81 | 11.58 |
| Continuous | Fast | 4/28 | 2/29 | 32.03 | 16.75 |
| Continuous | Balanced | 4/28 | 2/29 | 33.39 | 18.36 |
| Continuous | Quality | 3/28 | 2/29 | 28.68 | 14.78 |

Recording uses the whole input with adaptive B pictures and a constant QP, with an eight-worker allowance. wmedia uses CRF and a bounded 40-frame lookahead. Both sides use 22, 27, 32 and 37. Each rusty_h264 preset emits 11,032 B pictures among the 24,480 original Recording pictures and 7,600 among 20,800 continuous Recording pictures. The reordered path processes a clip sequentially. The P-only path can use multiple GOP workers. Compare actual Annex B rates at equal quality. A matching numeric setting can yield different operating points.

## Throughput at the preselected point

One preselected point per window, track and preset gives 378 accepted groups of six encodes. During this first sweep, the load guard rejected 27 additional attempts. Use 4 Mbps through 720p, 8 Mbps above 720p, and CRF or QP 27 for Recording. Both streams in each group must match their decoded quality hashes. Divide the median wmedia process fps by the median rusty_h264 process fps at the same point. The last three columns show the minimum and median of these ratios, then the number of points with a ratio above one. The two fps columns are separate medians across windows. Only the 8×8 schedule was timed in this diagnostic. The next table includes every point in the quality comparison.

| Windows | Mode | Preset | wmedia fps | rusty_h264 fps | Min ratio | Median ratio | Faster |
|---|---|---|---:|---:|---:|---:|---:|
| Original | ZeroLatency | Fast | 493.05 | 47.06 | 4.78× | 8.63× | 35/35 |
| Original | ZeroLatency | Balanced | 488.89 | 36.61 | 6.86× | 11.42× | 35/35 |
| Original | ZeroLatency | Quality | 488.74 | 30.86 | 7.85× | 20.09× | 35/35 |
| Original | Live | Fast | 263.59 | 32.85 | 4.39× | 7.46× | 35/35 |
| Original | Live | Balanced | 262.65 | 19.32 | 9.20× | 13.56× | 35/35 |
| Original | Live | Quality | 262.91 | 14.78 | 12.48× | 23.25× | 35/35 |
| Original | Recording | Fast | 188.28 | 50.61 | 2.03× | 3.85× | 35/35 |
| Original | Recording | Balanced | 189.18 | 25.61 | 2.61× | 7.42× | 35/35 |
| Original | Recording | Quality | 190.04 | 9.17 | 3.02× | 22.54× | 35/35 |
| Continuous | ZeroLatency | Fast | 551.18 | 46.57 | 6.50× | 11.87× | 7/7 |
| Continuous | ZeroLatency | Balanced | 553.77 | 34.51 | 8.97× | 16.25× | 7/7 |
| Continuous | ZeroLatency | Quality | 551.24 | 31.38 | 11.07× | 22.09× | 7/7 |
| Continuous | Live | Fast | 261.99 | 32.07 | 6.07× | 8.17× | 7/7 |
| Continuous | Live | Balanced | 266.73 | 18.22 | 9.62× | 14.64× | 7/7 |
| Continuous | Live | Quality | 265.20 | 14.97 | 14.47× | 18.81× | 7/7 |
| Continuous | Recording | Fast | 217.90 | 82.36 | 1.48× | 3.22× | 7/7 |
| Continuous | Recording | Balanced | 217.66 | 49.81 | 2.10× | 4.54× | 7/7 |
| Continuous | Recording | Quality | 218.53 | 32.28 | 2.13× | 7.77× | 7/7 |

## Throughput across all points

Each of the 1,518 points has three alternating pairs. This gives 9,108 accepted process measurements, including all 378 groups from the first sweep. The macOS [load guard](../tracks_protocol.md#timing-isolation) rejected 111 other groups across both stages. Separately, 29 preflight checks reached the two-minute timeout and restarted before any processes were timed. Every accepted wmedia and rusty_h264 stream matches the corresponding decoded quality hash. Each point has one vote, independent of picture count.

| Windows | Mode | Preset | Points | Median ratio | Lowest ratio | wmedia faster |
|---|---|---|---:|---:|---:|---:|
| Original | ZeroLatency | Fast | 140 | 9.33× | 4.47× | 140 |
| Original | ZeroLatency | Balanced | 140 | 11.63× | 6.86× | 140 |
| Original | ZeroLatency | Quality | 140 | 19.71× | 7.85× | 140 |
| Original | Live | Fast | 141 | 7.45× | 4.38× | 141 |
| Original | Live | Balanced | 141 | 13.24× | 6.66× | 141 |
| Original | Live | Quality | 141 | 22.18× | 8.98× | 141 |
| Original | Recording | Fast | 140 | 3.85× | 2.03× | 140 |
| Original | Recording | Balanced | 140 | 7.25× | 2.61× | 140 |
| Original | Recording | Quality | 140 | 19.96× | 3.02× | 140 |
| Continuous | ZeroLatency | Fast | 28 | 12.25× | 6.50× | 28 |
| Continuous | ZeroLatency | Balanced | 28 | 15.37× | 8.79× | 28 |
| Continuous | ZeroLatency | Quality | 28 | 22.03× | 10.90× | 28 |
| Continuous | Live | Fast | 29 | 8.76× | 5.45× | 29 |
| Continuous | Live | Balanced | 29 | 14.14× | 7.08× | 29 |
| Continuous | Live | Quality | 29 | 20.40× | 9.53× | 29 |
| Continuous | Recording | Fast | 28 | 3.37× | 1.48× | 28 |
| Continuous | Recording | Balanced | 28 | 5.19× | 2.10× | 28 |
| Continuous | Recording | Quality | 28 | 9.13× | 2.13× | 28 |

The 8×8 wmedia configuration is faster at all 1,518 paired points. The lowest throughput ratio is 1.48× for Recording on `mini-metro-long` against Fast at CRF/QP 27. These process measurements include differences in buffering, output rates, B-picture decisions and parallelism. Median CPU use was about 4.3–4.5 cores for wmedia and one core for rusty_h264. For equal-quality costs, use the BD-rate tables above.

### CPU use and memory

Across both sets, take the median of per-point CPU use and the highest per-point process memory median. Each process contributes its own CPU seconds divided by elapsed seconds. The worker count limits capacity. The encoder may use fewer cores.

| Mode | Preset | wmedia cores | rusty_h264 cores | Peak wmedia MiB | Peak rusty_h264 MiB |
|---|---|---:|---:|---:|---:|
| ZeroLatency | Fast | 4.32 | 1.00 | 39.4 | 29.9 |
| ZeroLatency | Balanced | 4.30 | 1.00 | 39.3 | 43.4 |
| ZeroLatency | Quality | 4.30 | 1.00 | 39.3 | 44.3 |
| Live | Fast | 4.47 | 1.00 | 98.8 | 53.1 |
| Live | Balanced | 4.47 | 1.00 | 99.0 | 104.5 |
| Live | Quality | 4.46 | 1.00 | 98.8 | 106.2 |
| Recording | Fast | 4.49 | 1.00 | 191.3 | 3041.3 |
| Recording | Balanced | 4.48 | 1.00 | 191.3 | 3042.8 |
| Recording | Quality | 4.49 | 1.00 | 191.3 | 3013.8 |

## Reproduction

Build [the adapter](../../tools/rusty_control.rs) at wmedia revision `5cab7d6` with the pinned [rusty_h264 checkout](https://github.com/Remade-With-Rust/rusty_h264/tree/bc2f54e0f22ec516864c21c0177a8d426b225a89) outside this workspace. Its local SHA-256 was `37598df277a69f6141dfcb737bea8212acbcf88595b994dcb7df9fe8b323f2e2`. Use the [same controls and machine](gop.md#scope-and-reproduction) as the primary study. For each of the three manifests and each mode, supply the verified machine table to [rusty_tracks.py](../../tools/rusty_tracks.py) and run each preset with `--time screen`, then `--time all` in the same directory on an idle machine. Use the same control rows with the four-worker quality tables to recompute BD-rates for the CLI schedule. The `cli_` columns hold those results. The remaining quality and throughput columns use the machine configuration.

The CSV has one row per window, mode and preset. `timing_point` is the preselected ABR target in bits per second or the paired CRF and QP. Its actual bitrates, process fps and ratio are reported together. `timed` counts all measured points for that row. The last three fields give the minimum, median and maximum of `100 × wmedia fps / rusty_h264 fps` across those points. Tables display ratios as multiples.

# mac-dev3 and rusty_h264 0.17.4 on Apple M1

This report uses a fixed 60-frame GOP. The [time-based comparison](rusty-gop.md) applies the [current protocol](../tracks_protocol.md#keyframe-intervals) to the same 35 clips and seven continuous windows.

[Comparison protocol](protocol.md#compare-all-three-tracks-to-rusty_h264) · [Per-clip results](rusty-comparison.csv) · [Product controls](machine.md)

The comparison covers the same 31 regression and development inputs and four motion inputs as the product controls. Each of Fast, Balanced and Quality ran all 421 points across three modes. All 1,263 controls decoded. Each stream passed independent checks for slice count, profile, entropy coding, picture count, IDR cadence and packet lengths. No validation or final test inputs were used.

The external arm64 adapter used [revision bc2f54e](https://github.com/Remade-With-Rust/rusty_h264/tree/bc2f54e0f22ec516864c21c0177a8d426b225a89) with executable SHA-256 `90944984c30b2f7a2590ee9026a08e71eb8f3cd1762b9fcfbbfcf63b13d2f4e6`. The build used the upstream release profile with optimization level 3, fat LTO and one code generation unit. The Cargo fingerprint for the encoder includes `asm`, `global-alloc` and `std`. It stays outside the workspace dependencies. The [adapter source](../../tools/rusty_control.rs) and the [comparison driver](../../tools/rusty_tracks.py) pin the mode-specific settings and reject a changed stream during timing.

For the current CLI configuration, Recording uses fewer bits on all three quality metrics on 28 of 35 clips against Quality, 32 against Balanced and 35 against Fast. Against Quality the median VMAF BD-rate is −13.64%. Live has a different buffering model and ZeroLatency has fewer usable curves. Keep the [OpenH264 and x264 comparisons](machine.md) as the acceptance tests.

## How to read the comparisons

* ZeroLatency and Live use the same target rates on both encoders. The rusty_h264 streaming API here emits an access unit immediately with one slice, no B pictures and no MB-tree queue. Live on wmedia has ten frames of lookahead and can emit B pictures. The separate whole-input ABR path in rusty_h264 can use MB-tree. It has different buffering requirements.
* Recording compares wmedia CRF with rusty_h264 batch QP at 22, 27, 32 and 37. The batch consumes every input picture up front. It allows up to three consecutive B pictures and a default propagation window measured in anchors. It produced 10,876 B pictures out of 24,480 across the full ladder for each preset. The worker allowance was eight. The B-picture path processes the reordered pictures sequentially. A P-only batch can parallelize GOPs.
* The two wmedia schedules share the same verified control output. Recompute each pair of curves independently over the common range for each metric. Negative BD-rate means fewer bits for wmedia at equal measured quality. A given CRF and QP can produce very different rates.
* Each metric cell reports the median and the number of usable clip comparisons out of 35. The first fraction counts clips where wmedia uses fewer bits on all three metrics, among clips with all three defined. Missing values remain visible in the CSV. They occur with repeated streams, a non-increasing quality curve or no usable overlap. No operating points were removed to make curves monotonic.

## Compression efficiency

### CLI configuration, four workers and four slices

| Track | Preset | Lower on all three / valid | PSNR | SSIM dB | VMAF |
|---|---|---:|---:|---:|---:|
| ZeroLatency | Fast | 27/28 | −29.19% (29) | −27.76% (29) | −20.18% (28) |
| ZeroLatency | Balanced | 21/26 | −14.45% (28) | −9.64% (27) | −10.70% (26) |
| ZeroLatency | Quality | 17/26 | −9.02% (28) | −6.15% (28) | −5.08% (26) |
| Live | Fast | 27/27 | −48.76% (31) | −55.05% (31) | −36.98% (27) |
| Live | Balanced | 27/27 | −29.94% (31) | −32.50% (31) | −25.53% (27) |
| Live | Quality | 28/28 | −24.53% (31) | −29.39% (31) | −23.19% (28) |
| Recording | Fast | 35/35 | −32.39% (35) | −34.35% (35) | −31.44% (35) |
| Recording | Balanced | 32/35 | −12.76% (35) | −15.83% (35) | −17.43% (35) |
| Recording | Quality | 28/35 | −8.65% (35) | −12.43% (35) | −13.64% (35) |

### Machine configuration, eight workers and eight slices

| Track | Preset | Lower on all three / valid | PSNR | SSIM dB | VMAF |
|---|---|---:|---:|---:|---:|
| ZeroLatency | Fast | 27/28 | −27.07% (29) | −26.18% (29) | −17.26% (28) |
| ZeroLatency | Balanced | 18/26 | −11.24% (28) | −4.26% (27) | −8.15% (26) |
| ZeroLatency | Quality | 13/26 | −4.73% (28) | −0.97% (27) | −3.31% (26) |
| Live | Fast | 27/27 | −45.46% (31) | −53.07% (31) | −34.86% (27) |
| Live | Balanced | 27/27 | −28.46% (31) | −31.27% (31) | −23.86% (27) |
| Live | Quality | 28/28 | −22.08% (31) | −28.11% (31) | −19.66% (28) |
| Recording | Fast | 35/35 | −30.00% (35) | −31.55% (35) | −29.25% (35) |
| Recording | Balanced | 26/35 | −10.06% (35) | −13.16% (35) | −14.07% (35) |
| Recording | Quality | 23/35 | −4.78% (35) | −9.87% (35) | −10.62% (35) |

### Rate control and repeated streams

| Track | Preset | ABR points | Points over one-second credit | Clips with duplicate streams |
|---|---|---:|---:|---:|
| ZeroLatency | Fast | 140 | 23 | 3 |
| ZeroLatency | Balanced | 140 | 23 | 2 |
| ZeroLatency | Quality | 140 | 22 | 2 |
| Live | Fast | 141 | 18 | 3 |
| Live | Balanced | 141 | 18 | 3 |
| Live | Quality | 141 | 17 | 3 |

Across the 843 ABR encodes, 121 streams exceeded wmedia's one-second credit rule at least once. This measures the fit to our streaming budget. It is an external diagnostic for rusty_h264. All rates, including those with a credit deficit, stay in the comparisons.

On Crowd Run, Live Quality produced exactly the same stream at target rates of 2 and 4 Mbps. Its actual rate was 7.621 Mbps. Both encodes exceeded the available credit on their first packet. A comparison of image quality at those nominal targets would give the higher-rate output an advantage. The missing curve is explicit in the per-clip results.

## Paired speed

Compare the eight-worker, eight-slice wmedia schedule with the same external binary used to measure quality. Each timing group contains three pairs of separate processes in alternating order. The hashes on both sides must match the independently decoded streams. All timings include input, initialization, priming, drain and writing Annex B.

The first table covers one point per clip. The streaming point is the third ABR target for the clip. Recording pairs CRF 27 with QP 27. Each fps column is a median across 35 clips. The ratio is the median of the per-clip ratios. For each process, divide CPU time by elapsed time to estimate occupied cores. Differences in parallelism and tools affect both throughput and output. Read these ratios as comparisons of the named workloads. They do not establish throughput at matched quality.

| Track | Preset | wmedia fps | rusty fps | Median ratio | wmedia cores | rusty cores |
|---|---|---:|---:|---:|---:|---:|
| ZeroLatency | Fast | 491.14 | 47.08 | 8.41× | 4.45 | 1.00 |
| ZeroLatency | Balanced | 495.19 | 36.48 | 11.42× | 4.46 | 1.00 |
| ZeroLatency | Quality | 492.22 | 31.05 | 20.24× | 4.46 | 1.00 |
| Live | Fast | 263.48 | 33.21 | 7.54× | 4.50 | 1.00 |
| Live | Balanced | 262.87 | 18.86 | 13.73× | 4.51 | 1.00 |
| Live | Quality | 262.01 | 13.98 | 23.76× | 4.49 | 1.00 |
| Recording | Fast | 187.52 | 48.42 | 3.83× | 4.59 | 1.00 |
| Recording | Balanced | 187.25 | 26.34 | 7.63× | 4.60 | 1.00 |
| Recording | Quality | 186.26 | 8.61 | 21.57× | 4.60 | 1.00 |

The next table uses all 1,263 verified operating points. All 315 measurements from the first table were retained unchanged. The [load checks](../tracks_protocol.md#timing-isolation) rejected 176 additional groups before inspecting speeds. The 7,578 accepted process measurements show higher median throughput for the 8×8 wmedia candidate at every point. Each point has the same weight regardless of duration.

| Track | Preset | Timed points | Median ratio | Weakest ratio | wmedia faster |
|---|---|---:|---:|---:|---:|
| ZeroLatency | Fast | 140 | 9.37× | 4.38× | 140 |
| ZeroLatency | Balanced | 140 | 11.52× | 6.84× | 140 |
| ZeroLatency | Quality | 140 | 19.87× | 7.86× | 140 |
| Live | Fast | 141 | 7.37× | 4.35× | 141 |
| Live | Balanced | 141 | 13.64× | 6.60× | 141 |
| Live | Quality | 141 | 21.90× | 9.06× | 141 |
| Recording | Fast | 140 | 3.80× | 1.77× | 140 |
| Recording | Balanced | 140 | 7.02× | 2.35× | 140 |
| Recording | Quality | 140 | 19.93× | 2.36× | 140 |

### Actual parallelism

The eight-worker allowance did not translate to eight busy cores. Across the 843 streaming measurements, rusty_h264 used a median of 1.00 core. Of its 420 Recording points, 360 had B pictures and used a median of 1.00 core. The other 60 had no B pictures and used a median of 1.73 cores. These groups also differ in content and coding cost. Their speed differences cannot be attributed to threading alone.

The smallest speed ratio occurred on omuomu in Recording Fast at CRF/QP 27. The external batch produced no B pictures. It used 1.85 cores and reached 495.64 fps. The 8×8 wmedia candidate used 3.47 cores and reached 877.78 fps.

On the 600-frame Shaka Apex clip, Recording Quality ran at 2.02 fps at QP 27 with 12.02 Mbps output. The 8×8 candidate ran at 127.21 fps at CRF 27 with 11.81 Mbps output. Median CPU use was 1.00 and 4.97 cores, respectively. The median peak resident sets were 1,921 MiB for the whole-clip batch and 155 MiB for wmedia. This illustrates the different input and threading models. The full quality curve supplies the comparison at matched quality.

### Sensitivity to actual bitrate

At 242 of the 843 streaming points, wmedia’s actual rate was within 10% of the measured rusty_h264 rate and both streams stayed within the one-second credit. The table shows how the speed ratios change on this subset. The content mix changes and quality can still differ. All other points stay in the full comparison.

| Track | Preset | Similar rate and within budget | Median speed ratio | Minimum speed ratio |
|---|---|---:|---:|---:|
| ZeroLatency | Fast | 50/140 | 7.17× | 4.38× |
| ZeroLatency | Balanced | 50/140 | 9.51× | 6.84× |
| ZeroLatency | Quality | 53/140 | 17.04× | 7.86× |
| Live | Fast | 30/141 | 6.15× | 4.35× |
| Live | Balanced | 30/141 | 11.74× | 7.66× |
| Live | Quality | 29/141 | 23.99× | 11.11× |

## Reading the CSV

Each of the 315 rows covers one clip, mode and external preset. Quality fields without a prefix refer to 8×8. The `cli_` fields use 4×4. The `timing_point` field gives the bitrate target in bits per second or the paired CRF and QP value. The bitrate and fps fields and `relative_percent` describe that point. The `timed` field counts measured points for the row. The last three speed columns are the minimum, median and maximum of `100 × wmedia_fps / rusty_fps` across those points. Ratios in the tables above are expressed as multiples.

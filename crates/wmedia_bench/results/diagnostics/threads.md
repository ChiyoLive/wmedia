# Threading and reference audit on Apple M1

This report uses a fixed 60-frame GOP. Keep these results separate from the [time-based protocol](../tracks_protocol.md#keyframe-intervals).

[Current protocol](../tracks_protocol.md) · [Machine comparisons](machine.md)

The original 22 fps measurement on Crowd Run reflects a four-thread limit. Both x264 binaries ran natively with SIMD. On the current release, medium reached 41.67 fps with automatic threading on the same input. The CLI configuration of wmedia still has four workers and four slices. Merely expanding its worker pool had little effect in the [four-input study](#cross-checks-on-other-workloads).

## Reproducible controls

The M1 in this test has four performance cores and four efficiency cores, eight logical CPUs and 16 GiB of memory. This matches [Apple's CPU description](https://www.apple.com/newsroom/2020/11/apple-unleashes-m1/). The machine ran macOS 27.2.1. Thread counts below describe encoder scheduling. No worker was pinned to a core or core class.

| x264 executable | Runtime CPU capabilities | Binary SHA-256 |
|---|---|---|
| Installed r3108, 0.164.3108 31e19f9, clang 15 | ARMv8 NEON | `b34f4864b1f29f44a89317a88b44f0f62c094b217f1190194176149ce3539930` |
| [Homebrew stable r3222](https://formulae.brew.sh/formula/x264), 0.165.3222 b35605a, clang 21 | ARMv8 NEON DotProd | `e51e9e5977322bdd093b541f44f068cd1eb3c405bf2a2cb63849e92b921b3f16` |

Both files are native arm64 Mach-O executables. Both list only libSystem in `otool -L`. The second CLI came from the 2026-12-18 Homebrew metadata for `arm64_golden_gate` with bottle SHA-256 `e5a7b434d9bd236891bdf8ec5621ec092d358922f9b4a3417059b201fdfd870d`. Only the executable was extracted into a temporary directory. The system installation and the library dependency graph are unchanged. These are black-box CLI comparisons.

Read the settings from the encoded stream. In automatic mode the tested 1080p controls selected 12 frame threads with 4 lookahead workers in veryfast and 2 in medium. The preset's frame-analysis depth stayed at 10 and 40, respectively. Both retained MB-tree, a maximum of three B pictures and frame threading. Both used High, progressive I420, a GOP limit of 60 and default tune. Live uses ABR with max rate equal to the requested rate and one second of VBV. Recording uses CRF without a VBV. A change of release can change more than SIMD dispatch. The release comparison does not isolate any one instruction.

OpenH264 2.7.0 reported four threads and four slices with automatic threading. A diagnostic request for eight threads and eight slices returned four threads and eight slices at both 720p and 1080p. The explicit count check rejected both configurations. The [2.7.0 worker limit](https://github.com/cisco/openh264/blob/v2.7.0/codec/encoder/core/inc/wels_const.h#L69) explains the four-worker ceiling. The primary ZeroLatency control retains four fixed slices and requests automatic threading, with one picture returned immediately per input.

## Reproducing the original 22 fps

Each row is a separate set of three complete alternating pairs, reference then variant, variant then reference, reference then variant. Rates are medians in frames per second. Each process reads the raw input and writes Annex B. All six processes in a group must pass the [background load checks](../tracks_protocol.md#timing-isolation). The intervals include startup, priming, reordering and drain.

| r3108 input, 120 frames | Point | Four threads | Variant | Variant fps | Change |
|---|---|---:|---|---:|---:|
| Crowd Run, 1080p50 | medium CRF 22 | 22.44 | Auto | 39.86 | +77.59% |
| Same, independent repeat | medium CRF 22 | 22.45 | Auto | 40.20 | +79.09% |
| Same | medium CRF 22 | 22.25 | Eight | 35.98 | +61.73% |
| Same | medium CRF 22 | 22.44 | Four, SIMD disabled | 5.69 | −74.66% |
| camera1080, 1080p60 | medium CRF 22 | 34.50 | Auto | 58.14 | +68.53% |
| Crowd Run, 1080p50 | veryfast 16 Mbps | 95.19 | Auto | 141.00 | +48.12% |

The old four-thread run is reproducible. On the first Crowd Run pair the process averaged about 2.76 CPU seconds per wall second at four threads and 6.68 on auto. This is a measure of parallel work. It cannot attribute the work to specific cores. Absolute fps varies by input and machine. The four-thread comparison underestimates the speed of the available x264 control.

## What the four-worker setting meant for wmedia

The original benchmark set both the pool size and slice count to four. The [local CLI](../../../wmedia_cli/src/preset.rs) still creates up to four slices with one worker per slice. The local release build and the separately installed `wmedia` command have different executable hashes. Both produced exactly the same Annex B bytes as [mac-dev3](../../presets/mac-dev3.json) on all six spot checks. These covered all three modes on Crowd Run at 16 Mbps or CRF 22 and camera720 at 4 Mbps or CRF 22. The full [CLI parity check](machine.md) uses the release built from this workspace.

The [encoder](../../../wmedia_h264_enc/src/lib.rs) accepts an application-supplied Rayon pool. The native [slice implementation](../../../wmedia_h264_enc/src/slices.rs) supports 1 through 16 independent bands within the available macroblock rows. Without an injected pool it can use scoped workers. A single picture with four slices supplies only four slice tasks. Independent lookahead work can overlap on the pool. More workers and more slices represent two distinct changes. Slice boundaries can affect prediction, filtering, allocation and the coded stream.

## Automatic versus fixed threads on the same clip

Each entry below compares **two** settings using three alternating pairs on the 120-frame Crowd Run input. The reference configuration is the first column of figures. Rates are medians in fps and changes use unrounded results. All rows use the same load checks as above. The separate comparisons can give slightly different absolute measurements for the same setting.

| Point | Change | First | Second | Change in speed |
|---|---|---:|---:|---:|
| Recording, CRF 22 | r3108 auto → r3222 auto | 41.13 | 41.65 | +1.25% |
| Same, repeat | r3108 auto → r3222 auto | 40.69 | 41.48 | +1.93% |
| Recording, CRF 22 | r3222 four → auto | 22.88 | 41.67 | +82.07% |
| Recording, CRF 22 | r3222 eight → auto | 37.16 | 41.41 | +11.43% |
| Same, repeat | r3222 eight → auto | 37.20 | 41.47 | +11.47% |
| Live, 16 Mbps | r3108 auto → r3222 auto | 145.36 | 145.92 | +0.38% |
| Same, repeat | r3108 auto → r3222 auto | 144.93 | 145.63 | +0.48% |
| Live, 16 Mbps | r3222 four → auto | 97.82 | 146.60 | +49.86% |
| Live, 16 Mbps | r3222 eight → auto | 130.34 | 144.92 | +11.19% |
| Same, repeat | r3222 eight → auto | 131.06 | 145.17 | +10.76% |

The process CPU time divided by elapsed time rose from 2.75 cores at four threads to 6.90 on auto in the r3222 medium pair. The old speed is reproducible even with the newer binary when limited to four threads. Automatic scheduling is the stronger control in both presets here. These results establish the performance of the tested builds on this host. They cannot establish that no possible compiler build or thread count is faster.

### Worker and slice counts

Each cell is the throughput change from increasing **only** the specified dimension on the same Crowd Run point. The last column changes both. With slice count held fixed, every worker comparison reproduced the same verified output hashes. The control for ZeroLatency is exclusively OpenH264.

| Mode | 4 → 8 workers, 4 slices | 4 → 8 workers, 8 slices | 4 → 8 slices, 8 workers | 4×4 → 8×8 |
|---|---:|---:|---:|---:|
| ZeroLatency, 16 Mbps | −0.28% | +21.28% | +30.37% | +30.46% |
| Live, 16 Mbps | −0.64% | +20.49% | +27.81% | +26.72% |
| Recording, CRF 22 | +1.09% | +23.57% | +24.06% | +25.37% |

The 4×4 → 8×8 repeats gained 27.77% in Live and 24.89% in Recording. With only four slices, adding workers had little effect on this clip. More slices allow more concurrent work. The [quality comparison](machine.md) measures the cost of changing the encoded picture boundaries.

| Mode | 4×4 vs automatic control, fps | Relative speed | 4×4 vs 8×8, fps | Median CPU cores, 4×4 → 8×8 |
|---|---:|---:|---:|---:|
| ZeroLatency | 145.04 / 146.08 | 99.29% | 144.94 / 189.08 | 2.69 → 4.53 |
| Live | 82.93 / 145.57 | 56.97% | 83.46 / 105.76 | 2.86 → 4.67 |
| Recording | 56.09 / 41.33 | 135.70% | 56.06 / 70.28 | 3.07 → 4.99 |

The two pairs in each row ran independently. Use the [full ladder](machine.md) for the actual per-clip pass decision. The processor may run different threads on different cores during the same encode. A median of five CPU seconds per elapsed second leaves capacity on this eight-core processor, but the aggregate cannot tell how many performance cores were busy at once.

## Cross-checks on other workloads

The paired study covers four inputs. Crowd Run and camera1080 have 120 frames at 1080p50 and 1080p60 respectively. The game720 window has 120 frames at 720p60 and shaka-apex has 600 at 1080p60. The tables include the same Crowd Run groups as above. Each change uses its own pair of process medians. The last column in the second table compares the automatic control with our CLI configuration in fps. The core estimates come from the separate 4×4 to 8×8 comparison.

### x264 release and frame threading

| Mode | Input | Rate or CRF | r3108 → r3222 on auto | r3222 four → auto | r3222 eight → auto |
|---|---|---|---:|---:|---:|
| Recording | crowd-run | 22 | +1.25% | +82.07% | +11.43% |
| Live | crowd-run | 16 Mbps | +0.38% | +49.86% | +11.19% |
| Recording | camera1080 | 22 | +0.40% | +67.81% | +13.68% |
| Live | camera1080 | 8 Mbps | +2.10% | +52.00% | +12.03% |
| Recording | game720 | 27 | +2.98% | +31.66% | +10.42% |
| Live | game720 | 4 Mbps | +4.17% | +63.26% | +12.19% |
| Recording | shaka-apex | 27 | +1.29% | +24.03% | +3.50% |
| Live | shaka-apex | 8 Mbps | −0.01% | +1.73% | −1.20% |

On r3222, auto beat four frame threads in all eight cases. It beat eight frame threads in seven. The exception was shaka-apex Live, where auto was 1.20% slower. Keep one automatic policy across inputs. These comparisons do not identify a globally optimal number of threads.

### wmedia pool and slice count

| Mode | Input | Rate or CRF | 4×4 → 8×4 | 4×8 → 8×8 | 8×4 → 8×8 | 4×4 → 8×8 | CPU cores, 4×4 → 8×8 | Control / 4×4 fps |
|---|---|---|---:|---:|---:|---:|---:|---:|
| Recording | crowd-run | 22 | +1.09% | +23.57% | +24.06% | +25.37% | 3.07 → 4.99 | 41.33 / 56.09 |
| Live | crowd-run | 16 Mbps | −0.64% | +20.49% | +27.81% | +26.72% | 2.86 → 4.67 | 145.57 / 82.93 |
| ZeroLatency | crowd-run | 16 Mbps | −0.28% | +21.28% | +30.37% | +30.46% | 2.69 → 4.53 | 146.08 / 145.04 |
| Recording | camera1080 | 22 | +0.94% | +16.67% | +14.08% | +15.38% | 3.35 → 4.98 | 59.74 / 80.29 |
| Live | camera1080 | 8 Mbps | +2.10% | +19.78% | +19.45% | +19.70% | 3.06 → 4.85 | 139.46 / 127.25 |
| ZeroLatency | camera1080 | 8 Mbps | −1.93% | +14.81% | +18.37% | +15.47% | 3.17 → 4.91 | 191.90 / 238.78 |
| Recording | game720 | 27 | −1.05% | +13.22% | +23.72% | +22.06% | 2.59 → 4.24 | 231.03 / 294.97 |
| Live | game720 | 4 Mbps | +0.59% | +12.94% | +10.85% | +12.69% | 2.92 → 4.54 | 455.55 / 387.24 |
| ZeroLatency | game720 | 4 Mbps | −3.31% | +11.45% | +13.17% | +11.70% | 2.99 → 4.77 | 561.82 / 633.88 |
| Recording | shaka-apex | 27 | +1.02% | +17.36% | +15.63% | +16.23% | 3.27 → 5.00 | 61.82 / 109.66 |
| Live | shaka-apex | 8 Mbps | +0.43% | +16.77% | +18.29% | +18.42% | 3.13 → 4.91 | 86.91 / 131.24 |
| ZeroLatency | shaka-apex | 8 Mbps | −1.48% | +16.17% | +18.45% | +16.39% | 3.13 → 4.93 | 207.76 / 238.87 |

There were 84 first groups and six independent Crowd Run repeats. The load guard rejected 3 additional groups. Across the eight first x264 comparisons, the median change from r3108 to r3222 on auto was +1.27%. On r3222, four threads to auto gave +50.93% and eight to auto gave +11.31%.

Across the twelve wmedia cases, doubling the pool while retaining four slices changed throughput by a median of +0.08%. Doubling both dimensions gave +17.40%, with median process CPU use rising from 3.06 to 4.88 cores. Fixed-slice comparisons required identical output. Use the full [quality and timing results](machine.md) to assess the trade-off when changing the number of slices.

## Analysis depth and packet delay

The x264 stream settings report `rc_lookahead=10` for veryfast and `rc_lookahead=40` for medium. The [wmedia track configurations](../../presets/mac-dev3.json) enable temporal analysis on both. ZeroLatency is causal on both wmedia and OpenH264. A thread pool's size, the number of future frames analyzed and the number of pictures held before output describe different parts of encoding.

At each point measure the maximum number of later inputs submitted before the packet for a particular displayed picture emerges. Include picture reordering and final drain. The [CLI probe](../../tools/live_delay.py) also includes x264 input prefetch and the granularity of its debug events. Use the result for these process settings. It cannot isolate an internal library delay or predict wall time. The peak queue counts submitted pictures still waiting for a packet, including the current one.

| Probe | wmedia maximum age | x264 maximum age | wmedia peak pending | x264 peak pending |
|---|---:|---:|---:|---:|
| Live, 141 points on each schedule | 10–11 | 27–28 | 11 | 27 |
| Recording, 8×8 at CRF 27 on 35 clips | 40–41 | 57–58 | 41 | 57 |

Both Live schedules met the delay ceiling at all 141 points with at least 16 frames to spare. A second probe of the 16 motion points changed x264's observation by one frame on two points. The primary readings stand. The Recording probe used the same procedure with the medium command and matched all 35 control SHA-256 values. These differences in observed packet age do not extend the configured lookahead.

### How much future input reached wmedia's temporal maps

Replay the third Live rate and Recording CRF 27 on all 35 clips. For this diagnostic only, trace the last display timestamp in each [backward propagation pass](../../../wmedia_h264_enc/src/lookahead/tree.rs), the timestamps of the frames receiving cached maps and [which map is requested at encoding](../../../wmedia_h264_enc/src/lookahead.rs). Match the last prepared map for each reference picture by display time. Count an absent map as zero. Exclude B pictures and disposable P pictures. Verify the complete stream against the matching 8×8 release SHA-256. All 70 matched. Keep timing independent of this instrumented build.

| Track | Clips reaching full depth | Reference pictures | With a map | Using full depth | Median span over reference pictures |
|---|---:|---:|---:|---:|---:|
| Live | 35/35 | 4,422 | 4,309 | 792 | 8 frames |
| Recording | 35/35 | 4,777 | 4,667 | 154 | 29 frames |

Among reference pictures with an offset map, the medians were 9 frames in Live and 29 in Recording. The planner caches the first quarter of a window, up to three maps for Live and ten for Recording. Later references can use a cached map with fewer frames ahead. A cut, GOP boundary, reordered anchor or final drain can also shorten the usable window. The span is the farthest picture included in the propagation pass. It does not measure how much a particular block's QP changed. A black-box x264 run reveals configured depth and output timing only.

### Picture structure at the same points

The candidate permits one B picture between anchors. Both x264 presets allow up to three. Count x264 picture types from each verified quality log. Use stream-matched statistics for 4×4 and independent FFprobe frame types for 8×8.

| Track | wmedia 4×4 B pictures | wmedia 8×8 B pictures | x264 B pictures | Median clip B share, wmedia 8×8 / x264 |
|---|---:|---:|---:|---:|
| Live | 1,699 / 6,120 | 1,698 / 6,120 | 3,933 / 6,120 | 25.0% / 70.8% |
| Recording | 1,252 / 6,120 | 1,252 / 6,120 | 3,952 / 6,120 | 13.7% / 71.7% |

In Recording, 53 non-reference P pictures on EXVS and 38 on Pac-Man account for the remaining difference between the B count and the reference-picture count. The stream reference flags and display order were checked against the trace. In Live, wmedia used no B pictures at the sampled rate on 11 clips. Ten of those clips passed the quality gate on both schedules. A count alone is insufficient to attribute a rate loss to B-picture selection.

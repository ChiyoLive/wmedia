# Handwritten SIMD and fearless_simd 1.4.0

This experiment uses the DSP kernels at `7be16dc`. Run it from the repository root on Linux x86-64-v3 (AVX2 selected by the library) or little-endian Linux or macOS AArch64 with NEON. It rejects other instruction sets. Use the pinned Rust toolchain and Python 3.11 or newer.

```sh
# The archived driver patches the pre-migration DSP interfaces.
snapshot=$(mktemp -d)
git archive 7be16dc | tar -x -C "$snapshot"
mkdir -p "$snapshot/crates/wmedia_dsp/experiments"
cp -R crates/wmedia_dsp/experiments/simd "$snapshot/crates/wmedia_dsp/experiments/"
(cd "$snapshot" && python3 -u crates/wmedia_dsp/experiments/simd/run.py)
```

Each invocation creates a directory under `target/simd-comparison`. Keep its path from the first line. The driver copies the workspace into that directory and changes only the copy. It exposes the existing AVX2 and NEON functions to the experiment, connects the chosen kernels to the converter, DCT-IV plan and Opus sessions, and builds with the workspace release profile and locked package versions. Check the source substitutions when rebasing. No product feature enables this experiment.

To read the result again, pass the paths to `kernels.csv` and `sessions.csv` as arguments to the same command. Each line reports the median time in ns for portable Rust, handwritten SIMD and the library, followed by the median paired time change, its interquartile range and, for kernels, the paired change with a fixed instruction set. Inspect `load.csv` for retries. The [load guard](../../../wmedia_bench/tools/common/cpu_load.py) accepts a group based on CPU load alone. Raw trials and binaries stay outside Git.

## Recommendation

Keep the existing Opus library path. Evaluate DCT-IV on ARM as a separate candidate and keep the handwritten AVX2 post-rotation. UV performance depends on direction, row length and CPU. Require a full-frame comparison against the unmodified converter before changing its implementation.

## Method

- **Kernels.** One executable runs 20 rounds of four paths with balanced order. Each batch targets 5 ms after warmup. The same checked wrapper selects the path. Portable loops can auto-vectorize. The library uses a cached level for UV and DCT-IV and the original Opus entry point for pitch. The fourth path takes an already validated AVX2 or NEON token directly. All paths still pay for the experiment's outer selector.
- **UV.** Pack and split 32, 640, 960 or 961 pairs. The last case starts one byte into each buffer. Both SIMD implementations process 32 pairs on AVX2 or 16 on NEON with identical scalar tails. Checks include empty rows, mismatched lengths, independent offsets and guard bytes.
- **DCT-IV.** Rotate 64 or 512 complex values before and after the FFT. The handwritten control uses the production AVX2 functions or an [experimental NEON implementation](neon.rs). Production on ARM uses the portable code. Both SIMD paths pair opposite ends of the output. Checks include signed zeros, unaligned data and odd counts of AVX2 vectors.
- **Pitch.** The [intrinsics version](pitch.rs) reproduces the two overlapping accumulators, 32-lag groups and exact tail partition of [Opus](../../src/opus/portable/mod.rs). Both use separate multiplies and additions. We compare every output bit for 700 sample-count and lag-count combinations, including empty inputs. Timings cover all seven shapes of the existing Opus microbenchmark.
- **Sessions.** Three builds use the same driver. We compare complete frame buffers, length-prefixed packets and decoded AAC PCM byte for byte on each host. Then we run the six possible binary orders three times, single-threaded. Each process starts with a warm run per case. Each timed frame case averages 400 calls to a prepared converter with tightly packed planes. The chroma inputs reuse the first half of the luma allocation. This models warm reads with a smaller working set than a frame with disjoint planes. The audio input is two seconds of deterministic pulses with noise bursts at 48 kHz. Each trial averages four Opus encodes (mono voice 24 or stereo audio 128 kbit/s), three stereo AAC-LC encodes at 128 kbit/s or 15 decodes of those packets. Audio times include session creation, buffer handling and drain. The audio decoder runs on the corresponding encoder's exact output.

Use these comparisons for choosing an implementation. The proposed limits are 3% extra kernel time and 1% extra session time, with a repeat for marginal results. These probes use generated inputs and no external codec. The project's 90% reference checks, Windows and WebAssembly measurements remain separate.

## Implementation findings

In the first EPYC build, a local closure inside the DCT-IV post-rotation remained out of line. Disassembly showed calls into individual vector operations. Its 512-pair time was 2,148 ns, against 170 ns with intrinsics. Using an always-inlined helper brought the library time down to 205 ns. The direct AVX2 probe also needs the full x86-64-v3 feature list expected by the library. An incomplete list prevented inlining even in the pitch test. Both issues were corrected before collecting the tables below.

In the final EPYC binary, interleaving the reversed DCT-IV output used multiple 128-bit unpack instructions. The handwritten AVX2 version packs 256-bit vectors. Bypassing library dispatch still cost 21.5% on the long post-rotation. For 80×22 pitch correlation the difference largely disappeared when passing a token directly. The ARM DCT-IV pre-rotation generated loads and unzips in the library path and interleaved loads in the handwritten path. Apple M1 and Axion gave different relative timings for the same vector widths.

## Build observations

Each build below changed the selected implementation in the scratch workspace after building the kernel executable. Times include rebuilding dependent crates and thin LTO. Both session binaries use the same wrapper, existing dependency graph and toolchain. These single observations cannot isolate the cold build cost of adding the library to a new project.

| Host | Hand build (s) | Library build (s) | Hand bytes | Library bytes |
|---|---:|---:|---:|---:|
| EPYC | 10.139 | 10.027 | 1,338,144 | 1,332,504 |
| Axion | 9.226 | 9.205 | 1,290,368 | 1,290,328 |
| M1 | 10.503 | 10.374 | 1,178,528 | 1,178,496 |

## Timings on 2026-12-28

Linux AMD EPYC 7B13 and Google Axion (Neoverse V2) passed first, then macOS Apple M1. Rust 1.100.1, release with thin LTO and one codegen unit. Each host matched 9,835,644 bytes across session builds. The tables use the load-checked trials only. A positive percentage means the library took longer. Compute each change as `100 × (library time / handwritten time − 1)` within a round, then take the median. Rounded column medians can give a different percentage.

### Kernel time in ns

Each cell gives portable / handwritten / library and the paired change. Row numbers count UV pairs or complex DCT-IV pairs. Pitch shapes are samples × lags.

| Case | EPYC | Axion | M1 |
|---|---:|---:|---:|
| pack32 | 6.6 / 7.2 / 8.5 (+17.8%) | 3.6 / 3.7 / 3.7 (-0.1%) | 3.2 / 3.6 / 3.5 (-0.2%) |
| split32 | 43.9 / 7.5 / 8.4 (+11.5%) | 4.2 / 4.1 / 4.1 (-0.2%) | 3.2 / 2.9 / 3.6 (+24.8%) |
| pack640 | 32.1 / 17.9 / 19.6 (+9.5%) | 20.2 / 21.9 / 21.9 (+0.2%) | 21.4 / 23.3 / 18.6 (-19.8%) |
| split640 | 824.8 / 25.3 / 20.1 (-20.5%) | 20.2 / 28.1 / 28.1 (+0.0%) | 21.3 / 18.9 / 20.7 (+9.4%) |
| pack960 | 46.4 / 23.9 / 25.4 (+6.3%) | 27.0 / 29.7 / 29.9 (+0.5%) | 31.3 / 33.9 / 26.6 (-21.2%) |
| split960 | 1232.4 / 35.6 / 27.9 (-21.8%) | 27.0 / 41.5 / 41.5 (+0.0%) | 31.1 / 27.2 / 29.9 (+10.7%) |
| pack961 | 55.2 / 26.9 / 29.4 (+9.5%) | 41.4 / 39.9 / 40.0 (+0.3%) | 38.4 / 38.8 / 38.0 (-2.7%) |
| split961 | 1231.8 / 75.7 / 69.9 (-7.7%) | 44.9 / 52.3 / 52.3 (+0.0%) | 44.3 / 46.7 / 44.0 (-6.9%) |
| pre64 | 63.2 / 22.4 / 26.0 (+16.0%) | 45.9 / 30.0 / 26.6 (-11.3%) | 38.0 / 34.7 / 25.1 (-28.1%) |
| post64 | 93.1 / 29.5 / 32.9 (+11.3%) | 65.0 / 28.4 / 28.8 (+1.4%) | 64.2 / 27.5 / 24.4 (-10.7%) |
| pre512 | 434.1 / 147.0 / 150.6 (+2.4%) | 308.4 / 225.4 / 196.5 (-12.8%) | 253.3 / 254.6 / 172.0 (-32.5%) |
| post512 | 677.8 / 165.1 / 205.3 (+24.3%) | 477.5 / 203.6 / 203.9 (+0.2%) | 479.5 / 188.6 / 167.7 (-10.8%) |
| pitch40x65 | 200.8 / 113.7 / 115.0 (+1.2%) | 577.1 / 170.4 / 170.4 (+0.0%) | 441.1 / 142.9 / 141.3 (-1.1%) |
| pitch80x22 | 239.1 / 87.9 / 92.8 (+5.8%) | 413.6 / 145.5 / 144.6 (-0.6%) | 346.6 / 112.4 / 111.5 (-0.7%) |
| pitch120x244 | 1823.3 / 994.6 / 1002.8 (+0.5%) | 6316.4 / 1705.2 / 1704.2 (-0.1%) | 4743.9 / 1355.0 / 1354.6 (-0.1%) |
| pitch240x244 | 3669.1 / 1993.2 / 1995.6 (+0.3%) | 12600.7 / 3426.3 / 3424.0 (-0.1%) | 9495.0 / 2689.3 / 2659.7 (-1.1%) |
| pitch988x5 | 1681.1 / 849.7 / 852.2 (+0.2%) | 1430.0 / 672.9 / 673.2 (+0.0%) | 1840.7 / 912.3 / 912.0 (-0.6%) |
| pitch332x155 | 3902.9 / 1724.3 / 1722.7 (-0.1%) | 11368.2 / 2959.5 / 2957.5 (-0.1%) | 8804.7 / 2293.9 / 2292.7 (-0.4%) |
| pitch1000x25 | 2661.2 / 1019.6 / 1023.4 (+0.6%) | 5525.5 / 1775.2 / 1773.3 (-0.1%) | 4793.5 / 1379.2 / 1370.7 (-0.6%) |

### Time per frame or audio session

Each cell gives handwritten → library and the paired change [first quartile, third quartile] in percent. Frame times use µs and two-second audio sessions use ms.

| Case | EPYC | Axion | M1 |
|---|---:|---:|---:|
| pack-720p | 37.055 → 37.644 (+0.7% [+0.5, +3.4]) | 31.276 → 31.569 (-1.6% [-4.7, +6.2]) | 26.084 → 25.756 (+0.7% [-60.2, +136.6]) |
| split-720p | 36.225 → 36.429 (+0.7% [+0.1, +1.4]) | 27.956 → 28.009 (-0.2% [-2.8, +1.5]) | 43.691 → 30.195 (-29.5% [-60.2, +25.0]) |
| pack-1080p | 82.187 → 82.863 (+0.5% [-0.4, +1.4]) | 76.047 → 74.883 (-2.0% [-3.3, +2.6]) | 65.215 → 62.550 (-4.8% [-12.8, +16.7]) |
| split-1080p | 74.819 → 74.792 (-0.3% [-0.7, +0.6]) | 67.998 → 68.115 (+0.3% [-1.6, +1.5]) | 102.096 → 72.717 (-29.8% [-31.8, -26.6]) |
| opus-voice | 19.826 → 19.821 (-0.1% [-0.2, +0.2]) | 16.657 → 16.647 (-0.1% [-0.2, -0.0]) | 14.559 → 14.601 (+0.1% [-0.5, +0.9]) |
| opus-audio | 16.188 → 16.095 (-0.7% [-0.8, -0.5]) | 13.377 → 13.353 (-0.2% [-0.2, -0.1]) | 13.678 → 13.639 (-0.3% [-0.5, +0.6]) |
| aac-encode | 33.607 → 33.800 (+0.6% [+0.4, +0.7]) | 28.089 → 28.059 (-0.1% [-0.2, -0.1]) | 25.879 → 25.911 (+0.2% [-0.1, +0.6]) |
| aac-decode | 1.186 → 1.182 (-0.3% [-0.6, +0.1]) | 1.107 → 1.099 (-0.7% [-1.3, +0.1]) | 1.004 → 0.978 (-2.4% [-3.2, -1.4]) |

### M1 repeat after warming the host

On M1 the first 720p conversion in each group took longer whichever backend ran first. For example, median handwritten packing took 63.8 µs in first position and 25.5 and 25.2 µs in the next two. All six process orders occur equally often, but the first position still widens the paired range. For the second run we discarded one full process before each group, rotating the warmup backend. We kept the same binaries, 18 rounds and load limits. To reproduce this check once, pass `--warm` followed by the directory containing your own built binaries.

| Case | Hand µs | Library µs | Paired change [Q1, Q3] |
|---|---:|---:|---:|
| Pack 720p | 24.71 | 24.54 | −1.0% [−3.7, +2.6] |
| Split 720p | 41.54 | 28.60 | −31.2% [−32.7, −28.8] |
| Pack 1080p | 62.13 | 61.06 | −1.2% [−5.9, +1.6] |
| Split 1080p | 100.53 | 71.47 | −29.8% [−31.7, −27.4] |

The split result reverses the single-row ordering. The converter includes the luma copy, reads many successive rows and uses a different working set. The cause of the reversal remains open. Recheck with disjoint planes, padded strides and an unchanged product control before claiming a user-visible speedup. The repeat gave +0.1% and −0.3% for Opus voice and stereo audio, −0.2% for AAC encoding and −2.6% for AAC decoding. Compared with the portable control, the median AAC decoding time fell from 1.061 to 0.977 ms on M1 and from 1.176 to 1.099 ms on Axion. These compare the three builds of this experiment only.

## Backend separation in Opus and Scale

This follow-up compares the [module split](../../README.md#backend-boundaries) with `d0cc635`. Both builds already used `fearless_simd` 1.4.0. Build both workspaces with the same Rust 1.100.1 release profile. Run the [Scale example](../../../wmedia_bench/examples/scale_cpu.rs) with the `wmedia` backend on generated 1080p frames. For Opus, copy [sessions.rs](sessions.rs) into the private bench examples in both workspaces and compare its mono voice and stereo music settings. Use the same host load guard and six alternating rounds per pair. Each Scale round processes 500 frames for UV layout and halving, 18 otherwise. Report the change in median elapsed time relative to the previous revision. Negative values mean less time.

| Operation | EPYC | Axion | M1 |
|---|---:|---:|---:|
| `i420-nv12` | −0.09% | +0.16% | +0.07% |
| `nv12-i420` | +0.53% | +1.51% | +2.38% |
| `rgba-i420` | −25.54% | −30.53% | −31.34% |
| `i420-half` | +0.85% | −6.12% | −2.91% |
| `nv12-rgba` | +0.29% | −0.54% | −3.41% |
| `opus-voice` | +0.23% | +0.04% | +0.12% |
| `opus-audio` | +0.04% | +0.21% | −0.45% |

**Keep the two RGB source readers separate.** The initial split still tested for a resize grid inside the pixel loop. On EPYC, `rgba-i420` took 3.13% longer and a 12-round repeat measured +3.04%. Selecting direct reads or filtered sampling once per conversion leaves the matrix, chroma averaging and rounding unchanged. With that change, 12-round repeats took 9.072 → 6.752 ms on EPYC (−25.57%), 5.685 → 3.925 ms on Axion (−30.96%) and 4.712 → 3.279 ms on M1 (−30.41%). This measures the same-size conversion. The external libyuv throughput target remains separate.

A 12-round repeat of halving gave +0.77%, +0.13% and −2.98% in the same host order. The apparent Axion speedup did not repeat. On M1 the repeat of `nv12-rgba` gave −3.59%. The split direction `nv12-i420` reversed to −4.93%, so its small difference is inconclusive.

On each host, all 4,920 Scale cases from the [conversion comparison](../../../wmedia_bench/research/video/scale/README.md#portable-simd-implementation) matched the control byte for byte, including padding. All five warmed Scale cases made zero allocations and matched the portable backend. Session outputs in check mode also matched, including packet lengths and payloads. The two Opus encoding inputs passed six checks per host. All 12 official decode vectors passed in both mono and stereo. Only the two Opus encoding settings above were timed in this follow-up.

## DCT-IV portable base

The earlier probe replaced AVX2 rotations. For the production migration we kept them and replaced the scalar rotations, FFT butterflies and eight-lane rotations with `fearless_simd`. The control is the same encoder and decoder with the previous array-based DCT-IV. Both use the workspace release profile and rustc 1.100.1. We kept the new base because each transform shape got faster and the output matched the control.

| Host | 128 samples | 1024 samples | 8 × 64 samples | AAC-LC encode | AAC-LC decode |
|---|---:|---:|---:|---:|---:|
| Linux EPYC 7B13 | −28.64% | −47.33% | −15.80% | −0.42% | −16.07% |
| Linux Axion | −58.13% | −50.12% | −59.23% | −0.81% | −21.06% |
| macOS Apple M1 | −57.92% | −51.42% | −57.60% | −0.80% | −18.76% |

Changes are in median elapsed time over eight alternating, load-checked rounds on each host. The plan benchmark runs normalized transforms in place on 12 million samples per shape, rounded down to whole calls. The [Criterion cases](../../benches/dct4.rs) exercise the same shapes. The audio cases use the two-second generated stereo input of [sessions.rs](sessions.rs). Differences under 1% in encoding are inconclusive. This comparison measures the migration only. It does not replace external codec acceptance.

On each machine, 32 successive outputs for every supported length and lane count matched the previous build byte for byte (1,142,784 bytes). The same held for the full session probe in check mode (9,835,644 bytes including the unchanged Scale and Opus cases). The [plan tests](../../src/dct4/tests.rs) exercise forced fallback and check the lane order against the cosine definition.

## VP8 and VP9 portable tables

The new tables retain the existing AVX2, NEON and simd128 schedules. VP8 and VP9 now share the four-lane integer transpose with H.264. In a release build on each host, 4,469,632 bytes from prediction, transforms and filters matched the former portable tables. Tests include independently specified constant, impulse and rounding cases.

| Host | VP8 base | VP9 base, 8-bit | VP9 base, 10-bit | VP8 decode, 1 / 8 threads | VP9 decode, 1 / 8 threads |
|---|---:|---:|---:|---:|---:|
| Linux EPYC 7B13 | −7.26% | −9.96% | −6.11% | −0.25% / +0.40% | −0.09% / −0.71% |
| Linux Axion | −10.48% | −16.35% | −4.51% | +0.25% / +0.02% | −0.45% / −0.96% |
| macOS Apple M1 | −26.21% | −22.53% | −11.53% | −0.05% / −0.61% | +0.21% / −0.51% |

The first three columns show the change in median elapsed time for a mix of portable operations over six alternating rounds. The last two show time per frame with normal dispatch, using the geometric mean across the two 8-bit speed streams per codec and four alternating rounds. All rounds used the benchmark load guard. Small end-to-end differences are inconclusive. The comparison uses the same decoder with the former and new base tables. It measures the migration independently of the external speed targets.

For correctness, each machine ran the 64 VP8 and 316 VP9 streams at one and eight threads twice, first with normal detection and then with the native tables disabled in a scratch build. All 1,520 checks per host passed, including the ten expected VP9 refusals in each configuration. Separate module tests force the library fallback.

## AAC-LC and Opus base kernels

This comparison uses the preceding AAC and Opus paths as controls. Both builds already have the shared DCT-IV and Opus pitch kernels. The new code moves the remaining filter bank, band, gain and prediction operations to the portable base. The stream reader, mode decisions and recursive filter state stay in the codec.

| Host | Generated AAC encode | Generated AAC decode | Opus voice encode | Opus audio encode | AAC-LC decode, 3 inputs | Opus decode, 4 inputs |
|---|---:|---:|---:|---:|---:|---:|
| Linux EPYC 7B13 | −6.17% | −4.71% | −0.05% | −1.57% | −3.26% | −3.19% |
| Linux Axion | −4.76% | −1.11% | −2.07% | −4.25% | −0.52% | −2.75% |
| macOS Apple M1 | −3.57% | −0.18% | −0.68% | −2.26% | +0.45% | −2.61% |

Values are changes in median elapsed time. The first four columns use eight alternating rounds of [sessions.rs](sessions.rs). The last two use eight alternating rounds of the benchmark decoder with the load guard and the geometric mean of per-input time ratios. We used the AAC-LC speed inputs `al07_48`, `openarena-aac-48k` and `minetest-aac-44k` and the stereo Opus vectors 01, 05, 09 and 12. The timings exclude PCM comparisons. The complete session check matched all 9,835,644 bytes per machine.

The first vector FFT gathered strided rotations and repeatedly interleaved the components. It took 38% more time at 480 points on EPYC and 36% more on Axion. Prepacking the unit circle and keeping real and imaginary lanes contiguous between stages removed this cost. The following diagnostic includes input permutation in the FFT. It uses six alternating rounds and about five million complex samples per shape per round.

| Host | FFT, 480 points | Forward MDCT, 960 lines | Inverse MDCT, 960 lines |
|---|---:|---:|---:|
| Linux EPYC 7B13 | −16.70% | −12.65% | −15.22% |
| Linux Axion | −7.11% | −6.95% | −10.74% |
| macOS Apple M1 | −18.06% | −10.33% | −21.44% |

All four FFT sizes and both MDCT directions, including strided input and output, reproduced the control's 81,280 bytes. The [Criterion cases](../../benches/opus.rs) isolate the in-place FFT and the SILK analysis filter. For AAC, the first window implementation cost up to 4.13% on the M1 AAC-LC speed inputs. Inlining the overlap and short-window loops exposes their fixed lengths at the caller. The largest remaining AAC-LC increase on M1 was 1.88% on `al07_48`. The silence check handles 16 spectral lines at a time, accepting either sign of zero.

Each host also checked all 12 Opus vectors in mono and stereo, including the final range. Decoded PCM matched the control exactly across 184,685,760 bytes. The AAC checks covered six cached streams on Linux (67,502,080 bytes) and thirteen on macOS, including HE-AAC (100,167,680 bytes). On each machine the two development inputs `triangle-roll` and `harpsichord` at three bitrates per codec produced the same packets and passed FFmpeg interoperability. These are migration checks. They do not change the external speed or quality thresholds.

### Opus stereo width

The follow-up against `d175529` moved the left and right energies and cross product into one [portable kernel](../../src/opus/portable/pcm.rs). Four interleaved frames form one group. The order of the products and sums matters when the two channels nearly cancel. A partial group is ignored just as in the previous estimator.

| Host | Stereo statistics, 960 frames | Opus voice encode | Opus audio encode |
|---|---:|---:|---:|
| Linux EPYC 7B13 | −7.54% | +0.56% | −0.34% |
| Linux Axion | −1.61% | +0.10% | −0.07% |
| macOS Apple M1 | −15.46% | −0.04% | −0.25% |

The first column gives the median time change in ten alternating rounds. The [Criterion case](../../benches/opus.rs) uses the same frame count. For the last two columns we ran [sessions.rs](sessions.rs) in eight alternating rounds. The changes in session time are too small to establish an improvement. All three hosts reproduced the 9,835,644 bytes from before the DCT-IV migration, including the unchanged Scale outputs. We repeated the packet, PCM and final-range checks above with no differences.

### Opus tonality analysis

The [analysis kernels](../../src/opus/portable/analysis.rs) implement the mix, window, cepstral projection and matrix products used by the encoder. The codec still owns the model, filter state and mode choices. The control used the Opus and audio DSP code at `862ea84`. Both builds used the same non-audio source and release settings on each host.

The first table gives changes in median time over eight alternating rounds. The isolated probe used the former codec-local calculations and the new kernels in one executable. The [Criterion group](../../benches/opus.rs) covers 960 samples per channel, two overlapping windows in 720 samples, 16 input energies and the four matrix shapes. Matrix dimensions are outputs × inputs. A gate row has a stride of 72 signed bytes.

| Host | Mono mix | Stereo mix | Window | Projection | 32 × 25 | 24 × 32 | 24 × 24 | 2 × 24 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Linux EPYC 7B13 | −67.45% | −72.49% | −27.31% | −60.81% | −18.53% | −17.83% | −20.72% | −0.04% |
| Linux Axion | −62.85% | −69.59% | +0.28% | −41.09% | −3.38% | −3.95% | −0.29% | −1.07% |
| macOS Apple M1 | −67.87% | −73.86% | −29.90% | −46.22% | −40.82% | −54.50% | −55.87% | −31.72% |

The first implementation repeatedly read and wrote every neuron for each input. It took 13–27% longer for the larger matrices on EPYC and 14–19% longer on Axion. Keeping the sums across inputs and widening eight adjacent signed weights together removed that cost. The final layer has two outputs. Reading both weights together in the short loop preserves accumulation order and avoids another pass over the inputs.

The [session probe](sessions.rs) uses mono voice at 24 kbit/s and stereo audio at 128 kbit/s. Both use 48 kHz input and default complexity. The columns below give changes in median time over eight alternating rounds with 20 ms packets. The last two columns use a separate run with the control from before the whole migration.

| Host | Voice vs `862ea84` | Audio vs `862ea84` | Voice vs `8373843` | Audio vs `8373843` |
|---|---:|---:|---:|---:|
| Linux EPYC 7B13 | −0.64% | −0.79% | −1.09% | −2.27% |
| Linux Axion | −0.96% | −1.42% | −3.13% | −5.86% |
| macOS Apple M1 | −0.91% | −1.00% | −2.66% | −4.25% |

The `opus-check` mode takes the same two inputs, uses all nine packet durations from 2.5 through 120 ms, and runs each at complexity 6, 7 and 10. This covers the threshold at 7. It trims the input to the last complete packet and includes all output needed to drain the encoder delay. The 54 sessions produced 9,936 packets on each host. The lengths and bytes matched the control. To reproduce the check, copy the same probe into both disposable worktrees and compare the binary outputs.

```sh
for tree in "$control" "$candidate"; do
    mkdir -p "$tree/target"
    cp crates/wmedia_dsp/experiments/simd/sessions.rs "$tree/crates/wmedia_bench/examples/sessions_probe.rs"
    (cd "$tree" && cargo run -q --locked --release -p wmedia_bench --example sessions_probe -- opus-check >target/opus-check.bin)
done
cmp "$control/target/opus-check.bin" "$candidate/target/opus-check.bin"
```

The three native hosts produced the same 1,068,991 bytes, including a four-byte little-endian length before each packet. The SHA-256 digest was `490558e4c2c6446fe5a67c6a37b59a18cef3394caa704524db82436c98aa71df`. We also ran the 54 sessions in Node using release builds of `wmedia_opus` for `wasm32-unknown-unknown` with SIMD128 disabled and enabled. Both builds matched the native output byte for byte. This check covers correctness only.

## File audio base kernels

The comparison used the 13 relevant tracks in the locked `av.file` development split. Every full pass matched the preceding decoder's PCM and timeline. Each machine checked 33,351,784 PCM bytes, rewinds and 78 seek targets. The lossless PCM and FLAC files also matched their independent sample hashes. The lossy formats use interoperability tests alongside the previous-build comparison.

| Host | PCM, 3 tracks | FLAC, 4 tracks | MP3, 4 tracks | Vorbis, 2 tracks |
|---|---:|---:|---:|---:|
| Linux EPYC 7B13 | −40.83% | −11.30% | −14.40% | −12.23% |
| Linux Axion | −33.69% | −8.58% | −16.41% | −5.97% |
| macOS Apple M1 | −33.28% | −13.80% | −12.26% | −11.52% |

Values show the change in time per pass of the `file_audio` example. Each input used the same pass count for both builds. The ratios use medians of eight alternating rounds with the load guard (ten for the final FLAC comparison), then a geometric mean by format. The PCM sample covers two 16-bit tracks and one 24-bit track. Other supported widths have correctness checks. On EPYC the individual `cover-flac` track took 1.65% longer. The other three FLAC tracks took 11.68% to 17.12% less time.

The initial MP3 layout doubled the EPYC processing time. A four-band transpose and groups of four synthesis slots removed most of the repeated loads.

For FLAC, the nearest two taps update the next two predictions while vector lanes apply the remaining taps to later samples. On each host this lowered the geometric mean of time ratios compared with keeping only the first tap on the dependency chain. The 32-bit path uses an absolute bound on every partial sum. Wider input, including 33-bit side signals, retains a 64-bit path. The [ramp test](../../src/flac/tests.rs) checks all 32 orders at three depths.

We tried runtime selection of the vector level for prediction. On EPYC this cost 139.77% more than the original decoder on `hires-flac`. Restricting detection to 32-bit accumulators removed that loss but increased `cover-flac` time by 13.91%. The retained implementation uses the guaranteed vector level throughout.

## HE-AAC decoder

Only a build with both `aac_dec` and `he_aac_dec` contains the new kernels. The [feature tests](../../../wmedia/tests/features.rs) check the decoder, the encoder, file playback and the extension by itself. AAC-LC still works without the extension.

On each host the four selected development tracks matched the prior decoder's 19,255,048 PCM bytes and passed 24 seeks. The table gives changes in median time per pass in twelve alternating, load-checked rounds of `file_audio`. Both binaries have HE-AAC enabled. The last two columns use AAC-LC files to check the effect on the core decoder.

| Host | `iso-sbr` | `iso-ps` | `iso-al00-48` | `iso-al05-48` |
|---|---:|---:|---:|---:|
| Linux EPYC 7B13 | −5.62% | −11.98% | −0.01% | +0.53% |
| Linux Axion | −4.89% | −10.73% | −0.06% | +0.37% |
| macOS Apple M1 | −5.64% | −4.62% | +0.66% | +1.21% |

The first version gathered filter weights for every slot. It cost 1.22% on M1 for parametric stereo and 1.84% on repeat. Storing all eight real and imaginary weights together for each tap at initialization and inlining rotation, feedback and mixing removed the regression. The complex impulse test exercises every filter and tap. The [H.264 measurements](../h264/README.md#replacing-the-scalar-base) and the comparison here measure changes within wmedia. They leave the external acceptance criteria in place.

## Integrated checks

After the tonality migration we used the saved executable from `8373843` and repeated the [session probe](sessions.rs) in eight alternating rounds on each machine. The entries are changes in median time for the full two-second generated input. The Opus voice case uses mono at 24 kbit/s. Opus audio and AAC-LC use stereo at 128 kbit/s. The decoder consumes the encoder's output. The results below include all audio migrations, without adding percentages from separate runs.

| Host | AAC-LC encode | AAC-LC decode | Opus voice encode | Opus audio encode |
|---|---:|---:|---:|---:|
| Linux EPYC 7B13 | −6.64% | −18.78% | −1.09% | −2.27% |
| Linux Axion | −5.25% | −22.33% | −3.13% | −5.86% |
| macOS Apple M1 | −4.48% | −19.37% | −2.66% | −4.25% |

The locked `av.file` development split has 23 files, including a WebM without audio. On each host the 22 audio tracks passed sequential playback, rewind and 132 seeks. Full output matched 55,438,616 bytes of PCM from the control before the file kernels changed. The file interoperability suite also exercises malformed inputs, with and without the HE-AAC extension.

For WebAssembly, we ran the DSP unit tests in Node with SIMD128 disabled and enabled. A separate comparison with the prior implementations checked 4,469,632 bytes of VP8 and VP9 results, 8,192 bytes of H.264 blocks and 1,142,784 bytes of DCT-IV output in each build. The VP8 checks use the same five shapes as the native property tests. A probe with arbitrary widths also established that the old and new detected tables both require widths divisible by four. Test partial groups through the portable table. These checks measure correctness only.

## Three builds after the portable migration

**Keep the portable base and the video specializations.** On all 72 H.264 encode points, throughput rose and CPU time per frame fell from A to B and again from B to C. C led on all 153 video points. The largest repeatable regression in B was in H.264 software decoding.

### Method

On 2026-12-28 UTC we built three isolated trees. The earlier `run.py` covers a separate experiment.

| Build | Revision | DSP selection |
|---|---|---|
| A | `54e0c70` | Old scalar base with LLVM auto-vectorization. Use the existing `pitch_xcorr_scalar` for Opus. |
| B | `6b7a04e` | Portable base with the library's own vector backends. |
| C | `6b7a04e` | Default runtime dispatch. |

A and B forced the base in both H.264 tables, the VP8 and VP9 selectors, DCT-IV rotations and pixel layout. Separate probes verified actual dispatch. **B/A** includes algorithm changes during migration. **C/B** measures the extra benefit of platform paths. The [default builds](#default-builds-before-and-after-migration) below compare C with the parent using runtime dispatch.

We ran Linux on AMD EPYC 7B13 (four cores, eight threads) and Google Axion Neoverse V2 (eight cores), then macOS on Apple M1 (eight cores). All used Rust 1.100.1, release, thin LTO, one codegen unit and default CPU targets. Fixed-width H.264 base kernels use SSE2 on EPYC and NEON on Arm. C can select AVX2 or handwritten NEON. The comparison cannot isolate library overhead at a fixed instruction set.

Each host ran 114 cases yielding 121 metrics in all six orders (`ABC CBA BCA ACB CAB BAC`). We rejected whole rounds on [background load](../../../wmedia_bench/tools/common/cpu_load.py) alone. The primary and repeat runs yielded 2,412 accepted rounds. We discarded and reran 32 rounds on M1. Tables show geometric means of per-input throughput ratios from median rates. Higher is faster. A dash marks a shared B and C path. We used no holdout inputs and left external acceptance unchanged.

### Throughput

H.264 encoding used whole-process fps on [six inputs](../../../wmedia_bench/research/video/enc/protocols/regression_inputs.md), 120 frames each at 60 Hz, `mac-dev4`, Rayon, eight workers and eight slices. Streaming used 4 Mbit/s at 720p and 8 Mbit/s at 1080p. Recording used CRF 27. Across the 24 encoding points per host, B improved throughput over A by 20.9% on EPYC, 16.4% on Axion and 9.5% on M1.

For each of the nine software decode speed streams, we timed the original length at one thread. At four and eight threads we subtracted the elapsed time for one copy from the time for five copies, using median rates for each length.

| Task | Inputs | EPYC B/A | EPYC C/B | Axion B/A | Axion C/B | M1 B/A | M1 C/B |
|---|---:|---:|---:|---:|---:|---:|---:|
| ZeroLatency Baseline | 6 | 1.205× | 3.325× | 1.135× | 3.170× | 1.070× | 3.345× |
| ZeroLatency High | 6 | 1.238× | 3.481× | 1.190× | 3.394× | 1.101× | 3.690× |
| Live | 6 | 1.173× | 3.618× | 1.156× | 3.425× | 1.090× | 3.821× |
| Recording | 6 | 1.221× | 4.228× | 1.177× | 4.196× | 1.118× | 4.778× |
| H.264 decode, 1 thread | 5 | 0.968× | 2.444× | 0.959× | 2.019× | 0.926× | 2.081× |
| H.264 decode, 4 threads | 5 | 0.992× | 2.294× | 0.990× | 1.954× | 0.964× | 1.978× |
| H.264 decode, 8 threads | 5 | 0.908× | 2.448× | 1.021× | 1.866× | 0.933× | 2.034× |
| VP8 decode, 1 thread | 2 | 1.235× | 8.612× | 1.708× | 5.312× | 2.117× | 4.585× |
| VP8 decode, 4 threads | 2 | 1.233× | 8.326× | 1.712× | 5.113× | 2.095× | 4.507× |
| VP8 decode, 8 threads | 2 | 1.205× | 8.610× | 1.703× | 4.508× | 1.915× | 4.274× |
| VP9 decode, 1 thread | 2 | 1.020× | 2.354× | 1.144× | 1.828× | 1.223× | 1.819× |
| VP9 decode, 4 threads | 2 | 1.037× | 2.323× | 1.162× | 1.812× | 1.231× | 1.800× |
| VP9 decode, 8 threads | 2 | 0.980× | 2.612× | 1.183× | 1.851× | 1.175× | 1.863× |

AAC-LC and Opus encoded `triangle-roll`, `harpsichord`, `openarena` and `minetest` in 48 kHz stereo at 128 and 96 kbit/s respectively. Decode used three AAC-LC speed streams and twelve Opus vectors per channel count. File playback covered 22 development tracks, with HE-AAC enabled only for files.

| Task | Inputs | EPYC B/A | EPYC C/B | Axion B/A | Axion C/B | M1 B/A | M1 C/B |
|---|---:|---:|---:|---:|---:|---:|---:|
| AAC-LC encode | 4 | 1.084× | 0.999× | 1.074× | — | 1.060× | — |
| AAC-LC decode | 3 | 1.426× | 1.010× | 1.305× | — | 1.244× | — |
| Opus encode | 4 | 1.042× | — | 1.165× | — | 1.128× | — |
| Opus mono decode | 12 | 1.034× | — | 1.025× | — | 1.022× | — |
| Opus stereo decode | 12 | 1.037× | — | 1.031× | — | 1.023× | — |
| File, PCM | 3 | 1.707× | — | 1.524× | — | 1.486× | — |
| File, FLAC | 4 | 1.125× | — | 1.101× | — | 1.161× | — |
| File, MP3 | 4 | 1.170× | — | 1.196× | — | 1.139× | — |
| File, Vorbis | 2 | 1.266× | 1.003× | 1.176× | — | 1.237× | — |
| File, Opus | 2 | 1.017× | — | 1.015× | — | 1.011× | — |
| File, AAC-LC | 5 | 1.211× | 1.001× | 1.156× | — | 1.144× | — |
| File, HE-AAC | 2 | 1.202× | 0.993× | 1.390× | — | 1.320× | — |

The [converter](../../../wmedia_bench/examples/scale_cpu.rs) used prepared plans and padded 1080p rows. Halving includes a dedicated 2×2 algorithm replacing a general sampling grid.

| Task | Inputs | EPYC B/A | EPYC C/B | Axion B/A | Axion C/B | M1 B/A | M1 C/B |
|---|---:|---:|---:|---:|---:|---:|---:|
| I420 → NV12 | 1 | 1.013× | 1.023× | 1.099× | — | 1.008× | — |
| NV12 → I420 | 1 | 8.951× | — | 1.106× | — | 0.956× | — |
| I420 → half size | 1 | 65.150× | — | 43.606× | — | 56.592× | — |
| RGBA → I420 | 1 | 2.520× | — | 2.898× | — | 2.735× | — |
| NV12 → RGBA | 1 | 1.604× | — | 1.645× | — | 1.520× | — |

### What to investigate

We kept primary results separate and reversed the six orders for repeats. Triggers were at least 3% extra time for B or a specialization, over 3% through 5% time saved by a specialization, or a factor of at least 1.05 between builds sharing a path. We also repeated the conversions, [session probe](sessions.rs) and all 16 EPYC audio and file cases using DCT-IV overrides.

- **H.264 decode.** All 26 points where B took at least 3% more time than A repeated the regression. B was slower in all 312 paired rounds on these points. B consistently trailed A on `bunny-60` and `minetest-60` and led on `openarena-30`. On the first two streams the luma block predictor accounted for about 35–38% of single-threaded B samples on Linux, up from 14–18% in A. A separate diagnostic build sampled every 997 µs of CPU time, counting matching inlined frames once.
- **Luma interpolation.** B was slower than A for all 16 phases at widths 4, 8 and 16 on each host. For a 16×16 diagonal half-pixel block, B took 5.54× the time of A on EPYC, 9.59× on Axion and 8.04× on M1. A reused 21 unrounded horizontal rows. The [new loop](../../src/h264/portable/blocks.rs) calls [`quarter`](../../src/h264/portable/prediction.rs) per four pixels, computing six horizontal filters per output row. Test row reuse, one phase selection per block and whole-pixel copies first.
- **M1 layout.** Tightly packed 720p I420 to NV12 throughput fell 7.6% and 8.2% in B and 6.4% and 10.0% in C versus A. Padded 1080p NV12 to I420 lost 4.4% and 4.8% in B, while C changed by +0.1% and −2.3% on the same kernel. Control for stride, alignment and buffer reuse.
- **EPYC overrides.** AVX2 rotations gained 1.0% and 0.6% over B in AAC-LC decode. AVX2 packing gained 2.3% and 1.8% on padded frames. Recheck individual kernels alongside full sessions before deciding which overrides to retain.

### Output checks

Every timed H.264 encode matched frozen stream hashes and execution settings. At each thread count all builds matched 476 decoded video hashes and agreed on the 103 permitted H.264 and 10 VP9 refusals. They also matched 16 audio packet sequences, 252,187,840 decoded audio bytes, converter and session output and 59 decoder block checks.

File playback matched across A, B and C on each host (55,438,616 PCM bytes, rewind and 132 seeks per build). Only `iso-ps` differed between macOS and Linux, including in A. The first 216,126 mono frames matched. In stereo the maximum absolute f32 difference was 2.98×10⁻⁸ and RMS was 4.89×10⁻¹⁰. Frame count and timeline agreed.

## Default builds before and after migration

**The default build lost throughput on some inputs.** Axion showed a repeatable drop in ZeroLatency High. The largest gains came from Scale, file playback and AAC-LC. Results cover the migration as a whole, including algorithm and dispatch changes. They cannot isolate the overhead of `fearless_simd`.

### Comparing C with D

D is the default build before the portable migration in #44 (`54e0c70`), including the library path already used for Opus pitch. C is the default build after the migration (`6b7a04e`). We timed both afresh on Linux EPYC 7B13, Linux Axion and macOS M1 with the toolchain, release profile, inputs and settings of the three-build experiment. The [session probe](sessions.rs) came from C for both builds. We used the original Scale timing example in each tree. Separate probes confirmed selection of the platform tables for H.264, VP8 and VP9 in both builds. D used handwritten AVX2 or NEON for both chroma directions. C retained handwritten AVX2 packing and used the library for splitting and Arm packing.

Each host ran two batches of 114 cases yielding 121 metrics per batch. Each case alternated DC and CD for eight pairs and started with CD for the next eight. We changed the order of task groups in the second batch and rejected whole pairs on [background load](../../../wmedia_bench/tools/common/cpu_load.py) alone. The table reports **throughput** from all 16 pairs. We used the median rate for each build and length, subtracted the short duration from the long one for two-length inputs, then took the geometric mean of per-input C/D ratios. Positive percentages mean faster. Multipliers give C/D directly. The eight generated session metrics are separate from this table.

| Task | Inputs | EPYC | Axion | M1 |
|---|---:|---:|---:|---:|
| ZeroLatency High | 6 | +0.51% | −1.68% | +0.32% |
| ZeroLatency Baseline | 6 | +2.96% | +0.95% | −1.43% |
| Live | 6 | +4.08% | +1.85% | +1.01% |
| Recording | 6 | +4.71% | +0.22% | +1.13% |
| H.264 decode, 1 thread | 5 | −0.22% | +1.14% | +0.65% |
| H.264 decode, 4 threads | 5 | +0.38% | +1.36% | +1.09% |
| H.264 decode, 8 threads | 5 | −0.24% | +1.46% | +1.31% |
| VP8 decode, 1 thread | 2 | +0.54% | −0.16% | +0.06% |
| VP8 decode, 4 threads | 2 | +3.48% | −0.01% | −0.13% |
| VP8 decode, 8 threads | 2 | +1.42% | +0.20% | −0.05% |
| VP9 decode, 1 thread | 2 | −0.11% | +0.64% | +0.32% |
| VP9 decode, 4 threads | 2 | +0.23% | +0.44% | +0.32% |
| VP9 decode, 8 threads | 2 | +0.52% | +0.50% | +0.12% |
| AAC-LC encode | 4 | +7.39% | +7.45% | +6.22% |
| AAC-LC decode | 3 | +25.52% | +30.28% | +24.38% |
| Opus encode | 4 | +2.41% | +6.91% | +5.86% |
| Opus mono decode | 12 | +2.45% | +2.09% | +2.13% |
| Opus stereo decode | 12 | +2.70% | +2.61% | +2.72% |
| File, PCM | 3 | +73.60% | +51.52% | +44.34% |
| File, FLAC | 4 | +12.62% | +10.10% | +14.44% |
| File, MP3 | 4 | +17.51% | +19.49% | +13.74% |
| File, Vorbis | 2 | +21.57% | +17.51% | +20.52% |
| File, Opus | 2 | +1.55% | +1.40% | +1.22% |
| File, AAC-LC | 5 | +13.28% | +15.49% | +15.12% |
| File, HE-AAC | 2 | +16.52% | +38.90% | +28.94% |
| I420 → NV12 | 1 | −0.02% | +4.64% | +4.29% |
| NV12 → I420 | 1 | +0.39% | +13.15% | −3.88% |
| I420 → half size | 1 | 64.40× | 42.33× | 47.97× |
| RGBA → I420 | 1 | 2.49× | 2.85× | 2.59× |
| NV12 → RGBA | 1 | +60.55% | +65.35% | +48.33% |

### Rechecks

We ran 12 more pairs in the order CD, DC, DC, CD repeated three times. We included all 44 decreases among the 363 pooled measurements, all ZeroLatency High inputs, conversions and generated sessions, plus cases flagged by single batches, paired rates or encoder CPU and throughput. These 96 rechecks stayed separate from the table.

Both batches and the recheck showed a loss on 27 measurements. Of those, 15 met two additional conditions. C was slower in at least 12 of 16 original pairs and 9 of 12 additional pairs, and both execution orders showed a loss in the pooled results and the recheck. Six were on EPYC and nine on Axion. This screen helps prioritize investigations. It can miss changes when process order dominates timing.

- **Axion ZeroLatency High.** Throughput fell 1.74% and 1.75% in the two batches and 1.27% in the recheck. All six inputs consumed more CPU per frame, up 1.96% overall and 2.00% on recheck. Encoding alone lost 1.88% and 1.38%. On `screen1080`, C was slower in all 28 pairs, down 2.71% and 3.15%. On EPYC the route changed by +0.51% and −0.30%. The handwritten [NEON motion](../../src/h264/aarch64/neon.rs) function bodies stayed the same. The [High profile path](../../../wmedia_h264_enc/src/picture/transform8.rs) also calls shared residual and quantization code that changed. Profiling is needed to locate the loss.
- **Other inputs.** EPYC lost 1.72% and 1.91% on `cover-flac` despite higher average FLAC throughput. Smaller repeated losses included EPYC H.264 decoding on the Jellyfish streams, Axion VP8 decoding on `freedoom-vp8` and mono and stereo `opus-11` decoding on both Linux hosts.
- **H.264 decoder blocks.** In a separate eight-pair probe of 59 operations, 16×16 diagonal half-pixel interpolation time changed by +0.82%, −0.36% and −0.94% on EPYC, Axion and M1. The large portable-only loss above did not carry over to this operation with dispatch enabled. On EPYC, 8×8 residual addition took 31.97 → 37.37 ns and 16×16 weighted combination took 24.63 → 27.22 ns. Their shares of decode time remain unknown.

### M1 process order

On short tasks the first process of a pair often ran much slower. For ZeroLatency Baseline on `screen720`, the D and C medians were 1,311 and 1,319 fps in first position and 1,892 and 1,876 fps in second position. Pooling both positions gave −9.49%. After seeing this, we also compared the builds separately in each position and took the geometric mean of the two ratios. This gave −0.13% on that input.

We then ran eight extra pairs on all 24 encoding cases, five conversions and eight generated session metrics. Each scored process followed an unscored run of the same build and input. We balanced DDCC and CCDD and checked the load for all four processes. The following results are separate from the original table.

| M1 throughput | Matched by position | After warmup |
|---|---:|---:|
| ZeroLatency High | +0.37% | +0.51% |
| ZeroLatency Baseline | +0.70% | +1.01% |
| Live | +1.38% | +0.77% |
| Recording | +1.13% | +1.46% |
| NV12 → I420, padded 1080p | −4.18% | −4.54% |
| NV12 → I420, tightly packed 1080p probe | +40.74% | +42.52% |

The padded conversion also lost 5.54% in the position-matched recheck. After warmup, throughput fell from 11,668 to 11,139 fps, with C slower in six of eight pairs. The probes differ in buffer reuse as well as stride. Vary each independently before choosing a replacement.

### Scope and checks

We accepted 6,372 pairs across the two batches and the rechecks, plus 240 warmup pairs on M1 and 24 separate decoder block pairs. We discarded and reran 86 pairs on M1 for load. Both builds reproduced the preceding experiment's output checks on each host. Every timed H.264 encode matched the frozen stream hash and execution settings for that input and route. The measured bitrates also agreed throughout. We used no holdout inputs and did not repeat the external reference tests.

Keep the portable base and the measured specializations. Investigate the Axion encoder and the padded M1 conversion first. The [3% guideline](../../../../DESIGN.md#dsp-policy-for-every-package) concerns the value of maintaining a specialization. It gives no allowance for a reproducible release regression.

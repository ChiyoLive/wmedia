# Windows H.264 prediction reuse and Intra16 quantization

The candidate is `a270434`. The merge baseline `7e00b75` includes macOS development through `c9b8f5a`. The first pass `3151f49` adds [shared Intra8×8 and B prediction costs](../windows_shared/README.md). Each comparison directly pairs the two named builds. All use the same modes, rate controls and GOP limits.

## Ryzen 7 6800H

| Comparison | Encode fps | Process fps | Process cycles | Faster pairs |
|---|---:|---:|---:|---:|
| mac-dev3 Live vs merge | +12.96% | +11.42% | -11.72% | 20/24 |
| mac-dev3 Recording vs merge | +9.05% | +7.67% | -8.85% | 22/24 |
| mac-dev3 Live vs first pass | +0.54% | +1.29% | +0.23% | 15/24 |
| mac-dev3 Recording vs first pass | +0.55% | +1.16% | -0.91% | 17/24 |
| Recording with P subpartitions vs first pass | +4.34% | +3.75% | -2.95% | 18/24 |

Most of the gain on the standard Live and Recording tracks came from the first pass. Changes around half a percent in this second pass are within run-to-run variation. The optional P subpartition search benefits more from the new prediction cache. That row measures the combined second pass with the option enabled on both sides. It does not measure the cost of enabling the option.

[Per-input results](amd-summary.csv) · [Measured pairs](amd-pairs.csv)

## Core i5-13400F

| Both passes vs merge | Encode fps | Process fps | Process cycles | Faster pairs |
|---|---:|---:|---:|---:|
| mac-dev3 Live | +11.41% | +10.07% | -12.29% | 17/24 |
| mac-dev3 Recording | +15.38% | +13.04% | -10.93% | 21/24 |

| Second pass vs first pass | Encode fps | Process fps | Process cycles | Faster pairs |
|---|---:|---:|---:|---:|
| mac-dev3 Live | +4.21% | +2.67% | -2.32% | 14/24 |
| mac-dev3 Recording | +0.45% | +0.58% | -2.32% | 14/24 |
| Recording with P subpartitions | +8.78% | +7.65% | -5.87% | 22/24 |
| mac-dev3 ZeroLatency | -1.15% | -0.22% | -0.01% | 12/24 |
| live-refined | +0.19% | +2.00% | +0.27% | 14/24 |
| zero-fast | -0.65% | +0.25% | +0.42% | 11/24 |

The Intel timings were noisy. For example, the total Recording gain includes a +40.12% camera1080 result. The initial second-pass Live screen720 result was +20.26% with only 1.53% fewer cycles. We kept all samples and repeated three screen cases separately. Each changed sign. Treat small differences and isolated outliers as inconclusive.

| Ten additional pairs vs first pass | Encode fps | Process fps | Process cycles | Faster pairs |
|---|---:|---:|---:|---:|
| mac-dev3 Live screen720 | -0.93% | -0.88% | -1.71% | 4/10 |
| mac-dev3 Recording screen1080 | +4.23% | +3.99% | -5.78% | 7/10 |
| mac-dev3 ZeroLatency screen720 | +2.97% | +2.32% | -0.15% | 6/10 |

[Per-input results](summary.csv) · [Measured pairs](pairs.csv)

## Repeatability and clock behavior

The median coefficient of variation of encode fps was 1.10% on the Ryzen and 6.20% on the Core i5. The respective 90th percentiles were 5.80% and 17.17%. 9 of 60 groups exceeded 5% on the Ryzen, compared with 37 on the Core i5.

Each group contains four measured fps values from one build, input and comparison. The coefficient is sample standard deviation divided by the mean. The 60 groups cover both builds in the five comparisons common to the two hosts. CPU, OS load and compiler targets differ, so the experiment cannot isolate a power-plan effect.

The Ryzen system used the Balanced plan with AC processor limits of 5% and 100%, aggressive boost, energy preference 25 and no explicit MHz cap. We ran a separate fixed workload using mac-dev3 Recording at CRF 27 on camera1080. The clock log from the mixed workloads was incomplete and is excluded.

Over 80 consecutive runs of the candidate, median throughput was 77.49 fps. The first and last 20 runs measured 77.72 and 77.44 fps respectively. The coefficient of variation over all 80 runs was 1.77%.

Of 143 one-second samples, 136 had mean utilization of at least 50% on the four selected logical processors. The estimated median active clock was 4.17 GHz (5th–95th percentiles 4.15–4.23 GHz). The first and last 30 qualifying samples had medians of 4.18 and 4.17 GHz. The performance limit counter stayed at 100% with no flags set throughout this run.

The [clock samples](amd-clock.csv) use the Windows Processor Information counter Percent Processor Performance multiplied by the nominal 3.201 GHz and weighted by processor busy time across logical processors 4, 6, 8 and 10. This is an estimate of active frequency. The counter does not measure temperature. [Throughput by run](amd-steady.csv).

## Implementation

* AVX2 `luma_cross` shares six-tap intermediates between a 16×16 prediction and its four immediate quarter-sample neighbours. It supports all 16 centre phases. Border cases keep the individual prediction path.
* AVX2 `intra16_levels` extracts signed DC in spatial order and quantizes four blocks of AC at once. It preserves the syntax-order nonzero mask.
* The P subpartition search scores 4×4 tiles from the coarse prediction cache and assembles the final luma prediction from those same slots. The zero-vector slot remains available when all four coarse winners use other vectors. The default search policy is unchanged.

On the Core i5, five separate AVX2 predictions took 280.18–426.54 ns across five sampled centres. The shared kernel took 124.65–201.01 ns (2.1–3.3× per matched case). Intra16 took 375.71 ns scalar and 89.82 ns AVX2. These kernel measurements use `cargo bench --locked -p wmedia_dsp --bench h264 -- 'detected/cross_|intra16_levels|detected/inter_levels' --warm-up-time 0.25 --measurement-time 0.9 --sample-size 25 --noplot` with the default release target.

## Reproduction and checks

Build each revision in its own target directory using Rust 1.95.0 MSVC, `CARGO_PROFILE_RELEASE_LTO=thin`, `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1` and `cargo build --release --locked -p wmedia_bench --features rayon --bin wmedia_bench`. Set `RUSTFLAGS=-C target-cpu=native` for the Core i5 and `RUSTFLAGS=-C target-cpu=x86-64-v3` for the Ryzen runs. The i5 native executable contains compiler-generated AVX-VNNI and GFNI instructions that the 6800H lacks. For example, disassembly of the i5 build shows four VPDPWSSD instructions in `luma_cross` and two VGF2P8AFFINEQB instructions in `weak_luma`. Neither instruction appears in the Ryzen build. The hand-written x86 path dispatches on AVX2. Use the same target for both sides on each host.

Use four workers, four slices, process affinity 0x550 and the [six published I420 inputs](../mac_protocol.md). Use 120 frames at 60 Hz per input. Start with no `WMEDIA_BENCH_*` overrides and run `wmedia_bench --track MODE TOOLS POINT HEIGHT 120 INPUT.yuv`. Recording uses CRF 27. Live and ZeroLatency use 8 Mbps at 1080p and 4 Mbps at 720p.

| CSV setting | Mode and tools | Overrides |
|---|---|---|
| live, recording, zero | Matching [mac-dev3 entry](../../presets/mac-dev3.json) | Each option with the `WMEDIA_BENCH_` prefix |
| sub | recording aq-tree-b-rdo-angles | `WMEDIA_BENCH_P_SUB=8`, `WMEDIA_BENCH_INTRA_SATD=1`, `WMEDIA_BENCH_SATD_REFINEMENT=0` |
| winlive | live live-refined | None |
| winzero | zero zero-fast | None |

The `-total` suffix identifies comparisons against the merge, and `-follow` the additional ten-pair tests. Discard one warm-up pair. Alternate AB/BA for four pairs unless specified otherwise. Take the median candidate/baseline ratio per input, then the equal-weight geometric mean across inputs. Encode fps uses the sum of frame `encode_ns` times. Process fps includes startup and I/O. Cycles use Windows QueryProcessCycleTime. Higher fps and fewer cycles are favorable.

All timed Annex B streams matched the baseline SHA-256 at the corresponding setting, including all 30 Ryzen comparisons across 18 distinct settings and inputs. On the Core i5, a separate `--verify` run for each of the 36 unique points matched the timed stream. FFmpeg decoded all 4,320 frames with `-xerror -err_detect explode`. Decoded I420 sizes matched the input lengths and hashes matched the encoder reconstructions. The resampled short clips measure implementation speed. They do not establish a quality or BD-rate change.

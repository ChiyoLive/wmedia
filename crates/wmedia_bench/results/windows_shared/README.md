# Windows H.264 shared prediction costs

Compare the research changes with merge `7e00b75` on Windows x86-64. That merge already includes the macOS branch through `c9b8f5a`, including reuse of B-frame pixels. The results measure only the additional changes after that merge.

## What changed

* AVX2 computes one 8×8 Walsh–Hadamard spectrum. Subtracting a repeated top row or left column only changes one frequency axis. DC prediction affects one coefficient. Each direction retains its own rounding.
* The B search keeps four quadrant errors for each winning list and the blend. Local retries reuse them for the same source, metric, reference list and vector. Partition trials consume the saved errors. Temporal direct initially measures just the blend.
* The vector cost plus the non-direct penalty is a lower bound before interpolation. A tie retains the earlier vector. The direct discount applies before this test.
* AVX2 accumulates quadrant SAD or squared differences. The scaled RMS path converts four bounded integers to double precision for the square root and truncates. All inputs are exactly representable and the nearest non-square root is more than 0.00003 from an integer. A local check of the AVX2 conversion against integer square root covered all 4,161,601 possible sums from 0 through 64 × 255².

These changes preserve the existing presets, mode ordering, rate settings and GOP. They use the shared-computation and lower-bound ideas from the x264 experiments, implemented against wmedia's own scalar reference.

## Measurements

| Setting | Encode fps | Process fps | Process cycles | Faster pairs | Earlier encode screen |
|---|---:|---:|---:|---:|---:|
| mac-dev3 Recording | +4.40% | +3.35% | -6.90% | 20/24 | +7.42% |
| mac-dev3 Live | +13.99% | +11.61% | -10.92% | 20/24 | +13.65% |
| SAD Recording | +1.46% | +0.23% | -0.85% | 14/24 | -0.21% |
| live-refined | -1.83% | -0.76% | +0.43% | 11/24 | +3.33% |
| mac-dev3 ZeroLatency | +6.48% | +4.79% | -1.40% | 18/24 | -4.61% |
| zero-fast | -4.14% | -3.97% | +0.49% | 9/24 | +0.86% |

All percentages compare the candidate with the merge. Positive fps and negative cycles are favorable. The main run used a dedicated pass after compilation finished. The earlier screen used the same four-pair protocol. Some of those runs overlapped other validation. The short clips show substantial scheduling noise. Treat sign changes between runs and small differences as inconclusive. ZeroLatency has no B pictures and these presets do not enable the three-way intra SATD search.

Live and Recording with mac-dev3 improved in both passes. The largest repeatable gains came from camera and game inputs. The Recording screen1080 point slowed by 15.52% in the main run despite a 0.07% reduction in cycles. A [ten-pair follow-up](follow.csv) measured +2.38% encode fps and −1.12% cycles, with seven wins. The table keeps the original result. There is no clear benefit for this screen input or for either Windows-specific preset.

[Per-input results and hashes](summary.csv) · [Measured pairs](pairs.csv)

The [six I420 inputs](../mac_protocol.md) match the published SHA-256 digests. Each has 120 frames replayed at 60 Hz. All 36 settings and input combinations produced identical Annex B digests across builds. For each combination a separate candidate run with `--verify` matched the timed stream. FFmpeg N-121656-g222127418b decoded all 4,320 frames with `-xerror -err_detect explode`. Decoded I420 lengths matched the inputs and hashes matched the encoder reconstructions. This is a short-clip implementation comparison, with no BD-rate or native capture claim.

## Reproduction

Windows, Core i5-13400F, CPU affinity 0x550, Rust 1.95.0 MSVC. Build each revision with `RUSTFLAGS=-C target-cpu=native`, `CARGO_PROFILE_RELEASE_LTO=thin`, `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1` and `cargo build --release --locked -p wmedia_bench --features rayon --bin wmedia_bench`. Use four workers and four slices. Start with no `WMEDIA_BENCH_*` overrides. Run `wmedia_bench --track MODE TOOLS POINT HEIGHT 120 INPUT.yuv` with the default GOP. Recording uses CRF 27, Live and ZeroLatency use 4 Mbps at 720p or 8 Mbps at 1080p.

| CSV setting | Mode and tools | Overrides |
|---|---|---|
| recording, live, zero | Matching entry from [mac-dev3](../../presets/mac-dev3.json) | Set each option with the `WMEDIA_BENCH_` prefix |
| split | recording aq-tree-b-rdo-angles | `WMEDIA_BENCH_B_PARTITION=8` and `WMEDIA_BENCH_INTRA_SATD=1` |
| winlive | live live-refined | None |
| winzero | zero zero-fast | None |

Discard one warm-up pair, alternate AB/BA for four pairs, take the median ratio at each input, then the equal-weight geometric mean of six ratios. Encode fps is 120 divided by the sum of the frame `encode_ns` values converted to seconds. Process fps includes startup and I/O. Cycles come from Windows QueryProcessCycleTime. The win count uses encode fps.

In a separate portable release Criterion run on the same affinity mask, three independent AVX2 8×8 costs took 57.34 ns and the shared calculation took 13.97 ns. The scalar three-way calculation took 136.00 ns. Quadrant RMS took 57.69 ns scalar and 9.90 ns AVX2. Run `cargo bench --locked -p wmedia_dsp --bench h264 -- 'intra8|scaled_rms' --warm-up-time 0.3 --measurement-time 1 --sample-size 30 --noplot`. These measurements describe individual kernels.

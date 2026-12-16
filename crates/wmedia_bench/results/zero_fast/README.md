# ZeroLatency fast motion on Windows

These are historical results. For the current preset see [the updated measurements](../zero_rows/README.md). To reproduce the original boundaries in Rust set `leading_rows = false` on `Tuning::zero_fast()`.

The optional `zero-fast` preset adds `motion.coherent_motion` to [zero-realtime](../zero_realtime/README.md). It uses a nonzero motion vector only when the three touching neighbours agree, the inferred skip vector equals the predictor, the complete 16×16 block is visible and its mean absolute luma error is no higher than the capped search price. This shortcut selects the vector while preserving chroma and residual coding. The encoder uses one policy across all inputs and bitrates. The enlarged camera clips and game clips informed development. The movie check was excluded from parameter selection.

The shared implementation retains fractional P_Skip pixels for the current macroblock even after a failed skip. Projected search reads the SIMD costs in half-pixel-first order with a checked fallback at the motion limits. AVX2 processes two staggered lines per vector. In a single local Criterion run, 13-position axial cost went from 95.1 to 87.8 ns and 9-position cross cost from 76.9 to 69.7 ns. These are kernel timings.

## OpenH264 2.7.0

Four workers, four independent CAVLC slices, ABR, one reference, no drops or reordering. See [protocol](../tracks_protocol.md) and [input hashes](../mac_protocol.md). The [quality sweep](quality.csv) reused verified OpenH264 scores. All 144 [timed streams](timed.csv) matched the independently decoded hashes. The candidate reconstructions also matched FFmpeg byte for byte. The [point report](summary.csv) includes measured bitrate and absolute score changes.

Each quality column gives BD-rate against OpenH264, with lower values favourable. Speed columns list candidate throughput as a percentage of OpenH264 for each rate in ascending order. Rates are 1, 2, 4, 8 Mbps at 720p and twice those at 1080p. Each speed is the ratio of three-run medians.

| Input | PSNR | SSIM dB | VMAF | Process speed % | Encode-only speed % |
|---|---:|---:|---:|---|---|
| camera1080 | +2.76% | +8.16% | -4.98% | 106.4, 100.9, 105.0, 104.6 | 90.0, 88.7, 94.9, 96.0 |
| camera720 | +2.05% | +2.74% | -2.75% | 101.4, 95.5, 99.6, 91.9 | 70.8, 70.2, 74.8, 74.4 |
| game1080 | -17.26% | -18.09% | -20.44% | 95.8, 104.1, 105.6, 112.5 | 70.6, 83.2, 93.6, 100.1 |
| game720 | -36.58% | -39.33% | -34.33% | 111.0, 109.3, 114.6, 108.2 | 77.5, 76.0, 87.2, 84.8 |
| screen1080 | -33.70% | -32.55% | -33.71% | 208.6, 189.7, 185.9, 177.3 | 234.2, 201.9, 195.4, 164.9 |
| screen720 | -30.45% | -29.76% | -28.73% | 179.0, 181.1, 192.0, 177.0 | 141.9, 160.9, 151.6, 141.6 |

The candidate won 20/24 points on process speed and 9/24 on encode-only speed. 23/24 met both 60 fps and 95% relative process throughput. All 18 quality curves meet the +10% limit. The reference still leads on camera PSNR and SSIM. At game1080 16 Mbps the candidate spent 3.21% more actual bits for 0.11 more VMAF. At game720 8 Mbps the increase was 5.77% for 1.88 more VMAF, above the 5% review preference.

## Isolating the speed changes

[Rotating order](paired.csv) at the highest target rates, three runs per version, median encode-only fps. Before uses the previous native zero-realtime executable. Exact uses the current executable with zero-realtime. Fast uses the current executable with zero-fast. Change compares Fast with Before. The OpenH264 column comes from the separate comparison above. Single runs at the remaining points checked that the exact path reproduced all 24 previous zero-realtime hashes.

| Input | Mbps | Before | Exact | Fast | Change | OpenH264 |
|---|---:|---:|---:|---:|---:|---:|
| camera720 | 8 | 348.1 | 366.3 | 373.5 | +7.3% | 493.2 |
| camera1080 | 16 | 169.3 | 180.1 | 181.3 | +7.1% | 185.6 |
| game720 | 8 | 415.1 | 435.0 | 536.8 | +29.3% | 632.8 |
| game1080 | 16 | 190.1 | 200.3 | 241.1 | +26.8% | 239.8 |

[BD-rate against zero-realtime](prior.csv) isolates the quality tradeoff of enabling the shortcut.

| Input | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| camera1080 | +0.11% | +0.41% | -0.52% |
| camera720 | +1.25% | +1.32% | +0.87% |
| game1080 | +1.12% | +1.07% | -0.60% |
| game720 | +0.87% | +1.18% | +0.16% |
| screen1080 | +0.20% | +0.20% | +0.21% |
| screen720 | -0.03% | -0.02% | -0.04% |

The [additional movie check](film.csv) used the same 719 frames at 1920×804 and 24000/1001 Hz as the [previous measurement](../zero_realtime/film.csv). Zero-fast measured 7.925 Mbps and 95.134 VMAF at an 8 Mbps target. The previous policy measured 7.947 Mbps and 95.246 VMAF. OpenH264 measured 7.860 Mbps and 94.394 VMAF. One operating point cannot establish a curve.

## Reproduction

Follow the [Windows setup](../zero_realtime/README.md#reproduction) on an i5-13400F with affinity 0xFFF, a native Rust release, thin LTO and one codegen unit. Use the [external driver](../../tools/openh264.cpp) linked to the MSVC Release build with NASM and AVX2. Change `--tools zero-realtime` to `--tools zero-fast` for quality and confirm. Run `tools/report.py` with `--point-deltas`. Regenerate the second curve table with `target/release/examples/track_bd.exe prior.csv`. Run `cargo bench --locked -p wmedia_dsp --bench h264 -- '(axial_batch|cross_batch)$' --sample-size 30 --warm-up-time 0.3 --measurement-time 1 --noplot` for the kernels.

# P2.2 coding tools

The four optional tools substantially reduced the gap to the original x264 control. The single-threaded scalar implementation remains too slow for live 720p60 gaming on this machine. The existing constructors keep the integer CAVLC path. Use [the explicit configuration](../../wmedia_h264_enc/README.md#optional-coding-tools) to opt in.

## Rate and quality

The table gives BD-rate relative to the same [x264 veryfast zerolatency Baseline measurements](p21_real.csv) used in P2.1. All three clips use QPs 18, 24, 30, 36 and 42. The new encoder uses Main profile CABAC. The profile difference isolates progress against a fixed reference. It does not establish matched-speed or matched-profile performance. The VMAF values near 100 on the game clip also make the transformed curve sensitive to small differences.

| Input | P2.1 PSNR | P2.2 PSNR | P2.2 SSIM | P2.2 VMAF |
|---|---:|---:|---:|---:|
| Foreman | +139.931% | +17.861% | +8.051% | +17.758% |
| SuperTux | +184.049% | +25.090% | +18.609% | +29.041% |
| VisualEditor | n/a | +16.750% | +14.032% | +14.049% |

A second integration using the two wmedia curves directly gives −50.211% PSNR BD-rate on Foreman and −55.595% on SuperTux. Each comparison uses its own overlapping quality range. The original VisualEditor curve is non-monotone. The narrower P2.1 supplemental range is excluded.

## Tool costs

Each row adds one tool to the previous configuration. Cells show **kbit/s · PSNR in dB · fps** at slice QP 30. Single runs include other local test activity. Use timing as a diagnostic only. In particular the small throughput differences between modes and AQ need controlled repetitions.

| Configuration | Foreman CIF | SuperTux 720p | VisualEditor 1080×708 |
|---|---:|---:|---:|
| baseline | 1,228 · 36.59 · 616 | 6,649 · 38.13 · 87 | 354 · 41.94 · 213 |
| cabac | 1,084 · 36.59 · 457 | 5,691 · 38.13 · 46 | 292 · 41.94 · 178 |
| subpel | 736 · 37.35 · 64 | 3,931 · 39.24 · 15 | 282 · 42.03 · 56 |
| modes | 597 · 36.98 · 57 | 3,040 · 38.80 · 10 | 231 · 41.59 · 38 |
| aq | 605 · 36.92 · 52 | 3,059 · 38.84 · 10 | 227 · 41.57 · 43 |

A separate sequential repeat on the final build with other local benchmark jobs stopped measured 71.177 fps for baseline and 10.818 fps for all tools on SuperTux at QP 30. Both streams matched their corresponding stage run byte for byte. The change in baseline timing between runs also warrants profiling the opt-out path.

- CABAC produced identical visible reconstruction to the baseline for all five shared probes. The baseline Foreman QP 30 stream remained byte-identical after the four stages.
- The largest throughput drop on camera and screen content came with fractional motion search. Profile interpolation, candidate scoring and entropy coding before selecting SIMD kernels.
- The first mode selection trial increased screen bitrate at QP 42 to 304.478 kbit/s. Requiring a larger advantage for intra and comparing the coding cost of weak residuals reduced this to 104.330 kbit/s. At that QP the modes row lost 1.15 dB against subpel. With all tools, P pictures took 27,850 bytes at QP 36 and 19,711 at 42. The [previous reversal](p21_review.md#real-footage) disappeared on this input.
- Unweighted variance centering cost 1.88 dB on screen content at QP 30 versus modes. Weighting the log variance by activity reduced this loss to 0.015 dB. AQ also increased the game and camera rates slightly and lowered Foreman VMAF from 92.72 to 92.61. Keep the switch available for per-workload evaluation.

## Reproduction

Use the [P2.1 inputs, hashes and conversion commands](p21_review.md#reproduction) and the [probe and sweep commands](../README.md#coding-tool-probes). The [35 measurements](p22_tools.csv) use Apple M1 macOS aarch64, rustc 1.98.1 release, one encoder thread, 30 fps, GOP 60 and FFmpeg 7.1.1 with libvmaf. The baseline, CABAC, subpel and modes probes were run at the corresponding development stage. The final AQ sweep used all four tools. Each probe compares every visible decoded I420 byte against the encoder reconstruction. Use the [benchmark integration method](../README.md#default-intra-only-measurement-protocol) on the five AQ rows per input and the corresponding five x264 control rows. The external tools are separate processes.

## Continuous CBR

Replay Foreman with `soak` and the `aq` setting for 9,000 frames. Use the [same budget and switching protocol](p21_review.md#continuous-cbr) as P2.1. All 264 overlapping ten-second windows were within ±5% of the stage target. Every access unit fit the independent VBV balance. Timestamps and IDR placement matched the input schedule. FFmpeg decoded the complete stream to the same visible bytes. See the [per-second data](p22_soak.csv).

| Target in bit/s | Stage mean | Mean excluding filler | Last 10 seconds | Minimum credit in bits |
|---:|---:|---:|---:|---:|
| 1,500,000 | 1,511,404.9 | 1,510,989.1 | 1,500,624.8 | 543,672 |
| 750,000 | 752,966.5 | 752,966.5 | 749,932.0 | 228,960 |
| 500,000 | 500,484.4 | 500,484.4 | 501,012.0 | 296,493 |
| 1,200,000 | 1,195,654.1 | 1,195,654.1 | 1,199,984.8 | 315,608 |

# Motion search and Live target use on Apple M1

[mac-dev2](dev2.md) · [P inter trellis](trellis.md) · [Paired quality checks](../../README.md#quality-at-common-bitrates)

## Stop fewer searches early

The full-pixel search can stop when its cost falls below a threshold proportional to the block area and motion bit price. The same limit can suppress fractional refinement and the later prediction contest. `SEARCH=4,16,180` changes only the divisor of this threshold, from 5 to 16 before slice-specific adjustments. Keep four diamond iterations and the partition threshold of 180. For Recording, also enable the P inter trellis on both transform sizes.

The [protocol](../tracks_protocol.md) compares Live to veryfast and Recording to medium. Values below are median BD-rates against the same pinned controls. Percentages use measured stream rates. Each count requires all three metrics at or below +10%. These are quality checks only.

| Inputs | Mode and settings | PSNR | SSIM dB | VMAF | Passed |
|---|---|---:|---:|---:|---:|
| Main | Live mac-dev2 | −6.08% | +2.33% | −13.15% | 20/31 |
| | Live with tighter search | −6.06% | +0.22% | −13.69% | 20/31 |
| | Recording mac-dev2 | +12.12% | +26.80% | +15.06% | 2/31 |
| | Recording with trellis | +11.84% | +23.67% | +13.94% | 2/31 |
| | Recording with trellis and tighter search | +11.34% | +19.64% | +12.50% | 4/31 |
| Motion | Live mac-dev2 | +28.20% | +24.06% | +20.95% | 1/4 |
| | Live with tighter search | +28.36% | +24.25% | +21.42% | 1/4 |
| | Recording mac-dev2 | +25.34% | +21.10% | +34.12% | 0/4 |
| | Recording with trellis | +22.73% | +14.60% | +26.60% | 0/4 |
| | Recording with trellis and tighter search | +22.58% | +14.02% | +26.03% | 0/4 |

* Recording improved all three BD-rates on every main and motion clip compared with mac-dev2. Mini Metro and Quizknock crossed the gate. Against trellis alone the median paired SSIM change was −3.35 percentage points on the main set and −0.16 on motion. Most of the motion gain came from quantization.
* Live improved SSIM BD-rate on 30 of 31 main clips and one of four motion clips. At equal requested rates the main sweep gained 0.050 dB PSNR, 0.076 dB SSIM and 0.068 VMAF points on average. SSIM rose at 119 of 125 points, fell at five and held at one. At equal measured rates the median per-clip SSIM change was +0.066 dB on the main set and −0.001 dB on motion.

## Weight each work equally

Compare the tighter search builds directly with mac-dev2 using [`quality_delta.py --by-content`](../../README.md#quality-at-common-bitrates). The Recording build also includes both trellises. Average each work's windows and resolutions before taking medians. Positive deltas favour the candidate at the same measured stream rate. Counts in parentheses give the number of works with a strictly positive difference.

| Mode | Set | Works | PSNR dB | SSIM dB | VMAF |
|---|---|---:|---:|---:|---:|
| Live | Main | 26 | +0.039 (24) | +0.066 (25) | +0.042 (24) |
| Live | Motion | 3 | −0.001 (1) | −0.001 (1) | −0.013 (0) |
| Recording | Main | 26 | +0.164 (26) | +0.181 (26) | +0.355 (26) |
| Recording | Motion | 3 | +0.083 (3) | +0.104 (3) | +0.264 (3) |

Omitting any one work from the main set puts Recording's median SSIM gain between 0.168 and 0.194 dB. Live's gains on the main set did not carry over to the motion supplement. These development comparisons reuse the same sources for selection and measurement.

## A rate-control trade-off

One experimental Live policy applied a further −3 QP to every IDR and raised the minimum nominal feedback QP from the cold start value minus two to that value plus one. Keep the first nominal QP, packet limits and search settings unchanged. This trial used the same inputs and controls as the tighter Live search above.

On the main set it gained both Dream windows and Manifold Garden, reaching 23/31. Median SSIM increased 0.268 dB over shared log-bitrate intervals. At the **requested** rates, mean delivered rate fell from 63.59% to 59.09% of target. Mean changes were −0.304 dB PSNR, −0.134 dB SSIM and −0.416 VMAF points. Only 57/125 points improved on SSIM. All three BD-rates regressed on all four motion clips. Median SSIM BD-rate rose from +24.25% to +35.73% and the pass count stayed at 1/4. Keep this fixed floor out of the preset. Track utilization and quality at each requested rate alongside BD-rate when changing feedback.

## Reproduction

Use the [mac-dev2 procedure](dev2.md#reproduction) with the locked regression and development clips and the separate motion manifest. Keep the 500 kbps Mini Metro extension. Add `WMEDIA_BENCH_SEARCH=4,16,180` to the candidate environment. For Recording also set `WMEDIA_BENCH_INTER8_RATE=16` and `WMEDIA_BENCH_INTER4_TRELLIS=1`. The search comparison covers 141 Live and 140 Recording candidate streams, 49,080 pictures in total. Each metric triple came from a verified decode or the identical bitstream hash on the same input. The extra Live floor experiment used a scratch build. No validation or final test input entered these runs.

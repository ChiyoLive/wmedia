# Matched I/P results on Apple M1

The [one-worker protocol](protocol.md) isolates single-slice coding. Use wmedia `a0e8a68`, the pinned rusty_h264 0.17.4, OpenH264 2.7.0 and the x264 veryfast CLI. The ten regression and development clips were camera720, game1080, screen720, ananta, cdef-dance, exvs, freedoom, zero-ad, ikiru and shaka-driving. This diagnostic predates the [three newer candidates](m1.md).

## Four fixed QPs

All 360 encodes completed. Values are medians of ten clip BD-rates relative to x264 within profile. Lower is better. The final column is median wall fps from a separate guarded QP 34 run. All 20 profile and clip groups replayed their verified hashes.

| Profile | Encoder | PSNR | SSIM dB | VMAF | fps |
|---|---|---:|---:|---:|---:|
| Baseline | x264 | — | — | — | 108.18 |
| Baseline | OpenH264 | +13.17% | +13.02% | +15.38% | 134.73 |
| Baseline | rusty-fast | +40.90% | +42.68% | +32.11% | 140.01 |
| Baseline | wmedia | +34.49% | +33.26% | +33.60% | 137.71 |
| Baseline | wmedia-v1 | +29.84% | +27.72% | +31.25% | 86.40 |
| High | x264 | — | — | — | 99.67 |
| High | rusty-fast | +46.97% | +53.33% | +31.00% | 91.76 |
| High | rusty-balanced | +15.56% | +18.38% | +15.22% | 50.43 |
| High | wmedia | +13.64% | +17.07% | +5.55% | 129.80 |

## Direct comparison

Each cell reports the median rate difference for plain wmedia against the named encoder, followed by the number of clips where wmedia needs fewer bits. Recompute each pair with `track_bd --full-precision` using the two actual rate curves on their own common quality interval. Subtracting the medians above would give a different answer.

Use `ipreport.py` on the same quality files with `--reference openh264`, `--reference rusty-fast` or `--reference rusty-balanced`. Select `engine=wmedia` and `rc=qp` and group by profile. The tool checks the complete input before filtering unsupported profiles.

| Profile | Direct reference | PSNR | SSIM dB | VMAF |
|---|---|---:|---:|---:|
| Baseline | OpenH264 | +18.19% (0/10) | +18.09% (0/10) | +14.73% (0/10) |
| Baseline | rusty-fast | −3.35% (7/10) | +0.22% (5/10) | +3.77% (4/10) |
| High | rusty-fast | −20.83% (9/10) | −16.72% (9/10) | −17.67% (9/10) |
| High | rusty-balanced | +3.39% (4/10) | +9.54% (2/10) | −8.12% (7/10) |

At QP 34, High wmedia was faster on all ten clips against Balanced. Its SSIM gap ranged from −14.89% on screen720 to +17.62% on EXVS. OpenH264 remains a useful Baseline coding reference. These results do not measure B pictures, lookahead or the speed of an entire product ladder.

## Four ABR targets

Of 360 requested encodes, 350 completed. The one-second budget check below applies to completed streams. Failed streams are listed separately and invalidate the clip curve. All ten failures were on EXVS or Zero AD. Medians against x264 include only complete curves, even if an external controller exceeded the diagnostic budget.

| Profile | Encoder | Completed | Over budget | Curves | PSNR | SSIM dB | VMAF |
|---|---|---:|---:|---:|---:|---:|---:|
| Baseline | x264 | 40 | 0 | 10 | — | — | — |
| Baseline | OpenH264 | 40 | 4 | 10 | +15.25% | +12.85% | +12.60% |
| Baseline | rusty-fast | 40 | 9 | 10 | +41.51% | +36.53% | +29.31% |
| Baseline | wmedia | 37 | 0 | 8 | +23.31% | +20.47% | +20.52% |
| Baseline | wmedia-v1 | 36 | 0 | 8 | +19.35% | +14.28% | +11.21% |
| High | x264 | 40 | 0 | 10 | — | — | — |
| High | rusty-balanced | 40 | 7 | 10 | +17.23% | +14.43% | +17.88% |
| High | rusty-fast | 40 | 6 | 10 | +35.99% | +35.24% | +20.91% |
| High | wmedia | 37 | 0 | 8 | +3.88% | +10.71% | −4.36% |

The ABR columns use different clip counts and controllers. Keep fixed QP as the common diagnostic. Use the four-slice presets and full speed gates for product decisions.

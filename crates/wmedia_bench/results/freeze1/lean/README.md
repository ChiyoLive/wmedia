# C. Full confirmation of mac-lean

**Advance Live only.** Both simplifications preserved the existing quality passes. ZeroLatency lost camera720 on the first speed sweep. The [selection rule](../ablation/README.md#simplification-proposed-for-full-confirmation) keeps that failure even though its repeat passed. No replacement is proposed.

| Mode | Overrides | Fixed both | Platform both | Development both | Eligible for validation |
|---|---:|---:|---:|---:|---|
| ZeroLatency mac-v1 | 12 | 6/6 | 1/4 | 11/21 | Yes |
| ZeroLatency mac-lean | 11 | 5/6 | 1/4 | 11/21 | No |
| Live mac-v1 | 24 | 6/6 | 2/4 | 11/21 | Yes |
| Live mac-lean | 21 | 6/6 | 2/4 | 11/21 | Yes |

## Curves and integrity

[Scorecard](scorecard.csv) · [Complete quality table](quality.csv) · [BD-rates](curves.csv) · [Candidate extension](extension.csv) · [Failures](failures.csv) · [Baseline](../baseline/README.md)

The settings were fixed at `6d3e3c1` before confirmation. We kept all 249 reference rows from mac-v1, including the 0.5 Mbps Mini Metro point. All 242 successful candidate streams passed independent FFmpeg reconstruction and the packet budget. Neither mode lost a measurable curve or introduced an encoding failure. All previously passing quality triples stayed within the limits and none of the previous misses became passes.

- Removing COARSE changed 11 of 115 comparable ZeroLatency streams. It recovered two points. Dream 590p at 1 Mbps now completes, giving a four-point SSIM penalty of +59.686%. EXVS at 4 Mbps now completes but still fails at 2 Mbps. Dream 1080p remains out of range at all four rates. Zero AD still fails at 2 and 4 Mbps. All 117 successful stream hashes and measurements matched the prior removal screen. The largest increase among comparable metrics was +1.320 percentage points in game720 VMAF BD-rate.
- Jointly removing B_PARTITION, REPEAT_FEEDBACK and ZERO_MVD_QP changed 88 of 125 Live streams. Camera720 and camera1080 SSIM penalties are +9.478% and +9.411%. The largest increases over the baseline were Dream 590p SSIM at +1.174 percentage points and EXVS SSIM at +1.158. EXVS still passed at +6.758%. The set of fully passing inputs matched mac-v1 in every group.

## Paired timing and repeats

[First summary](timing-summary.csv) · [Processes](timing.csv) · [Load](timing-load.csv) · [Repeat summary](repeat-summary.csv) · [Processes](repeat.csv) · [Load](repeat-load.csv)

We kept 242 first groups and 106 independent repeats. The guard recorded one preflight timeout and discarded 19 and 16 attempts respectively. The 2,088 accepted processes met the load and ordering checks. Each deterministic stream matched its verified hash. Extremes below are across point medians on both sweeps. The fractions count measured points. The scorecard retains any missing points as failures.

| Group | Mode | First | Repeat | Min fps | Min vs control | Max CPU s/s | Max RSS MiB | Max p99 ms |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Fixed | ZeroLatency | 23/24 | 24/24 | 204.324 | 91.815% | 0.917 | 19.328 | 8.847 |
| Fixed | Live | 24/24 | 24/24 | 109.070 | 109.220% | 1.697 | 59.250 | 115.674 |
| Platform | ZeroLatency | 11/12 | 4/4 | 253.153 | 92.599% | 0.342 | 19.234 | 11.301 |
| Platform | Live | 16/16 | 4/4 | 105.916 | 124.965% | 0.864 | 81.547 | 145.051 |
| Development | ZeroLatency | 70/81 | 19/26 | 179.617 | 71.489% | 1.055 | 29.250 | 11.828 |
| Development | Live | 85/85 | 24/24 | 99.485 | 95.105% | 1.874 | 79.484 | 144.667 |

Three ZeroLatency points changed decision, all from miss to pass. The first results remain failures.

| Input | Mbps | First relative speed | Repeat relative speed |
|---|---:|---:|---:|
| camera720 | 4 | 91.815% | 97.327% |
| Circus 1080p | 8 | 92.599% | 98.404% |
| Ananta | 16 | 94.795% | 95.888% |

At camera720 4 Mbps the candidate produced the same bytes as mac-v1. It ran at 425.519 and 463.776 fps. The two measurements do not establish that the removal caused the slowdown. The narrowest Live result was CDEF Dance at 4 Mbps, with 97.637% and 95.105% of x264 speed. Two of three repeat pairs passed.

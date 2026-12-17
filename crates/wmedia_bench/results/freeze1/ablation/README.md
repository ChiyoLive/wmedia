# C. Removing frozen options

## Quality

The [plan](../ablation-plan.md) covers the nominal ladders and the Live Mini Metro extension. All 6,732 attempted encodes are in [screens.csv](screens.csv). We decoded 3,673 new streams with FFmpeg. Another 2,899 had the same SHA-256 as a previously decoded stream on the same clip. The remaining 160 include 72 unsupported-size errors on ZeroLatency Dream 1080p, 85 ZeroLatency credit failures and three Live credit failures without overrides. Screen status is separate from the full reconstruction verification required for a finalist.

The [1,674 comparisons](curves.csv) include 1,565 measurable metric triples, 73 with a failed point and 36 affected by the two duplicate OpenH264 curves. The common Mini Metro extension sufficed for all Live variants. No disjoint quality ranges remained.

The [impact table](impact.csv) counts lost clips separately from gained clips. A positive increase is a regression in BD-rate, measured in percentage points relative to the mac-v1 comparison with the same external control. Each extreme considers all three metrics and all sources with a measurable triple in both variants. Changed hashes count only points completed by both candidates. The separate failure columns cover all other points.

| Removal | Fixed | Platform | Dev | New failed points | Recovered points | Largest BD-rate increase |
|---|---:|---:|---:|---:|---:|---:|
| ZeroLatency baseline, no removal | 6/6 | 2/4 | 13/21 | — | — | — |
| ABR | 5/6 | 1/4 | 13/21 | 0 | 2 | 12.04 pp |
| COARSE | 6/6 | 2/4 | 13/21 | 0 | 2 | 1.32 pp |
| FAST_SEARCH_QP | 6/6 | 2/4 | 15/21 | 0 | 1 | 2.74 pp |
| PARTITION_PROBE + FAST_SEARCH_QP | 6/6 | 2/4 | 15/21 | 0 | 1 | 1.06 pp |
| All 12 ZeroLatency overrides | 3/6 | 0/4 | 11/21 | 2 | 2 | 24.35 pp |
| Live baseline, no removal | 6/6 | 2/4 | 11/21 | — | — | — |
| LIVE_STARTUP | 6/6 | 2/4 | 10/21 | 0 | 0 | 9.18 pp |
| INTRA_PROBE | 6/6 | 2/4 | 11/21 | 0 | 0 | 66.01 pp |
| REPEAT_FEEDBACK + LIVE_STILL_MISSES | 6/6 | 2/4 | 11/21 | 0 | 0 | 1.06 pp |
| Six scene and cadence overrides together | 6/6 | 1/4 | 10/21 | 0 | 0 | 65.83 pp |
| All 24 Live overrides | 3/6 | 0/4 | 7/21 | 3 | 0 | 70.31 pp |

Seven of 18 ZeroLatency and nine of 36 Live removals preserved every previous quality pass and measurable curve with no new missing points. The table also includes rejected cases. Removing INTRA_PROBE left the development pass count unchanged but exchanged EXVS for Pac-Man 256. On Dream 1080p its SSIM penalty increased by 66.01 percentage points. No Live omission gained a development pass while retaining all existing passes.

## Interactions

The [factorial contrasts](interactions.csv) use the two individual removals and their joint removal at the same target rate. All four outcomes, including mac-v1, must exist. The file retains missing comparisons. The actual rates can differ, so the contrasts diagnose interactions without replacing the BD-rate comparison.

| ZeroLatency game1080, 8 Mbps | Actual kbps | SSIM dB | Change vs mac-v1 |
|---|---:|---:|---:|
| mac-v1 | 8468.648 | 16.6276 | — |
| Remove PARTITION_PROBE | 8495.332 | 16.7123 | +0.0847 |
| Remove FAST_SEARCH_QP | 8463.716 | 16.3249 | −0.3027 |
| Remove both | 8462.652 | 16.6410 | +0.0134 |

The two separate changes sum to −0.2180 dB. The joint measurement is 0.2313 dB above that prediction. The rate interaction is −0.327%. The joint removal gives the same two additional development quality passes as removing FAST_SEARCH_QP alone, Freedoom and Manifold Garden.

In Live, removing PAIRED_RMS and PAIRED_SEARCH_QP on Freedoom at 2 Mbps has an interaction of −0.293 dB SSIM, −3.034 VMAF and −0.780% rate. On Ananta at 16 Mbps the MOTION_FLOOR and LIVE_MOTION_RUN contrast reaches +0.958 dB with a −5.365% rate interaction. REPEAT_FEEDBACK and LIVE_STILL_MISSES show zero interaction at all 125 measured points. They changed disjoint sets of eight and two streams in this corpus.

## Paired costs

All 54 removals ran at the same 17 operating points in fresh AB, BA, AB processes, alternating mac-v1 with the removal. Both hashes had to match the quality study. We retained 918 complete groups. The load guard discarded 48 busy attempts and recorded 23 preflight timeouts. The highest accepted load estimates in cores were 0.7998 at preflight, 0.9286 across a group and 1.4962 in a single process.

[Paired summary](pairs-summary.csv) · [Processes](pairs.csv) · [Load](pairs-load.csv)

The table shows the median and minimum of 17 per-point changes in process throughput. The CPU and p99 columns are also medians of per-point changes. A positive sign means more throughput, more CPU time or more latency respectively. Short process measurements are sensitive to order and machine state. Do not interpret changes of a few tenths of a percent as evidence of an improvement.

| Mode | Removed | Median fps change | Worst fps change | CPU time | p99 |
|---|---|---:|---:|---:|---:|
| ZeroLatency | COARSE | +0.34% | −1.82% | −0.14% | −0.41% |
| ZeroLatency | FAST_SEARCH_QP | −4.94% | −24.61% | +8.23% | −0.20% |
| ZeroLatency | PARTITION_PROBE | −3.46% | −9.94% | +4.11% | +0.05% |
| ZeroLatency | PARTITION_PROBE + FAST_SEARCH_QP | −9.16% | −23.88% | +11.86% | −0.32% |
| Live | B_PARTITION | +2.16% | −0.95% | −2.51% | −1.89% |
| Live | OVERLAP | −2.68% | −4.27% | −0.07% | +1.61% |
| Live | REPEAT_FEEDBACK | +0.39% | −5.70% | −0.21% | −0.55% |
| Live | ZERO_MVD_QP | +0.36% | −0.36% | −0.40% | −0.76% |

The two ZeroLatency quality gains from removing search tiers came with a speed cost. At camera720 4 Mbps the joint removal lowered throughput by 10.79%, where the external baseline had less than one percentage point to spare on the first sweep. Disabling Live OVERLAP produced identical streams but slowed CDEF Dance by 2.85% and 3.17% at 8 and 16 Mbps.

### Low-rate and infrequent changes

The [additional checks](../supplement-plan.md) followed the initial quality screens. We measured all 34 eligible changes outside the original sample, with six attempts discarded under load. These [timings](supplement/pairs-summary.csv), [processes](supplement/pairs.csv) and [load records](supplement/pairs-load.csv) are independent of the external acceptance runs.

- Disabling COARSE changed 11 previously successful ZeroLatency streams and recovered Dream 590p at 1 Mbps and EXVS at 4 Mbps. Throughput changed by a median +4.49% across the ten extra comparable points. Game720 at 1 Mbps improved by 28.95% and Shaka Driving at 2 Mbps by 26.66%. This screen cannot compare throughput where the original encode failed.
- Removing LIVE_STILL_MISSES changed only Zero AD at 2 and 4 Mbps. At 2 Mbps throughput fell by 19.91% and CPU cost rose by 25.79%. The primary 17-point sample would have missed it. Disabling REPEAT_FEEDBACK as well still cost 19.71% there.
- Disabling REPEAT_FEEDBACK alone affected four EXVS and four Pac-Man 256 points. Throughput fell by 5.73% at worst on EXVS at 16 Mbps. The largest SSIM increase was 1.063 percentage points on EXVS, which still passed quality.
- Removing VBV_SKIP changed none of the 125 standard Live streams. At [half the first nominal bitrate](supplement/credit.csv) both versions completed 26 identical streams and both failed on EXVS. Only mac-v1 completed Shaka Apex, Shaka Driving, Pac-Man 256 and Zero AD. We retained the option. The lower rates are diagnostics outside the main ladder and do not improve or reduce any gate count.

## Simplification proposed for full confirmation

The [mac-lean preset](../../../presets/mac-lean.json) has SHA-256 `443e04050fc6a5640a2568ca190bb40da189c2b477830cbc8a5d85a24aeadc97`. No values, codec defaults, input-specific thresholds or tool strings change. This is the sole additional proposal for each mode.

- ZeroLatency removes COARSE, leaving 11 overrides. Its screen recovered two points without losing any quality pass. Require exact replay of every successful screened stream.
- Live removes B_PARTITION, REPEAT_FEEDBACK and ZERO_MVD_QP, leaving 21 overrides. Each preserved the prior quality passes individually. The first reduced CPU cost. The other two remove extra decisions at limited quality cost in these screens. The joint outcome is unknown and will be measured on the entire ladder. Keep OVERLAP, LIVE_STILL_MISSES and VBV_SKIP in view of the measured regressions above.

Before admitting either proposal to validation, run the [baseline procedure](../README.md#timing-and-audit-procedure) against the identical external control rows. Use `--side candidate --preset mac-lean`, the Mini Metro extension for Live, and `join_quality.py --controls` with the baseline quality table. Require all original fixed gates, no newly failed encodes or missing curves, all prior quality passes and no lost full passes across development and platform. Keep every rejection. No alternate combination will be chosen in response to a failed confirmation.

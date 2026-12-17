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

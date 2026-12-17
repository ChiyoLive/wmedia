# D. One frozen comparison on the eight validation sources

**ZeroLatency passed two sources. Live passed one with each preset.** Only Debugging passed across all three configurations. The original six regressions were insufficient to establish generalization. The [plan](../validation-plan.md) at `e40db50` fixed the exact candidates, binary hashes, points, controls and repeat policy before opening validation. The [ZeroLatency simplification](../lean/README.md) did not qualify. We did not run Recording or access the six final test clips.

| Candidate | Completed encodes | Quality passes | Speed passes by point | All speed points by clip | Joint passes |
|---|---:|---:|---:|---:|---:|
| ZeroLatency mac-v1 | 27/32 | 5/8 | 16/32 | 2/8 | 2/8 |
| Live mac-v1 | 32/32 | 1/8 | 27/32 | 5/8 | 1/8 |
| Live mac-lean | 32/32 | 1/8 | 28/32 | 5/8 | 1/8 |

Each joint pass requires all four encodes, verified reconstruction, the one-second ABR budget, all three BD-rates ≤ +10% and all four speed points including required repeats. Each speed group must achieve ≥60 fps and ≥95% of the reference process median. Every missing encode counts as a failed quality curve and a failed speed point. Thresholds apply before rounding. The controls differ by mode.

## Inputs and coverage

The eight works have eight content IDs. We checked the original file and pixel hashes against the [lock](../../../datasets/wmedia-bench.lock.csv). No scaling or cadence conversion was applied. Six AOM sources have unknown prior encoding quality. Pukey Goddess and Starward are platform encodes.

- DOTA2, Euro Truck Simulator 2 and Starward each supply 120 pictures at 1920×1080 and 60 Hz.
- MountainBike, Debugging, Life and TreesAndGrass each supply 120 pictures at 1920×1080 and 30 Hz.
- Pukey Goddess Shot Trick supplies one continuous run of 600 pictures at 1280×720 and 60 Hz.

The 720p ladder is 1, 2, 4 and 8 Mbps. The 1080p ladder is 2, 4, 8 and 16 Mbps. We measured all 160 planned quality encodes, including only one set of 32 x264 reference streams shared by both Live candidates. All 64 external controls and 91 successful wmedia streams passed independent FFmpeg decoding, covering 28,200 pictures. Successful candidates matched internal reconstruction byte for byte. Packet checks included frame counts, drain, timing, peak outstanding inputs of 1 or 11 and ABR credit. All complete curves had overlap without extra points.

## Per-clip results

PSNR, SSIM in dB and VMAF columns show BD-rate percentages using actual Annex B bytes. Lower values indicate lower bitrate at matched quality. The speed column counts passing points after repeats. The minimum ratio is the worst of the measured group ratios, including repeats. Speed and quality failures can coexist on the same input.

### ZeroLatency mac-v1 against OpenH264

| Clip | PSNR | SSIM | VMAF | Speed | Min ratio | Joint |
|---|---:|---:|---:|---:|---:|---|
| MountainBike | — | — | — | 1/4 | 83.828% | Fail |
| Debugging | −30.599 | −27.423 | −30.736 | 4/4 | 143.177% | Pass |
| DOTA2 | +8.808 | +6.650 | +7.641 | 1/4 | 82.009% | Fail |
| Euro Truck Simulator 2 | +0.672 | −1.919 | −1.309 | 2/4 | 90.998% | Fail |
| Life | +3.512 | −6.751 | +7.602 | 4/4 | 99.709% | Pass |
| TreesAndGrass | — | — | — | 0/4 | 87.577% | Fail |
| Pukey Goddess | −18.772 | −21.200 | −18.329 | 2/4 | 84.418% | Fail |
| Starward | — | — | — | 2/4 | 94.612% | Fail |

All five [encoding failures](failures.csv) exhausted buffer credit. At 2 and 4 Mbps the rejected input timestamps were 5 and 25 for MountainBike, and 49 and 75 for TreesAndGrass. Starward failed at 2 Mbps at timestamp 61. All 27 measured points exceeded 60 fps. Eleven missed the relative speed gate on at least one sweep. DOTA2, Euro Truck Simulator 2 and Pukey Goddess passed quality and lost their joint pass on relative throughput alone.

### Live against x264 veryfast

| Clip | Preset | PSNR | SSIM | VMAF | Speed | Min ratio | Joint |
|---|---|---:|---:|---:|---:|---:|---|
| MountainBike | mac-v1 | +32.494 | +33.039 | +26.594 | 4/4 | 140.984% | Fail |
| | mac-lean | +32.811 | +33.219 | +27.211 | 4/4 | 145.039% | Fail |
| Debugging | mac-v1 | −23.498 | −19.571 | −22.505 | 4/4 | 128.327% | Pass |
| | mac-lean | −23.462 | −19.529 | −22.476 | 4/4 | 128.805% | Pass |
| DOTA2 | mac-v1 | +10.977 | +14.909 | +0.117 | 4/4 | 108.221% | Fail |
| | mac-lean | +11.686 | +16.117 | +1.947 | 4/4 | 97.788% | Fail |
| Euro Truck Simulator 2 | mac-v1 | +13.192 | +6.593 | +4.428 | 3/4 | 86.059% | Fail |
| | mac-lean | +14.142 | +7.415 | +5.350 | 3/4 | 86.221% | Fail |
| Life | mac-v1 | +6.202 | +36.859 | −10.913 | 3/4 | 92.086% | Fail |
| | mac-lean | +6.736 | +37.606 | −10.656 | 3/4 | 94.134% | Fail |
| TreesAndGrass | mac-v1 | +160.804 | +181.791 | +130.206 | 1/4 | 63.453% | Fail |
| | mac-lean | +161.053 | +181.681 | +132.396 | 2/4 | 64.331% | Fail |
| Pukey Goddess | mac-v1 | +13.505 | +25.738 | +12.468 | 4/4 | 169.453% | Fail |
| | mac-lean | +13.657 | +25.905 | +12.527 | 4/4 | 185.469% | Fail |
| Starward | mac-v1 | +22.462 | +32.362 | +12.545 | 4/4 | 116.905% | Fail |
| | mac-lean | +22.509 | +32.440 | +12.636 | 4/4 | 119.377% | Fail |

The lean version changed all 32 validation streams. Both presets passed the same clips. Lean achieved one additional speed point but had higher BD-rate on 23 of 24 metric comparisons. Three increases exceeded one percentage point. The largest was +2.190 percentage points on TreesAndGrass VMAF. The only decrease was 0.110 percentage points on TreesAndGrass SSIM. Differences this small should be read in light of the [baseline reference variability](../baseline/README.md#threaded-control-sensitivity). There is no evidence of a general quality gain from these three removals.

On TreesAndGrass, mac-v1 and x264 overlap from 23.590 to 26.657 dB PSNR, 4.614 to 7.014 dB SSIM, and 48.358 to 74.704 VMAF. The SSIM result means about 2.82 times the bitrate over that shared quality interval. At the 4 Mbps setting the actual rates were 4.096 and 4.164 Mbps, raw SSIM 0.648 and 0.798, and VMAF 52.44 and 70.64 respectively. The difference also appears in the source measurements without interpolation. This is one difficult source. It does not estimate an average across video.

## Process checks

The 91 first groups and 34 independent repeats contained 750 accepted processes. The load guard rejected 34 initial and 8 repeat attempts for mac-v1 and 17 initial attempts for mac-lean. It recorded five 120-second preflight timeouts. Maximum accepted preflight, group and individual background estimates across the comparison were 0.7989, 0.9959 and 1.4746 cores. All wmedia and OpenH264 processes matched the corresponding verified hashes. As specified, threaded x264 can vary across timing processes. Its one quality sweep stays fixed.

| Candidate | First | Repeat | Min fps | Min ratio | Max CPU s/s | Max RSS MiB | Max p99 ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| ZeroLatency mac-v1 | 16/27 | 6/13 | 112.399 | 82.009% | 1.155 | 27.359 | 20.235 |
| Live mac-v1 | 28/32 | 7/11 | 54.522 | 63.453% | 2.234 | 67.203 | 287.652 |
| Live mac-lean | 29/32 | 7/10 | 52.936 | 64.331% | 2.289 | 67.141 | 295.703 |

First and repeat fractions count measured groups. Each extreme is over the accepted point medians in both sweeps. CPU is seconds per second of input. Energy was unavailable. Two of 23,040 timed ZeroLatency pictures exceeded the source frame period. For Live mac-v1 and mac-lean, 19,431 of 22,680 and 19,181 of 22,320 did so. Live includes queue residence in unpaced processing. Only TreesAndGrass at 16 Mbps fell below 60 fps, in both Live presets on both sweeps. A 30 Hz source still has a 60 fps throughput gate.

Four speed decisions changed on repeat. Each remains a failure.

| Candidate | Clip | Mbps | First ratio | Repeat ratio |
|---|---|---:|---:|---:|
| ZeroLatency mac-v1 | Pukey Goddess | 2 | 91.138% | 98.178% |
| ZeroLatency mac-v1 | Starward | 16 | 94.612% | 96.104% |
| Live mac-v1 | TreesAndGrass | 4 | 96.062% | 94.854% |
| Live mac-lean | Life | 16 | 99.075% | 94.134% |

## Evidence and audit

- mac-v1 [scorecard](scorecard.csv), [quality](quality.csv), [curves](curves.csv), [failures](failures.csv), [first summary](timing-summary.csv), [processes](timing.csv), [load](timing-load.csv), [repeat summary](repeat-summary.csv), [processes](repeat.csv), [load](repeat-load.csv).
- mac-lean [scorecard](../validation-lean/scorecard.csv), [quality](../validation-lean/quality.csv), [curves](../validation-lean/curves.csv), [failures](../validation-lean/failures.csv), [first summary](../validation-lean/timing-summary.csv), [processes](../validation-lean/timing.csv), [load](../validation-lean/timing-load.csv), [repeat summary](../validation-lean/repeat-summary.csv), [processes](../validation-lean/repeat.csv), [load](../validation-lean/repeat-load.csv).

The results reproduced from the archived CSVs. A separate numerical cross-check integrated each Hermite segment using two-point Gaussian quadrature and checked the medians, repeat selection, denominators and point decisions directly from the process rows. It agreed with all 63 available validation BD-rates to better than 10⁻⁸ percentage points. Nine values are unavailable because of missing ZeroLatency points.

Audit offline from the repository root with the built `track_bd` helper. These commands do not read any media.

```sh
T=crates/wmedia_bench/tools
F=crates/wmedia_bench/results/freeze1
python3 "$T/scorecard.py" "$F/validation" --split validation
python3 "$T/scorecard.py" "$F/validation-lean" --split validation --mode live
```

The eight validation sources have now been scored. Keep subsequent iteration on development and regression media. Leave the final test set sealed until Recording is ready.

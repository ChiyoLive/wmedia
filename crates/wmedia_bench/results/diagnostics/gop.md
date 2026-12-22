# Two-second and four-second GOPs on Apple M1

[Protocol](../tracks_protocol.md) · [Per-clip results](gop.csv) · [mac-dev3](../../presets/mac-dev3.json) · [Fixed 60-frame comparison](machine.md) · [rusty_h264 comparison](rusty-gop.md)

At **two seconds for ZeroLatency and Live and four seconds for Recording**, every point on the seven continuous development windows meets the speed and applicable output delay limits. **Recording misses the SSIM target on all seven** with either worker configuration. On six of the seven, increasing the interval widens the gap to x264 medium at equal SSIM on the same frames.

The original 35 clips still expose speed failures in both streaming modes. These are development results. The seven new excerpts come from works already in the original set. Keep the two sets separate when interpreting the pass counts.

## Acceptance by clip

The 4×4 schedule reproduces the raw CLI. The 8×8 schedule uses all available workers with eight slices. The controls are OpenH264 2.7.0 for ZeroLatency, x264 r3222 veryfast for Live and r3222 medium for Recording, all on automatic threads. A joint pass requires all three BD-rates at or below +10%, at least 90% of control throughput at **every** operating point and repeat, and the applicable output delay check. See the [per-clip decisions](gop.csv).

| Windows | Mode | Workers × slices | Quality | Speed | Joint | Speed alone failed | Quality alone failed | Both failed |
|---|---|---|---:|---:|---:|---:|---:|---:|
| Original | ZeroLatency | 4×4 | 29/35 | 32/35 | 27/35 | 2 | 5 | 1 |
| Original | ZeroLatency | 8×8 | 29/35 | 34/35 | 28/35 | 1 | 6 | 0 |
| Original | Live | 4×4 | 26/35 | 19/35 | 15/35 | 11 | 4 | 5 |
| Original | Live | 8×8 | 24/35 | 26/35 | 19/35 | 5 | 7 | 4 |
| Original | Recording | 4×4 | 9/35 | 35/35 | 9/35 | 0 | 26 | 0 |
| Original | Recording | 8×8 | 6/35 | 35/35 | 6/35 | 0 | 29 | 0 |
| Continuous | ZeroLatency | 4×4 | 6/7 | 7/7 | 6/7 | 0 | 1 | 0 |
| Continuous | ZeroLatency | 8×8 | 6/7 | 7/7 | 6/7 | 0 | 1 | 0 |
| Continuous | Live | 4×4 | 4/7 | 7/7 | 4/7 | 0 | 3 | 0 |
| Continuous | Live | 8×8 | 2/7 | 7/7 | 2/7 | 0 | 5 | 0 |
| Continuous | Recording | 4×4 | 0/7 | 7/7 | 0/7 | 0 | 7 | 0 |
| Continuous | Recording | 8×8 | 0/7 | 7/7 | 0/7 | 0 | 7 | 0 |

ZeroLatency has five undefined quality comparisons per schedule across the two sets. They stay in the denominator. The [targeted rerun under the pointwise rule](pointwise.md) reports the revised decisions separately. This table retains the original BD-rate-only rule. For Live, the original Apex clip is a [borderline quality pass](#repeatability-of-the-live-control) at 4×4. Counting it as a miss would reduce the original 4×4 Live joint count to 14/35. The recorded result uses the first sweep throughout.

The four original motion clips account for two ZeroLatency joint passes and zero Live or Recording joint passes with either schedule. Use the `set` column to separate them from the other 31 original clips.

## Observed IDR spacing

Both wmedia configurations and their controls reach the configured maximum gap on every continuous stream. The limit applies again after an early IDR. For example, the QuizKnock window has 480 frames at 30000/1001 fps. Its 59-frame streaming limit requires at least nine IDRs, including the first. Its 119-frame Recording limit requires at least five. The table counts IDRs per stream across the entire window. Both wmedia schedules have the same count at every tested point.

| Continuous clip | Input fps | Frames | Stream cap | Recording cap | ZeroLatency both | Live wmedia | Live veryfast | Recording wmedia | Recording medium |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Dance | 60 | 960 | 120 | 240 | 8 | 8 | 8 | 4 | 4 |
| Freedoom | 60 | 960 | 120 | 240 | 8 | 8 | 9 | 4 | 5 |
| Ileheart | 30 | 480 | 60 | 120 | 8 | 8 | 9 | 4 | 5 |
| Mini Metro | 60 | 960 | 120 | 240 | 8 | 8 | 8 | 4 | 4 |
| Omuomu | 25 | 400 | 50 | 100 | 8 | 10 | 10 | 4 | 6 |
| QuizKnock | 30000/1001 | 480 | 59 | 119 | 9 | 12 | 10 | 5 | 5 |
| Apex | 60 | 960 | 120 | 240 | 8 | 8 | 8 | 4 | 4 |

## Throughput and margin

For each point take the lower of the first and repeated ratios of median process fps. The margin is the extra time available at the current speed, computed as `100 × (wmedia fps / (0.90 × control fps) − 1)`. A negative number is the reduction in elapsed time needed. The last columns refer to the point and group with the lowest ratio. Timing includes startup and drain.

| Windows | Mode | Workers × slices | Points passing | Median margin | Worst margin | Weakest point | Run | wmedia fps | Control fps | Ratio |
|---|---|---|---:|---:|---:|---|---|---:|---:|---:|
| Original | ZeroLatency | 4×4 | 134/140 | +52.64% | -5.87% | `shields` 8 Mbps | first | 399.44 | 471.49 | 84.72% |
| Original | ZeroLatency | 8×8 | 139/140 | +76.10% | -1.20% | `shields` 8 Mbps | repeat | 424.35 | 477.21 | 88.92% |
| Original | Live | 4×4 | 97/141 | +16.12% | -39.87% | `crowd-run` 8 Mbps | first | 91.89 | 169.80 | 54.12% |
| Original | Live | 8×8 | 119/141 | +34.03% | -26.65% | `ducks` 8 Mbps | first | 220.46 | 333.97 | 66.01% |
| Original | Recording | 4×4 | 140/140 | +63.58% | +12.77% | `cdef-dance` CRF 37 | repeat | 150.67 | 148.46 | 101.49% |
| Original | Recording | 8×8 | 140/140 | +83.82% | +28.55% | `ducks` CRF 37 | first | 178.52 | 154.30 | 115.70% |
| Continuous | ZeroLatency | 4×4 | 28/28 | +66.17% | +12.55% | `cdef-dance-long` 8 Mbps | repeat | 299.76 | 295.91 | 101.30% |
| Continuous | ZeroLatency | 8×8 | 28/28 | +87.33% | +31.08% | `cdef-dance-long` 8 Mbps | repeat | 346.37 | 293.60 | 117.97% |
| Continuous | Live | 4×4 | 29/29 | +231.30% | +98.81% | `quizknock-long` 16 Mbps | repeat | 194.05 | 108.45 | 178.93% |
| Continuous | Live | 8×8 | 29/29 | +271.95% | +141.57% | `quizknock-long` 16 Mbps | repeat | 233.11 | 107.22 | 217.41% |
| Continuous | Recording | 4×4 | 28/28 | +175.55% | +91.78% | `quizknock-long` CRF 22 | repeat | 170.07 | 98.53 | 172.60% |
| Continuous | Recording | 8×8 | 28/28 | +219.28% | +129.60% | `shaka-apex-long` CRF 22 | first | 103.61 | 50.14 | 206.64% |

### Independent repeats

The [load guard](../tracks_protocol.md#timing-isolation) accepted 1,400 groups of six complete encodes (8,400 processes) and discarded 60 groups on background CPU use. Peak accepted background levels were 0.7999 cores before a group, 0.9495 across a group and 1.4937 during one process. Each group uses AB, BA, AB pairs. The last two columns count points where the speed result changed on repeat. Both directions count as misses.

| Mode | Workers × slices | First | Repeat | Discarded | Pass → miss | Miss → pass |
|---|---|---:|---:|---:|---:|---:|
| ZeroLatency | 4×4 | 168 | 64 | 16 | 0 | 0 |
| ZeroLatency | 8×8 | 168 | 62 | 7 | 0 | 0 |
| Live | 4×4 | 170 | 75 | 12 | 1 | 3 |
| Live | 8×8 | 170 | 67 | 7 | 2 | 0 |
| Recording | 4×4 | 168 | 60 | 8 | 0 | 0 |
| Recording | 8×8 | 168 | 60 | 10 | 0 | 0 |

For the original Crowd Run clip at CRF 22, the limiting 4×4 group measured 57.14 fps against 40.48 fps for x264 medium. It clears the relative speed floor. The most restrictive 4×4 Recording point is CDEF Dance at CRF 37. It leaves 12.77% extra time. This is a bound on the tested configuration and host. The larger margins on continuous windows involve different scenes and durations.

Six Live points changed speed decisions across repeats. None of the repeats changed a clip's overall speed decision. All timed candidate and OpenH264 hashes match their decoded quality streams. The same holds for x264 medium. For x264 veryfast, 1,424 of 1,446 timed streams differ from the first ABR quality sweep. Each run retains its verified preset, worker configuration and GOP.

### Process cost and packet delay

For each point take the median CPU time divided by elapsed time in its first group. The two core columns are medians across points. Peaks for wmedia use the largest group median including repeats. Residence times include waiting for future frames on unpaced input. Packet age counts newer frames submitted before the packet was available.

| Mode | Workers × slices | wmedia cores | Control cores | Peak RSS, MiB | Peak p95, ms | Peak p99, ms | Queue, frames | Max age, frames |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| ZeroLatency | 4×4 | 2.74 | 2.22 | 32.5 | 8.7 | 11.0 | 1 | 0 |
| ZeroLatency | 8×8 | 4.34 | 2.22 | 39.3 | 7.2 | 8.5 | 1 | 0 |
| Live | 4×4 | 2.94 | 5.48 | 83.1 | 163.4 | 178.9 | 11 | 11 |
| Live | 8×8 | 4.48 | 5.48 | 99.2 | 137.7 | 149.4 | 11 | 11 |
| Recording | 4×4 | 2.95 | 5.69 | 184.7 | 715.2 | 720.5 | 41 | 41 |
| Recording | 8×8 | 4.50 | 5.73 | 191.3 | 558.5 | 560.1 | 41 | 41 |

ZeroLatency returned one packet immediately on all 336 candidate points. Live passed 340/340 checks across both schedules. Its peak packet age was 11 frames, against 28 for veryfast. The largest difference at a **matched point** was -16 frames. The comparison uses the two maxima at the same operating point. Recording uses 40 future frames and has no Live packet-age gate. Energy was unavailable.

## Compression efficiency

A positive BD-rate means wmedia needs more bits at equal quality. Each entry is the median BD-rate across clips, in percent. Each clip must stay at or below +10% on **all three** metrics. Undefined curves have no weight in a median and count as failures in the pass column.

| Windows | Mode | Workers × slices | PSNR | SSIM dB | VMAF | Defined | Passed |
|---|---|---|---:|---:|---:|---:|---:|
| Original | ZeroLatency | 4×4 | -12.27 | -13.74 | -12.29 | 31/35 | 29/35 |
| Original | ZeroLatency | 8×8 | -7.87 | -11.07 | -8.44 | 31/35 | 29/35 |
| Original | Live | 4×4 | -9.94 | -3.68 | -16.01 | 35/35 | 26/35 |
| Original | Live | 8×8 | -8.56 | -0.81 | -11.20 | 35/35 | 24/35 |
| Original | Recording | 4×4 | +9.53 | +16.04 | +10.41 | 35/35 | 9/35 |
| Original | Recording | 8×8 | +15.64 | +22.33 | +14.82 | 35/35 | 6/35 |
| Continuous | ZeroLatency | 4×4 | -15.38 | -12.87 | -11.99 | 6/7 | 6/7 |
| Continuous | ZeroLatency | 8×8 | -13.70 | -11.59 | -9.42 | 6/7 | 6/7 |
| Continuous | Live | 4×4 | +4.95 | +9.36 | -9.65 | 7/7 | 4/7 |
| Continuous | Live | 8×8 | +7.76 | +13.48 | -4.04 | 7/7 | 2/7 |
| Continuous | Recording | 4×4 | +14.91 | +28.18 | +6.76 | 7/7 | 0/7 |
| Continuous | Recording | 8×8 | +19.44 | +40.43 | +13.44 | 7/7 | 0/7 |

### ZeroLatency

Two of the original 35 clips have a measured loss over the limit under both schedules. Manifold Garden exceeds the PSNR and SSIM limits. Ducks exceeds the VMAF limit. Every defined continuous curve passes.

Five other windows lack a usable OpenH264 curve. The two highest target rates produce identical streams on `not-broken`, `omuomu` and `omuomu-long`. On the original Mini Metro clip OpenH264 delivers higher quality at 8 Mbps than at 4 Mbps while the actual rate falls from 1,450 to 1,445 kbps. On `probably-stolen` the actual rate rises from 1,828 to 1,844 kbps at the two lowest targets while all three metrics fall. Keep all points and the full denominators.

### Live

Every Live quality miss exceeds the SSIM limit. In the seven continuous windows the 4×4 schedule misses on the animation `ileheart-milk-crown-long`, the Mini Metro map and the Apex composite. The 8×8 schedule also misses on dance and Freedoom. Both schedules pass the Omuomu and QuizKnock windows.

* On the continuous Mini Metro window the four nominal rates yield disjoint SSIM ranges. The control starts at 0.998835 and the 4×4 candidate tops out at 0.998751. Adding 500 kbps on both sides brings the reference down to 0.997578. Over the resulting shared range, SSIM BD-rate is +28.93% for 4×4 and +35.51% for 8×8. The measured 4×4 rate at the 8 Mbps target is only 1.02 Mbps, against 4.51 Mbps for veryfast.
* The animation illustrates why window choice matters. For 4×4, SSIM BD-rate moves from −25.22% on the original window to +38.08% on the new one, even though the streaming limit stays at 60 frames for this 30 fps source. The windows cover different scenes and lengths. A direct comparison of GOP policies requires identical frames.

### Recording

All seven continuous clips miss the SSIM limit under both schedules. For 4×4, SSIM BD-rate ranges from +15.31% on QuizKnock to +48.48% on Apex. Three clips (Freedoom, Mini Metro and QuizKnock) would pass the PSNR and VMAF gates alone. The 8×8 schedule reaches +52.12% on Apex. The original 35 have the same quality pass counts as the [fixed 60-frame archive](machine.md), with a change in membership. For 4×4 the two screen resolutions now pass while the original Ileheart and Requiem windows fall outside the limits.

### Effect of the worker and slice policy

Compare 8×8 directly with 4×4 over their own shared quality range. The stream changes when the picture is split into more slices. The table shows median BD-rate in percent and the largest per-clip VMAF cost. This experiment changes both counts together. The [worker-only check](threads.md#worker-and-slice-counts) holds slice counts constant.

| Windows | Mode | PSNR | SSIM dB | VMAF | Largest VMAF cost |
|---|---|---:|---:|---:|---|
| Original | ZeroLatency | +2.37 | +2.70 | +2.69 | +18.32 on `screen1080` |
| Original | Live | +3.21 | +3.31 | +3.29 | +10.89 on `mini-metro` |
| Original | Recording | +3.25 | +3.47 | +3.79 | +12.09 on `screen720` |
| Continuous | ZeroLatency | +1.90 | +2.26 | +1.79 | +8.19 on `mini-metro-long` |
| Continuous | Live | +3.27 | +3.86 | +3.39 | +10.46 on `mini-metro-long` |
| Continuous | Recording | +2.98 | +3.46 | +3.57 | +13.43 on `mini-metro-long` |

## What the interval change did

Each number is the median BD-rate in percent of the new stream against the **same encoder with the former 60-frame cap**. Compare the same frames, thread policy and operating points. This isolates the setting more closely than comparing different excerpts of a work. The 35 original clips use the archived automatic-thread results. The seven continuous clips use a fresh fixed-60 sweep with the same operating points, including the Mini Metro extension. These comparisons have their own quality overlaps. Subtracting columns does not give a product score.

| Windows | Mode | Encoder | PSNR | SSIM dB | VMAF | Defined by metric |
|---|---|---|---:|---:|---:|---|
| Original | ZeroLatency | wmedia 4×4 | -0.18 | 0.00 | -1.42 | 35, 35, 35 |
| Original | ZeroLatency | wmedia 8×8 | -0.37 | 0.00 | -1.54 | 35, 35, 35 |
| Original | ZeroLatency | OpenH264 | -2.49 | -2.63 | -3.28 | 31, 31, 30 |
| Original | Live | wmedia 4×4 | -1.47 | -1.78 | -2.89 | 35, 35, 35 |
| Original | Live | wmedia 8×8 | -2.44 | -1.78 | -3.05 | 35, 35, 35 |
| Original | Live | x264 | -1.40 | -1.41 | -2.05 | 35, 35, 35 |
| Original | Recording | wmedia 4×4 | -3.12 | -2.23 | -4.75 | 35, 35, 35 |
| Original | Recording | wmedia 8×8 | -3.06 | -2.38 | -4.39 | 35, 35, 35 |
| Original | Recording | x264 | -4.38 | -4.14 | -4.66 | 35, 35, 35 |
| Continuous | ZeroLatency | wmedia 4×4 | -1.48 | -1.19 | -1.22 | 7, 7, 7 |
| Continuous | ZeroLatency | wmedia 8×8 | -1.48 | -1.18 | -1.23 | 7, 7, 7 |
| Continuous | ZeroLatency | OpenH264 | -2.34 | -2.20 | -2.19 | 6, 6, 6 |
| Continuous | Live | wmedia 4×4 | -2.55 | -1.48 | -2.31 | 7, 7, 7 |
| Continuous | Live | wmedia 8×8 | -2.30 | -1.27 | -2.15 | 7, 7, 7 |
| Continuous | Live | x264 | -2.43 | -2.39 | -2.22 | 7, 7, 7 |
| Continuous | Recording | wmedia 4×4 | -6.99 | -2.62 | -10.33 | 7, 7, 7 |
| Continuous | Recording | wmedia 8×8 | -6.93 | -2.63 | -10.36 | 7, 7, 7 |
| Continuous | Recording | x264 | -13.99 | -12.60 | -13.54 | 7, 7, 7 |

At 30 fps the new streaming limit remains 60 frames. The 128 wmedia encodes on those eight windows across both streaming modes and schedules match their fixed-60 hashes exactly. All 32 matching OpenH264 encodes do too. Live x264 ABR can vary between processes.

On the same seven continuous inputs, the old and new limits give 7 → 6 ZeroLatency quality passes for each schedule. The Omuomu control saturates under the new limit. The Live counts change from 2 → 4 for 4×4 and 1 → 2 for 8×8. Recording stays at 0 → 0 for both.

### Recording on one shared SSIM interval

The pairwise comparisons above use the available overlap for each pair of curves. As a cross-check, intersect **all four curves** per clip. Run `track_bd --tool-effect --full-precision` with the 60-frame reference and candidate as the original pair and the time-based encodes as the variants. Coverage is the fraction of the original control's SSIM dB range in that intersection. The first two rate columns compare each encoder with itself. The gap columns compare 4×4 wmedia with x264 medium within each policy. All changes are percentages.

| Continuous window | Coverage | x264 change | wmedia change | Gap at 60 frames | Gap at 4 seconds |
|---|---:|---:|---:|---:|---:|
| Dance | 57.2% | -10.71 | -4.37 | +19.79 | +28.31 |
| Freedoom | 71.1% | -3.00 | -2.74 | +17.05 | +17.37 |
| Ileheart | 86.7% | -6.47 | +1.77 | +22.45 | +33.23 |
| Mini Metro | 45.5% | -18.77 | -5.98 | +11.56 | +29.12 |
| Omuomu | 52.7% | -19.52 | -22.21 | +32.32 | +27.89 |
| QuizKnock | 71.2% | -13.97 | -11.87 | +12.86 | +15.62 |
| Apex | 67.1% | -5.35 | -2.14 | +44.57 | +49.46 |
| Median | 67.1% | -10.71 | -4.37 | +19.79 | +28.31 |

The gap widens on six of seven clips under this stricter comparison. On Mini Metro both encoders save bits, but x264 saves more. On Omuomu the gap narrows. The data establish where to look in a future investigation. They do not isolate a specific coding tool or rate-control decision.

### Where the Recording bytes went

For each of the 28 continuous clip and CRF combinations, compare the two policies **within one encoder at the same CRF**. Sum complete access units including headers. Count the packet carrying the IDR as IDR bytes and the rest as other bytes. Re-encode with the [picture cost driver](../tracks_protocol.md#idr-and-inter-bytes) or the matching archived settings. Check each stream against its original quality hash. For x264 use FFprobe packet sizes, verify every key packet against the IDR indices and require all packet sizes to sum to the stream length.

The first two columns count IDRs across all 28 streams. The next two show median IDR shares as percentages of each stream. The last three columns express byte changes as percentages of that point's **old total stream size**. Report the median of each column independently. At equal CRF the picture quality can also change. Use the equal-quality results above to judge compression efficiency.

| Encoder | IDRs at 60 | IDRs at 4 s | Old share | New share | IDR change | Other change | Total change |
|---|---:|---:|---:|---:|---:|---:|---:|
| wmedia 4×4 | 352 | 116 | 25.82 | 10.72 | -14.63 | +2.72 | -9.52 |
| wmedia 8×8 | 352 | 116 | 24.63 | 10.41 | -14.57 | +2.79 | -9.17 |
| x264 medium | 372 | 132 | 30.84 | 15.32 | -18.31 | +2.05 | -14.64 |

Both schedules and x264 medium save bytes at all 28 Recording points. For the 4×4 candidate, the median share spent on IDRs falls from 25.82% to 10.72%. The remaining pictures take more bytes in all 28 cases, partially offsetting the IDR savings. The same happens on 27 of the 28 x264 points. These comparisons include the extra non-IDR pictures that replace former IDRs.

With the current streaming settings, the median IDR share of total bytes on continuous inputs is 11.38% in ZeroLatency and 21.53% in Live for 4×4. The corresponding 8×8 shares are 11.32% and 21.57%. These are medians over all tested points, including the low-rate Live extension.

## Repeatability of the Live control

We held the wmedia streams fixed and independently re-encoded all 170 x264 veryfast points with identical automatic-thread settings. Three hashes match across runs. The median absolute change in measured bitrate is 0.334%. The first verified sweep determines acceptance. The second sweep tests sensitivity to ABR variation. The last three columns show the largest absolute BD-rate movements in percentage points.

| Windows | Workers × slices | Quality passes, first | Second | Max PSNR change | Max SSIM dB change | Max VMAF change |
|---|---|---:|---:|---:|---:|---:|
| Original | 4×4 | 26/35 | 25/35 | 2.41 | 2.55 | 2.87 |
| Original | 8×8 | 24/35 | 24/35 | 2.45 | 2.61 | 2.92 |
| Continuous | 4×4 | 4/7 | 4/7 | 0.41 | 0.37 | 0.32 |
| Continuous | 8×8 | 2/7 | 2/7 | 0.41 | 0.38 | 0.34 |

Only the original Apex window at 4×4 crosses the quality threshold. We ran three additional complete control ladders on every window whose decision changed. On Apex, the five 4×4 SSIM BD-rates in order are +9.927%, +10.024%, +9.965%, +10.092%, +9.943%. This puts 3/5 at or below +10%. The primary pass is sensitive to the reference run. The same five controls give 0/5 quality passes at 8×8. These targeted reruns do not replace any primary sample.

The largest rate change is 5.54% on `not-broken` at 4 Mbps. On the 29 continuous points, the median absolute rate change is 0.067% and the maximum is 0.97%. Every quality decision on those seven windows holds across both sweeps.

## Scope and reproduction

* The [protocol](../tracks_protocol.md#complete-a-development-comparison) uses the same maximum IDR spacing on both sides. Compute `floor(seconds × input fps)` with rational arithmetic. At 60 fps this is 120/120/240 frames. At 30000/1001 fps it is 59/59/119. ZeroLatency has an exact period. Live and Recording may insert an earlier IDR.
* Use the [mac-dev3 preset](../../presets/mac-dev3.json) and wmedia revision `5cab7d6`. The packet breakdown uses `picture_cost.py` from `3c7d1ca`. The candidate and CLI use the same encoder decisions as the prior comparison apart from the IDR interval. The original set has 31 main regression and development windows plus four motion windows. The [continuous set](../../datasets/gop-dev.csv) adds 5,200 frames across seven disjoint excerpts of the same works. Each lasts about 16 seconds, with one startup and drain. The two sets share sources and are reported separately. No validation or final test media entered the run.
* Keep all four nominal rates or CRFs and both Mini Metro Live extensions, one in each set. This gives 168 ZeroLatency, 170 Live and 168 Recording points per schedule. Each of the 506 points has one verified control shared by both schedules. Decode every quality stream with FFmpeg, validate picture counts, IDR locations and the last GOP, check the 1-second ABR budget on wmedia, and compare every reconstructed byte with the independent decode. All 506 raw CLI hashes match the 4×4 candidate. Each schedule covers 136,920 input frames across operating points.
* Use Apple M1 with eight available cores, 16 GiB RAM, macOS 27.2.1, rustc 1.98.1, Python 3.14.4 and FFmpeg 7.1.1. The OpenH264 2.7.0 adapter reports four workers and four slices. The native arm64 x264 0.165.3222 b35605a CLI reports NEON, 12 frame threads, four lookahead workers and 10 future frames for veryfast. Medium uses 12 frame threads, two lookahead workers and 40 future frames. Keep automatic threading, MB-tree and the preset B-frame policy.
* Run the three manifests separately with their own controls. Use `--execution machine` with `--workers 4 --slices 4` for the CLI configuration and the machine defaults for 8×8. See the [thread audit](threads.md) for the control build. For the direct fixed-60 comparison on the continuous inputs use the identical frame hashes and automatic controls with the [archived binaries](machine.md#software-and-reproduction) and the driver at `e87d854`. The separate four-thread archive changes the controls as well.

| Executable | SHA-256 |
|---|---|
| wmedia benchmark with Rayon | `54991f973c6ac13ee65e6750c34b7bc74d89cc2f925ab480d5e41cd4cb833e3b` |
| wmedia CLI | `f3170a58c5e33839d8f0646a6afe3d9f48ab627506c78576a836be184d710088` |
| OpenH264 adapter | `40721f3ef25505ae9b313ef2f35df2ccc6ad6705022f74646f437ad6d9b4203f` |
| x264 CLI | `e51e9e5977322bdd093b541f44f068cd1eb3c405bf2a2cb63849e92b921b3f16` |
| track_bd | `e1f3b24266a9cb78bf2b99dfed5313f3cf7df4e16fb8d67182560300f7f41727` |
| FFmpeg | `7697b094387e2918821fe7480c73f5d44543817096e9d5b5fafe58ecd6912569` |

## Reading the per-clip data

The [CSV](gop.csv) has 252 rows, one per window, mode and schedule. `set` is `main`, `motion` or `long`. The `group` field identifies the corpus split within the set. `config` gives workers × slices. Both schedules use the same controls. All decisions use unrounded values.

* `input_fps` is the rational source rate. `gop_frames` is its configured bound. The two observed maximum gaps include the final partial GOP. IDR count ranges span all operating points for that clip.
* `points` and `repeated` count first and repeat groups. The joint result is `passed`. `quality_issue` distinguishes missing, invalid and above-limit metrics. `speed_passes` counts points that passed every applicable speed check.
* `limiting_point` is the target rate in bits per second or the CRF. `fps` and `reference_fps` are the process medians of the limiting group. `min_relative_percent` is their ratio times 100. `min_encode_fps` covers only the encoder work. It can come from another group.
* `max_in_flight` counts pictures awaiting output. Packet ages are in input frames. Only Live has a matched delay comparison. Blank fields indicate that a metric does not apply. Process cost columns include repeats. `max_late_percent` uses one input frame period as a diagnostic. Rate deviations are percentages of streaming targets.

# mac-dev3 on Apple M1 with automatic controls

This report uses a fixed 60-frame GOP. The [time-based baseline](gop.md) applies the [current protocol](../tracks_protocol.md#keyframe-intervals) to the same clips and seven continuous windows.

[Threading and latency](threads.md) · [Protocol](../tracks_protocol.md) · [Preset](../../presets/mac-dev3.json) · [rusty_h264 comparison](rusty-tracks.md)

The release CLI reproduced the benchmark's 4×4 output and the archived candidate stream at all 421 operating points. Both wmedia schedules passed all 141 Live packet-delay checks and all 140 immediate-output checks in ZeroLatency. All candidate reconstructions matched independent decoding. These are regression and development results. They cannot establish performance on unseen inputs.

## Results by clip

The current CLI uses four workers and four slices at these resolutions. The 8×8 benchmark uses eight of each. ZeroLatency compares with OpenH264 2.7.0. Live compares with x264 r3222 veryfast and Recording with r3222 medium. The reference encoders select their own thread counts. Both schedules use the same [frozen preset](../../presets/mac-dev3.json).

Each clip needs three defined BD-rates of at most +10% and at least 90% of control throughput at every point and repeat. Live also needs a passing delay measurement at every point. The last two columns split the joint result into the main set and the separate motion development set. See the [per-clip decisions and limiting points](machine.csv).

| Track | Schedule | Quality | Speed | Joint | Main | Motion |
|---|---|---:|---:|---:|---:|---:|
| ZeroLatency | 4×4 | 31/35 | 33/35 | 30/35 | 29/31 | 1/4 |
| ZeroLatency | 8×8 | 31/35 | 34/35 | 30/35 | 29/31 | 1/4 |
| Live | 4×4 | 26/35 | 20/35 | 15/35 | 15/31 | 0/4 |
| Live | 8×8 | 23/35 | 27/35 | 20/35 | 19/31 | 1/4 |
| Recording | 4×4 | 9/35 | 35/35 | 9/35 | 9/31 | 0/4 |
| Recording | 8×8 | 6/35 | 35/35 | 6/35 | 6/31 | 0/4 |

ZeroLatency has three unscored control curves on each schedule. Of the 32 scorable clips, 30 meet both gates. Ducks misses quality on both schedules and speed on 4×4. Shields misses speed on both.

For Live, 4×4 misses speed alone on 11 clips, quality alone on five and both on four. At 8×8 those counts change to three, seven and five. Six clips gain a joint pass and shaka-apex loses one. All 141 delay checks pass on each schedule.

Recording clears the speed gate on all 35 clips with either schedule. On 4×4, the median BD-rates across clips are +7.79% for PSNR, +13.28% for SSIM dB and +10.31% for VMAF. The 8×8 schedule increases the time available for analysis and loses three quality passes. The CLI remains at 4×4.

### Time left at each point

The margin is the percentage of current elapsed time that can be added before reaching the speed floor. Negative values give the reduction required. Use the lower margin on a repeat. The two fps values in each row come from the group with the smallest margin. A given clip can have a lower absolute fps at another point.

| Track | Schedule | Points passing | Median margin | Worst margin | Weakest clip | Rate or CRF | Run | wmedia / control fps | Ratio |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| ZeroLatency | 4×4 | 135/140 | +54.14% | −6.26% | shields | 4 Mbps | repeat | 474.51 / 562.46 | 84.36% |
| ZeroLatency | 8×8 | 138/140 | +74.99% | −2.40% | shields | 2 Mbps | first | 594.56 / 676.84 | 87.84% |
| Live | 4×4 | 101/141 | +15.09% | −39.98% | crowd-run | 8 Mbps | repeat | 89.81 / 166.27 | 54.02% |
| Live | 8×8 | 122/141 | +33.93% | −27.05% | ducks | 8 Mbps | repeat | 213.20 / 324.72 | 65.66% |
| Recording | 4×4 | 140/140 | +69.06% | +11.56% | ducks | 37 | repeat | 161.95 / 161.29 | 100.41% |
| Recording | 8×8 | 140/140 | +88.96% | +27.39% | ducks | 37 | first | 188.03 / 164.01 | 114.65% |

The calculation is `100 × (wmedia_fps / (0.90 × control_fps) − 1)`. In the 4×4 Recording sweep, Crowd Run CRF 22 achieved 55.81 fps against 38.65 fps, leaving 60.43% additional time for that point. CRF 37 left 18.84% on the same clip. Ducks CRF 37 sets the schedule-wide limit. The [separate thread study](threads.md#automatic-versus-fixed-threads-on-the-same-clip) reports independent groups for the comparison that prompted this audit.

### Independent repeats

We accepted 1,186 groups of six complete encodes, covering 842 first measurements and 344 repeats. The [load guard](../tracks_protocol.md#timing-isolation) rejected 40 other attempts before comparing speeds. The peak recorded background loads in accepted groups were 0.7999 cores before timing, 0.9764 over a group and 1.4973 over one run.

Eight point decisions changed on repeat. Both directions count as speed misses. All affected clips also missed at least one point on the first pass, so the speed pass count by clip stayed the same.

| Track | Schedule | First | Repeats | Rejected attempts | Pass → miss | Miss → pass |
|---|---|---:|---:|---:|---:|---:|
| ZeroLatency | 4×4 | 140 | 56 | 3 | 1 | 0 |
| ZeroLatency | 8×8 | 140 | 55 | 8 | 0 | 0 |
| Live | 4×4 | 141 | 68 | 8 | 1 | 2 |
| Live | 8×8 | 141 | 59 | 9 | 2 | 2 |
| Recording | 4×4 | 140 | 53 | 8 | 0 | 0 |
| Recording | 8×8 | 140 | 53 | 4 | 0 | 0 |

ZeroLatency changed on Ducks at 4 Mbps with 4×4. Live changed on game1080 at 4 Mbps, ikiru at 2 Mbps and quizknock at 8 Mbps with 4×4. With 8×8 it changed on camera720 at 1 and 2 Mbps, CDEF Dance at 2 Mbps and Pac-Man at 2 Mbps.

### Process cost

For each point, use the median of three process CPU times divided by their respective elapsed times in the first group. The core columns show the medians of those values across points. Peak memory and p99 are the largest wmedia group medians across all points and repeats. Buffered residence includes waiting for future input on an unpaced encode. Use the [packet-age checks](threads.md#analysis-depth-and-packet-delay) for the Live ceiling.

| Track | Schedule | wmedia cores | Control cores | Peak RSS, MiB | Highest p99, ms |
|---|---|---:|---:|---:|---:|
| ZeroLatency | 4×4 | 2.77 | 2.22 | 32.5 | 11.0 |
| ZeroLatency | 8×8 | 4.35 | 2.23 | 39.3 | 8.8 |
| Live | 4×4 | 2.91 | 5.60 | 81.7 | 180.0 |
| Live | 8×8 | 4.45 | 5.54 | 89.9 | 149.2 |
| Recording | 4×4 | 2.90 | 5.71 | 184.5 | 741.3 |
| Recording | 8×8 | 4.44 | 5.76 | 191.3 | 594.9 |

## Compression efficiency

Each cell is the median change in actual bitrate at equal quality. The acceptance decision uses each clip's three individual values. A median over the whole set can hide a large miss on one kind of motion.

| Inputs | Mode | Schedule | PSNR | SSIM dB | VMAF | Quality passes |
|---|---|---|---:|---:|---:|---:|
| Main | ZeroLatency | 4×4 | −14.85% | −20.08% | −18.01% | 29/31 |
| Main | ZeroLatency | 8×8 | −14.27% | −19.81% | −17.24% | 29/31 |
| Main | Live | 4×4 | −12.12% | −7.15% | −16.82% | 24/31 |
| Main | Live | 8×8 | −8.82% | −4.83% | −12.13% | 22/31 |
| Main | Recording | 4×4 | +2.39% | +14.51% | +6.90% | 9/31 |
| Main | Recording | 8×8 | +10.44% | +20.36% | +10.45% | 6/31 |
| Motion | ZeroLatency | 4×4 | +3.27% | −9.58% | +6.89% | 2/4 |
| Motion | ZeroLatency | 8×8 | +4.46% | −8.17% | +7.66% | 2/4 |
| Motion | Live | 4×4 | +13.83% | +11.64% | +5.88% | 2/4 |
| Motion | Live | 8×8 | +19.09% | +16.53% | +10.77% | 1/4 |
| Motion | Recording | 4×4 | +21.34% | +13.14% | +26.99% | 0/4 |
| Motion | Recording | 8×8 | +23.09% | +17.06% | +31.63% | 0/4 |

There are 29 defined main ZeroLatency curves. OpenH264 produced duplicate streams at its two highest points on not-broken and omuomu. On Blue Sky the 8 and 16 Mbps controls are distinct, but both report VMAF 99.91762. The motion ZeroLatency VMAF median therefore uses three clips. At equal VMAF, Ducks requires 18.51% more rate at 4×4 and 19.24% more at 8×8. All Live and Recording quality curves are defined.

SSIM is the most frequent quality miss for both buffered modes. At 4×4 it exceeds +10% on all nine failing Live clips and on 22 of the 26 failing Recording clips. In Live, Ducks needs 57.02% more rate for equal SSIM. In Recording, the largest SSIM gap is +35.61% on shaka-apex. On that mode's motion set, all four clips also miss the VMAF target.

### Direct cost of the schedule change

Measure 8×8 against 4×4 on the 35 clips using the same encoder and preset. Each curve uses the common quality range of those two configurations. Subtracting separate figures against an external reference would mix different ranges.

| Mode | PSNR | SSIM dB | VMAF | Largest VMAF increase |
|---|---:|---:|---:|---|
| ZeroLatency | +2.36% | +2.95% | +2.69% | +13.65% on screen1080 |
| Live | +2.96% | +3.32% | +3.53% | +9.92% on omuomu |
| Recording | +2.89% | +3.03% | +3.29% | +10.30% on mini-metro |

The 8×8 schedule loses three Live passes on camera720, shaka-apex and Shields. The three lost Recording passes are ileheart-milk-crown, Requiem and we-are-football. ZeroLatency retains the same pass list. These differences are the cost of changing the schedule on the current encoder. The [worker-only comparisons](threads.md#worker-and-slice-counts) keep the slice count fixed.

## Repeatability of the reference

Two independent automatic-thread r3222 Live sweeps used identical settings at all 141 points. None of their stream hashes repeated. Relative to the first sweep, absolute bitrate changes had a median of 0.46% and a maximum of 3.06% (Blue Sky at 8 Mbps). The largest absolute VMAF change was 1.43 on game720 at 1 Mbps. Recomputing all three BD-rates against the second sweep changed **zero** per-clip quality decisions on either schedule. The reference can change bytes across runs even with the same version and options. Use the full settings record and a separate sensitivity run for this control.

Switching the reference from r3108 to r3222 with both on automatic threads had a small effect on Live quality. Across the 35 clips the direct median changes in PSNR, SSIM dB and VMAF BD-rate were +0.00%, +0.03% and +0.03%. Changing the thread count on r3108 had much larger effects on individual clips. Every comparison here integrates the two curves directly over their common quality range.

On dream-590, changing r3108 from four to automatic frame threads changed equal-PSNR bitrate by +17.60% in Live and equal-SSIM bitrate by +10.40% in Recording. This is why a new thread policy requires a fresh quality control even when the two speed trials use the same preset name.

For Recording, r3108 auto and r3222 auto had identical bitrates and decoded quality measurements at all 140 points at recorded precision. Their Annex B hashes differed, as expected with different encoder identifiers. For ZeroLatency, OpenH264 automatic threading and the original fixed four-thread control produced identical streams at all 140 points.

## What changed in the comparison

The candidate is [mac-dev3](../../presets/mac-dev3.json). Its encoder and the local CLI's source match `c04ff1b`. The [benchmark protocol](../tracks_protocol.md) and its checks are at `bd35dd3`. No encoder settings were tuned in this study. Keep the [earlier quality results](dev3-quality.md) as the four-thread archive. The [thread audit](threads.md) shows why those controls give different results.

* **4×4** reproduces the CLI configuration at these resolutions, with four Rayon workers and four slices per picture. **8×8** is the whole-machine benchmark configuration on this M1. Both use the same automatic controls and the same executable for timing. The local CLI takes raw input for its separate byte comparison. Container decoding and muxing are outside the measurement.
* The main set has 31 locked regression and development clips. The four [motion clips](../../datasets/motion-dev.csv) stay separate. Each clip uses its own resolution, rational frame rate and duration. There are four points per mode and one additional 500 kbps Live point on Mini Metro, giving 140 ZeroLatency, 141 Live and 140 Recording points per configuration. Validation, the final test set and the separate animation and screen audit stayed closed.
* Decode every quality point with FFmpeg and compare the entire wmedia reconstruction byte for byte. Use all Annex B bytes and integrate actual rate at equal PSNR, SSIM in dB and VMAF over each pair's shared range. Negative values favor wmedia. Medians use defined curves only. Count missing, saturated or duplicate controls as unscored in the breakdown and keep them in the denominator. A clip needs three valid BD-rates no higher than +10% before rounding.
* Keep the first complete x264 ABR sweep for the primary results. The second independent sweep measures sensitivity. Reuse the same verified controls for both candidates. Run throughput comparisons separately with the macOS load guard, three alternating pairs per group, all original points and the predeclared repeats. Require at least 90% of the corresponding reference's process throughput in each group. Absolute fps is descriptive. The lowest time margin on a clip includes every required repeat.
* ZeroLatency returns one packet per input immediately. Live must match or beat veryfast's maximum packet delay at **every** point. Compare the two maxima at the same point before taking the worst difference over a clip. The two per-clip maxima can occur at different points. Recording has a matched analysis window and no Live delay gate.

In the CSV, `limiting_point` is the input target in bits per second for streaming or the CRF for Recording. The two fps fields are process medians in the group named by `limiting_run`. The smallest throughput ratio over all first and repeat groups is `min_relative_percent`. Each delay field is in input frames. The joint decision is `passed`. A blank delay result denotes a mode without the Live check.

## Software and reproduction

Use the [development commands](../tracks_protocol.md#complete-a-development-comparison) with the [reference checks](threads.md). Run the main and motion sets separately. Repeat all three stages with `--workers 4 --slices 4` for the CLI configuration. Leave x264 on automatic threads in both cases. Generate headroom from the full-precision results. This run used rustc 1.98.1, CPython 3.14.4 and FFmpeg 7.1.1.

| Local build | Executable SHA-256 |
|---|---|
| wmedia benchmark, release with Rayon | `f20b9f8d0274113a7cae43819e762adf3df22342e5f10e7ba27f951d9003213e` |
| wmedia CLI, release | `96330e23dab5a5ad9bf214b50d660f81c65758a2063ad9e015243caa15ca629f` |
| OpenH264 2.7.0 adapter | `716c75aa73e26633d4ed9187a098596cbbb89a9077cfcb3e449f89bc65d858a3` |
| track_bd | `e1f3b24266a9cb78bf2b99dfed5313f3cf7df4e16fb8d67182560300f7f41727` |

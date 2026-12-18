# A logarithmic allocation rule for temporal AQ

[Earlier tree measurements](dependencies.md) · [Inter search and quantization](search.md) · [Measurement protocol](../tracks_protocol.md)

This report describes the original logarithmic model. For subsequent changes in Recording, see [flat areas and temporal QP](recording-tree.md).

Live and Recording can already trace future motion to an earlier macroblock. The original allocation protected very few P blocks. For example, a block can match the previous picture closely and still predict many future pictures. Discounting almost all future use in this case leaves the current residual little opportunity to improve later pictures.

## What changes

Set `WMEDIA_BENCH_TREE_ALLOCATION=log` with temporal AQ or select [`TemporalModel::Logarithmic`](../../../wmedia_h264_enc/src/tuning.rs). Omitting it retains the three-threshold rule. The mode still owns the lookahead depth and the B schedule. ZeroLatency has no lookahead.

* Each 16×16 luma block contributes 256 units. The [preview matcher](../../../wmedia_h264_enc/src/lookahead/tree.rs) uses 16 downsampled pixels. It requires a sum of absolute deviations from the block mean of at least 16, down from 32. The maximum link weight rises from 224 to 240. The search still distributes credit to up to four earlier blocks by overlap.
* Let `I` denote incoming credit and `w` the link weight to the preceding picture, zero at an independent anchor. The effective benefit is `floor(I × (256 − floor(w / 2)) / 256)`. The previous rule discounted the full weight. A new residual now keeps at least half of its potential benefit.
* Round `2 × log₂(1 + benefit / 256)` to the nearest integer using twelve integer cutoffs. Subtract it from spatial AQ and clip their sum to [−8, +4]. With spatial AQ at most +4, the twelfth step already reaches the lower bound. Raise picture offsets by two before the final picture QP calculation. This makes a benefit of 256 neutral and applies the same origin to anchors, paired jobs and pictures without maps. Rate control retains the final say on buffer retries.
* The extra scheduled B credit remains off. Its optional matcher and the sparse group planner keep the old matching scale. The display-order links can still affect P motion seeds and the B motion limit. To isolate QP effects, keep those consumers in place during the map ablation.

This is an independent implementation informed by the [macroblock-tree paper](https://www.pdf-archive.com/2014/07/08/mbtree-paper/mbtree-paper.pdf#page=4). The particular weights, discount, cap and offsets are experimental choices for wmedia. We used the x264 and FFmpeg command lines for measurement.

## Method

The candidate build is `4257d02`. Start from [mac-dev2](../../presets/mac-dev2.json) with `SEARCH=4,16,180` in both modes. Enable `LIVE_IDR_BUDGET=1` in Live. In Recording set `INTER8_RATE=16` and `INTER4_TRELLIS=1`. These are the starting controls. The candidate adds logarithmic allocation in both modes and changes the disposable B offset from +9 to +6 in Recording (`B_QP=6,0`). Keep the same external reference throughout each mode.

Use 31 regression and development windows. Evaluate the four [motion windows](../../datasets/motion-dev.csv) separately. Use CRF 22, 27, 32 and 37 in Recording. Live uses 1, 2, 4 and 8 Mbps or 2, 4, 8 and 16 Mbps according to the protocol, plus 0.5 Mbps for Mini Metro. The ten [diagnostic windows](tool-sensitivity.md#method) are a subset of the main set. These runs measure development quality only. Validation and final inputs stayed out of the experiment.

The release build reproduced the baseline and candidate hashes for 562 wmedia streams covering 98,160 frames. We checked packet counts and sizes on each replay. All 282 Live streams respected their one-second packet budget. The lowest remaining credit was 126,760 bits on the baseline and 156,296 bits on the candidate.

For each pair use [`quality_delta.py`](../../README.md#quality-at-common-bitrates) with `--rates`, `--curves` and `--by-content`. Compute direct BD-rates from the paired curves with `track_bd --full-precision`. Lower is better. Each percentage is a median over windows. Counts in parentheses show windows using fewer bits for the same quality. The direct comparison uses the overlap of the two wmedia quality ranges. Subtracting their separate BD-rates against the external encoder can give a different answer because the overlap changes.

The same-setting rate column takes the arithmetic mean of the percentage changes in stream bitrate within each window at its matched settings, then the median over windows. The uncalibrated run omits the two-step picture adjustment and retains the new B offset. At unchanged CRF this first attempt raised the median stream rate by 31.36%. The largest increase was 67.42%. Measuring file size separately exposed a substantial calibration problem.

## Results at matched settings

| Window set | Rate at the same setting | Direct PSNR | Direct SSIM dB | Direct VMAF |
|---|---:|---:|---:|---:|
| Recording, main | +6.69% | −3.28% (28/31) | −1.93% (24/31) | −4.46% (31/31) |
| Recording, motion | −3.13% | −1.77% (3/4) | +0.01% (2/4) | −1.53% (3/4) |
| Live, main | +2.63% | −2.38% (27/31) | −1.87% (24/31) | −2.74% (27/31) |
| Live, motion | −0.98% | −2.45% (3/4) | −1.54% (2/4) | −1.70% (4/4) |

The main Recording rate changes ranged from −8.57% on Freedoom to +27.24% on Ohka Art. Live delivered 66.98% of target on average, up from 66.27%. At matched target settings Live SSIM rose at 95/125 points by a mean of +0.261 dB across all 125 points. At matched **actual** rates the median SSIM gain was +0.077 dB across windows.

To check whether two resolutions of a single work drive the result, average the quality deltas within each independent work over the shared bitrate range of each pair of curves. The medians over 26 works are as follows. Counts show how many works improved.

| Mode | PSNR dB | SSIM dB | VMAF |
|---|---:|---:|---:|
| Recording | +0.165 (24) | +0.076 (19) | +0.321 (26) |
| Live | +0.167 (23) | +0.078 (21) | +0.168 (23) |

The [quality gate](../tracks_protocol.md) compares each metric with a pinned external reference. A window must pass all three limits of +10%. No gate uses a median across the corpus. The table reports the medians against the reference alongside the window counts.

| Window set | PSNR before → after | SSIM dB before → after | VMAF before → after | Passed |
|---|---:|---:|---:|---:|
| Recording, main | +11.34 → +8.42% | +19.64 → +19.01% | +12.50 → +7.61% | 4 → 4/31 |
| Recording, motion | +22.58 → +20.77% | +14.02 → +14.24% | +26.03 → +26.55% | 0 → 0/4 |
| Live, main | −7.32 → −10.25% | −3.55 → −7.43% | −12.45 → −14.97% | 21 → 22/31 |
| Live, motion | +19.88 → +17.46% | +15.16 → +12.88% | +12.34 → +9.02% | 1 → 1/4 |

Recording gained Circus 1080 and lost Mini Metro. Live gained Dream 1080. Its largest direct loss was Pac-Man 256 at +5.87% SSIM and +8.40% VMAF. On motion, Blue Sky needed 1.93% more bits at equal SSIM in Recording and Ducks needed 1.17% more in Live.

### How much quality range do all three encoders share?

Use `quality_delta.py --shared-quality` for each mode. For each window and metric, intersect the ranges of the two wmedia curves and the x264 curve. On this single interval, compute the direct BD-rate and the fraction of the reference quality span covered. Each entry below gives the median direct BD-rate, number of wins and median coverage over 31 windows. All 93 intervals per mode were nonempty.

| Mode | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| Recording | −2.76% (26), 56.03% | −1.59% (23), 62.57% | −4.98% (31), 36.85% |
| Live | −2.34% (27), 77.99% | −1.91% (24), 67.01% | −2.74% (27), 83.59% |

Recording shows a consistent VMAF improvement within the measured overlap. Its narrow coverage limits what can be inferred about other quality levels.

### Check the low-rate end

For the ten diagnostic windows hold the x264 reference at its four standard points. Extend **both** wmedia curves with CRF 42 and then 47 using the [CRF tail check](../../README.md#recording-at-lower-bitrates). The 40 additional streams passed independent quality checks over 4,800 pictures. Fit each curve to its available points and repeat the three-way comparison on the intersection. Each cell gives median change, wins out of ten and median coverage of the reference quality span. These extra points are excluded from the quality gate.

| Last wmedia CRF | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| 37 | −2.37% (9), 55.18% | −1.57% (8), 60.81% | −3.64% (10), 36.67% |
| 42 | −2.29% (9), 88.88% | −1.34% (8), 91.54% | −2.90% (10), 78.43% |
| 47 | −2.41% (9), 100% | −1.35% (8), 100% | −2.82% (9), 100% |

At CRF 47 the shared interval covered the entire reference range in 29 of 30 comparisons and 96.88% for Dream 590 SSIM. The VMAF saving shrank on the wider interval. On Screen 720 it reversed from a 5.88% saving to a 2.05% cost as coverage grew from 14.76% to 100%. Extra points also change the interpolation near the old endpoints.

## Separate QP allocation from B-picture policy

Cross the two tree variants with disposable B offsets +9 and +6. Keep all other Recording settings fixed across the ten diagnostic windows. Negative percentages favour the change and parentheses count wins.

| Change | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| B +9 → +6 with thresholds | +0.47% (3) | +0.89% (3) | +0.26% (3) |
| B +9 → +6 with logarithmic allocation | −1.08% (9) | −0.10% (5) | −0.64% (9) |
| Thresholds → logarithmic at B +9 | −0.83% (8) | −1.83% (8) | −2.70% (10) |
| Thresholds → logarithmic at B +6 | −2.36% (9) | −2.92% (8) | −3.85% (10) |
| Change both | −3.38% (9) | −1.65% (9) | −3.77% (10) |

Changing the B offset alone made the old policy worse on most windows. With logarithmic allocation the lower B offset improved PSNR and VMAF on nine windows and split SSIM evenly. This interaction matters when combining changes evaluated separately. These are medians of paired ratios and cannot be added.

## Removing a feature from the candidate

For the first removal leave a full-sized zero map at the end of `Tree::plan` and set the logarithmic picture adjustment to zero in `Lookahead::emit`. Keep motion seeds, link estimation, B policy, spatial AQ and scheduling intact. For the second use `aq-b-rdo-angles` and omit `TREE_ALLOCATION`, `OVERLAP` and `TEMPORAL_SEED`. Also omit `B_PAN` in Recording. Keep `B_QP=6,0` in both Recording tests. A positive number means removing the feature cost bits. The number in parentheses counts windows where that happened.

| Mode and removal | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| Recording QP map and adjustment | +3.20% (10) | +3.73% (8) | +4.52% (10) |
| Recording full tree | +7.23% (10) | +7.07% (9) | +7.40% (10) |
| Live QP map and adjustment | +0.46% (7) | +2.12% (8) | +3.59% (8) |
| Live full tree | +1.84% (8) | +4.19% (9) | +4.09% (9) |

For the earlier thresholds at the same B +6, removing the full tree cost +3.18%, +3.71% and +3.88% respectively. The logarithmic allocation makes a larger contribution. The [x264 black-box result](dependencies.md#controlled-recording-comparisons) of +12.83% SSIM used its own picture decisions and rate control. It does not establish an attainable gain for this encoder.

## What reached the decoder

Use the [QP grid procedure](dependencies.md#what-the-decoder-saw) at CRF 27 for Recording and 4 Mbps for Live. Check the 40 stream hashes before comparing 4,800 decoded frames. Each pair compares the logarithmic model with its own QP allocation removed. Keep display positions where both frames are reference P pictures. Values other than the total pair count are medians over ten windows.

| Allocation | Paired P pictures | QP changed | Absolute change ≥2 | Between pictures | Within a picture |
|---|---:|---:|---:|---:|---:|
| Recording, earlier thresholds with B +9 | 787 | 28.24% | 9.61% | 0.13 | 0.85 |
| Recording, logarithmic with B +6 | 793 | 82.61% | 50.14% | 0.77 | 1.50 |
| Live, logarithmic | 774 | 78.39% | 42.64% | 1.07 | 1.79 |

The last two columns are the standard deviation of frame-mean signed differences and the RMS of the differences after removing each frame's mean. A two-step uniform shift would leave the latter unchanged. The new model changes the spatial distribution as well.

Before coding, collect one histogram of map entries per successfully encoded reference picture. Include P anchors sent before their dependent B pictures. Pool blocks within each mode. After the two-step adjustment, a nominal decrease requires a raw map magnitude of at least three. This calculation excludes spatial AQ, clipping and inherited QP on skipped blocks.

| Mode | P pictures with maps | Mapped blocks | Decrease ≥1 | Decrease ≥2 | Mean decrease |
|---|---:|---:|---:|---:|---:|
| Recording | 771/793 | 5,429,600 | 42.78% | 31.09% | 0.342 |
| Live | 779/802 | 5,489,680 | 43.07% | 28.84% | 0.042 |

Mini Metro is an example of the cost of this redistribution. At CRF 27 the new stream spent 5,603 additional bytes on its two IDRs and 30,864 more on its 118 reference P pictures. It had no B pictures. The rate rose from 529 to 675 kbps while SSIM rose from 0.998353 to 0.998513. At equal SSIM over the four points it needed 10.76% more bits. VMAF moved in the other direction, saving 7.28%. Changed QP alone cannot tell us which blocks used more bytes because skipped blocks inherit a signalled value.

## Where the reference pictures spend bits

For Recording the same ten windows at CRF 27 yield median bitrates of 3,565 kbps with x264 and 9,001 kbps with wmedia. The scales differ. At that setting wmedia spends 70.64% of its stream on reference P pictures. The x264 median is 47.54%, with another 10.98% on reference B pictures. Adding these medians would mix different windows.

Compare each clip at the geometric midpoint of the interval shared by the two measured **bitrate** ranges. For each encoder take the two measured rates bracketing that midpoint. Compute each statistic independently on both streams and interpolate it linearly in log bitrate. Each estimated statistic is a within-window comparison. The table gives medians over windows and a separate median of the paired changes.

Run [`picture_roles.py`](../../tools/picture_roles.py) with the verified Recording quality table and the corresponding candidate binary. It rejects unpaired points, mismatched stream hashes, incorrect sizes and missing QP grids. It accepts only locked regression and development windows. It uses the native sampling rate of each window.

```sh
B=crates/wmedia_bench
python3 "$B/tools/picture_roles.py" "$D/quality.csv" \
  camera1080 game1080 dream-590 cdef-dance ananta exvs ikiru zero-ad manifold-garden screen720 \
  --preset mac-dev2 --encoder "$D/bin/wmedia_bench" \
  --set INTER8_RATE=16 --set INTER4_TRELLIS=1 --set SEARCH=4,16,180 \
  --set TREE_ALLOCATION=log --set B_QP=6,0 > "$D/picture-roles.csv"
```

Use `ffprobe` packet positions in display order. Count every byte, including parameter sets and any SEI. Determine reference status from `nal_ref_idc` of the coded slices. Include reference B pictures with reference P pictures, and treat non-reference P pictures as disposable. Use `ffprobe -debug qp` in the same serial decode to measure the population standard deviation of macroblock QP within each picture. Average the deviations across pictures with the same role before interpolation. The grid includes inherited values for skipped blocks. A role missing at a contributing endpoint has no QP statistic.

| Measurement | Windows | x264 medium | wmedia | Paired change | Higher in wmedia |
|---|---:|---:|---:|---:|---:|
| Intra bytes (%) | 10 | 23.96 | 22.13 | +0.67 | 5 |
| Reference P bytes (%) | 10 | 47.70 | 66.87 | +13.88 | 9 |
| Reference B bytes (%) | 10 | 11.11 | 0.00 | −11.11 | 0 |
| Inter reference bytes (%) | 10 | 62.56 | 66.87 | +1.87 | 7 |
| Disposable bytes (%) | 10 | 12.87 | 8.25 | −3.19 | 2 |
| Intra pictures | 10 | 2.00 | 2.00 | +0.00 | 0 |
| Inter reference pictures | 10 | 62.00 | 67.50 | +5.00 | 8 |
| Disposable pictures | 10 | 56.00 | 50.00 | −5.00 | 2 |
| Intra mean QP | 10 | 25.86 | 26.22 | +0.26 | 6 |
| Inter reference mean QP | 10 | 29.55 | 32.08 | +1.32 | 10 |
| Disposable mean QP | 9 | 32.61 | 40.13 | +6.15 | 9 |
| Intra QP SD | 10 | 4.21 | 1.50 | −2.17 | 0 |
| Inter reference QP SD | 10 | 4.27 | 1.44 | −2.63 | 0 |
| Disposable QP SD | 9 | 4.15 | 1.01 | −3.21 | 0 |

All 40 bracketing streams matched the archived quality run and accounted for 4,800 pictures. Changes in byte shares are in percentage points. Counts are interpolated estimates per 120 pictures. Screen 720 had no wmedia disposable pictures in this comparison.

Grouping P and B references together reduces the apparent gap in rate allocation considerably. In every window wmedia had a narrower QP distribution within its references and a higher mean QP on inter references. The size of the gap suggests a test of spatial allocation alongside temporal allocation. A wider QP distribution by itself is no measure of coding efficiency.

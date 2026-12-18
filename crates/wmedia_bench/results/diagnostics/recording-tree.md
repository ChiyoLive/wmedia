# Flat areas and temporal QP in Recording

[Earlier allocation](allocation.md) · [Search and rate control](search.md) · [Measurement protocol](../tracks_protocol.md)

A flat preview offers little evidence about motion. It can still tell us that the same location has remained similar. Recording uses that evidence to choose which reference blocks to improve over its 40-picture lookahead.

## Method

Use the [same inputs and four CRF points](allocation.md#method) as in the first logarithmic trial. Keep x264 medium fixed. The threshold baseline includes tighter P search and the two P inter trellises. The first logarithmic trial also sets `TREE_ALLOCATION=log` and `B_QP=6,0`. The revision at `cf240aa` uses the same options. The public default remains `TemporalModel::Thresholds`.

* For a 4×4 luma preview with less than 16 total absolute deviation from its rounded mean, test the same location in the preceding picture. If the sum of absolute differences is `d`, give the zero vector `12 × max(16 − d, 0)` units out of 256. This also lets a motion path continue through that location. All links still stop at the existing analysis boundaries.
* Before combining temporal and spatial AQ, average each temporal offset with its four direct neighbours. Give the centre half the weight and each neighbour one eighth, replicate edges and round ties away from zero. One saved row suffices. Spatial AQ keeps the original source measurements.
* In Recording CRF, raise the picture QP adjustment from +2 to +3 to moderate the increase in stream size on static scenes. This affects the CRF scale. Measure actual rate separately. Live keeps +2 and the earlier matching and allocation rules.

These are development quality results. The main set covers 31 windows from 26 works. The [motion supplement](../../datasets/motion-dev.csv) covers four windows from three works. Both sets inform development decisions. Validation and final media stayed sealed during these trials.

The release binary at this revision reproduced 281 archived bitstream hashes across 49,080 frames. That includes all 140 Recording outputs for the smoothed map and all 141 Live outputs for the first logarithmic model. The replay checked picture counts, packet sizes, maximum queue occupancy (41 in Recording and 11 in Live) and available ABR credit.

## What passed

Each metric gives median BD-rate against the control. The last column counts windows where all three individual BD-rates are at most +10%. Speed has a separate gate.

| Set and configuration | PSNR | SSIM dB | VMAF | Quality passed |
|---|---:|---:|---:|---:|
| Main, [mac-dev2](dev2.md) | +12.12% | +26.80% | +15.06% | 2/31 |
| Main, thresholds with search and trellis changes | +11.34% | +19.64% | +12.50% | 4/31 |
| Main, first logarithmic trial | +8.42% | +19.01% | +7.61% | 4/31 |
| Main, flat reuse and +3 | +6.36% | +16.02% | +9.27% | 9/31 |
| Main, also smooth the map | +6.54% | +16.00% | +8.93% | 9/31 |
| Motion, mac-dev2 | +25.34% | +21.10% | +34.12% | 0/4 |
| Motion, thresholds with search and trellis changes | +22.58% | +14.02% | +26.03% | 0/4 |
| Motion, first logarithmic trial | +20.77% | +14.24% | +26.55% | 0/4 |
| Motion, flat reuse and +3 | +21.10% | +15.26% | +27.58% | 0/4 |
| Motion, also smooth the map | +20.79% | +14.98% | +27.04% | 0/4 |

All 22 remaining main misses exceed the SSIM limit. Eleven miss PSNR and 14 miss VMAF. The largest excess rates are Dream 590 PSNR (+22.95%), Ikiru SSIM (+40.69%) and Game 720 VMAF (+29.45%). On the motion set every window now misses all three limits.

## Direct comparisons

Compare the smoothed version with each version named on the left over the overlapping **quality** range of each pair of wmedia curves. Parentheses count wins. The rate column is the median over windows of the mean percentage rate change at the four nominal CRF points. The direct BD-rate measures compression efficiency and the rate column measures calibration.

| Compared with | Same CRF | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|---:|
| Main, mac-dev2 | −5.52% | −6.78% (31) | −8.16% (31) | −9.30% (31) |
| Main, thresholds with search and trellis changes | −2.55% | −4.59% (31) | −3.25% (30) | −5.05% (31) |
| Main, first logarithmic trial | −9.28% | −0.84% (26) | −1.73% (28) | +0.19% (10) |
| Main, flat reuse and +3 | −0.18% | −0.06% (19) | −0.25% (23) | −0.19% (21) |
| Motion, mac-dev2 | −20.83% | −3.56% (4) | −2.64% (4) | −5.56% (4) |
| Motion, thresholds with search and trellis changes | −13.82% | −1.46% (3) | +0.39% (2) | −1.43% (3) |
| Motion, first logarithmic trial | −11.52% | +0.19% (1) | +0.62% (1) | +0.10% (1) |
| Motion, flat reuse and +3 | +0.35% | −0.22% (4) | −0.24% (4) | −0.27% (4) |

Smoothing alone helped all three motion metrics on all four windows. The underlying flat-area rule and calibration still cost SSIM overall on motion. Blue Sky regressed on all three metrics relative to the threshold baseline with search and trellis changes. Its SSIM cost was +2.64%.

At equal measured bitrate the revision improved PSNR, SSIM dB and VMAF on all 26 works over mac-dev2. Use [`--by-content`](../../README.md#quality-at-common-bitrates) to give related windows a single vote. The median gains were +0.431 dB, +0.375 dB and +0.737 VMAF points. Omitting any one work left median SSIM gains of +0.363 to +0.388 dB. This includes search and trellis changes. Isolating the tree and B offset changes gave +0.157 dB with 25 of 26 works improving.

## Isolate the mechanism

Keep the +2 adjustment from the first logarithmic trial to separate the new dependency estimates from the later CRF change. Use the [ten diagnostic windows](tool-sensitivity.md#method) plus Mini Metro, We Are Football, Camera 720, Probably Stolen, Circus 1080, Kindred Zia, Omuomu and Pac-Man 256. Compare each change with the first logarithmic trial on the same 18 windows. These short screens measured PSNR and SSIM only.

| Change at +2 | PSNR | SSIM dB |
|---|---:|---:|
| Flat reuse | −0.80% (16) | −1.56% (17) |
| Smooth the map | −0.34% (14) | −0.42% (15) |
| Both | −1.07% (17) | −1.72% (17) |

For the final map ablation on the ten diagnostic windows, keep the new links and replace both the proposed offsets and the picture adjustment with zeros. The neutral run must use the new links because motion search and B scheduling also use them. Only eight of the 40 neutral streams matched the earlier neutral test. For the full removal follow the [same procedure](allocation.md#removing-a-feature-from-the-candidate) with the B offset held at +6. A positive number is a cost of removing the feature.

| Removed | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| Temporal QP allocation | +3.78% (10) | +5.25% (9) | +4.10% (9) |
| Entire tree path | +8.29% (10) | +7.59% (9) | +7.26% (10) |

Removing temporal QP allocation cost 18.30% on CDEF Dance and saved 0.71% on Camera 1080 at equal SSIM. The benefit varies substantially with the material. The [x264 option test](tool-sensitivity.md) also changes that encoder's own rate control and picture decisions.

## Extend the shared interval

Use the [CRF tail check](../../README.md#recording-at-lower-bitrates) on the ten diagnostic windows. Keep the reference fixed and compare the smoothed map with the threshold baseline that already has the search and trellis changes. Report median direct BD-rate, wins and median coverage of the reference quality span.

| Last wmedia CRF | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| 37 | −3.01% (10), 58.01% | −2.20% (9), 62.84% | −3.65% (10), 40.79% |
| 42 | −3.04% (10), 91.21% | −2.31% (8), 92.54% | −2.89% (9), 82.34% |
| 47 | −3.32% (9), 100% | −2.49% (8), 100% | −3.36% (9), 100% |

The expanded interval covered all of the reference quality span in 29 comparisons and 93.04% for Dream 590 SSIM. Screen 720 went from a 5.88% VMAF saving to a 2.61% cost. Keep this sensitivity visible when choosing the next experiment.

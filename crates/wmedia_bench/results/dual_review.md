# Reference selection and cross-picture decisions on Apple M1

The [original targets](tracks_protocol.md) apply to every clip and resolution. Build `96c13ef` uses four workers, 120 frames at 60 Hz, GOP limit 60 and `aq-tree-b-rdo-angles` throughout. The six inputs are resampled. Controls are the same x264 veryfast VBV and medium CRF rows used by the [previous P-picture review](anchor_rdo_review.md). Both wmedia modes allow one disposable B picture between anchors. Each x264 preset keeps its normal B policy.

## Results

All three BD-rate gaps have to be at most +10% per curve. 3 of 12 curves met this target. 9 of 12 midpoints reached both 60 fps and 95% of the reference throughput. Only the two Live desktop curves met both checks. Relative to the previous build, 28 of 36 rate comparisons improved, 6 were unchanged at reported precision and 2 regressed. Lower BD-rate is better.

| Mode | Clip | PSNR | SSIM | VMAF | fps | x264 fps | Ratio |
|---|---|---:|---:|---:|---:|---:|---:|
| Live | camera1080 | +10.78% | +34.38% | -4.45% | 83.5 | 82.9 | 100.8% |
| Live | camera720 | +15.39% | +36.76% | +4.68% | 162.9 | 207.2 | 78.6% |
| Live | game1080 | +12.53% | +16.61% | +5.83% | 101.2 | 107.6 | 94.1% |
| Live | game720 | +7.49% | +5.64% | +9.02% | 218.1 | 258.4 | 84.4% |
| Live | screen1080 | -48.70% | -40.26% | -45.07% | 369.5 | 289.4 | 127.7% |
| Live | screen720 | -48.89% | -41.52% | -44.94% | 681.3 | 665.4 | 102.4% |
| Recording | camera1080 | +27.51% | +41.49% | +3.63% | 74.3 | 50.8 | 146.4% |
| Recording | camera720 | +29.37% | +35.62% | +13.30% | 143.8 | 114.0 | 126.2% |
| Recording | game1080 | +38.14% | +48.21% | +30.49% | 95.1 | 75.9 | 125.4% |
| Recording | game720 | +40.69% | +46.60% | +45.61% | 192.0 | 162.0 | 118.5% |
| Recording | screen1080 | +3.85% | +15.13% | +12.96% | 290.6 | 187.5 | 155.0% |
| Recording | screen720 | +7.29% | +17.67% | +22.13% | 668.9 | 405.4 | 165.0% |

The [quality data](dual_quality.csv) includes all 48 candidate points and the original 48 controls. FFmpeg decoded every candidate with strict error handling. All bytes matched the internal reconstruction in display order. Verification used the final binary for the two Live desktop curves. The other curves were verified on earlier builds. A fresh encode of all 48 points with the final binary reproduced the hashes and [packet totals](dual_cost.csv). The [paired screen](dual_screen.csv) uses AB, BA, AB ordering and separate runs without reconstruction output. The [summary](dual_summary.csv) checks the timed candidate hashes again and includes CPU, memory and unpaced residence times. Compare process throughput including startup and drain. Only the midpoint of each ladder was timed. No buffered track passes. This run does not qualify native captures, Windows or ZeroLatency.

The three speed misses are Live camera720 at 78.6% of x264, game720 at 84.4% and game1080 at 94.1%. All three exceeded 60 fps. Recording reached 118.5% to 165.0% of its reference, leaving more room for search at those points. Expanding the search equally in both modes risks widening the Live speed gaps.

Use the [reproduction commands](rdo_review.md#reproduction) at the revision above. To check the archived results after building the example, run the following from the repository root.

```sh
B=crates/wmedia_bench
R=$B/results
python3 "$B/tools/report.py" "$R/dual_quality.csv" "$R/dual_screen.csv" | cmp - "$R/dual_summary.csv"
```

## Decisions and costs

- Reordered Recording RDO uses the two short-term slots already in the SPS. The older anchor can nominate a whole 16×16 predictor from zero motion, its predictor, the recent motion, twice that motion or its sum with collocated motion. A rate-weighted SATD screen can replace the second finalist. The finalists compete on reconstructed YUV squared error and fractional CABAC cost. Reference indices affect signalling, skip inference, motion prediction and deblocking. A retry cannot advance the pair. An IDR invalidates the older anchor.
- Recording CRF with RDO, temporal AQ and a B limit of two or three caches a sparse motion cost for each available distance at admission. It samples up to 160 blocks of a quarter-resolution grid per distance. Dynamic programming prices complete groups across at most 12 queued pictures with a common endpoint. Relative anchor multipliers are 1, 1.1, 1.6 and 2.3 for zero through three disposable pictures. Each intermediate costs one third of its better one-sided estimate. Cuts, forced IDRs, flashes, motion checks and rate changes can still shorten a group. No extra full input frames are retained.
- If the first transition of a GOP exceeds eight luma levels on the preview grid without crossing a control or scene boundary, the encoder protects its IDR. In reordered RDO the QP offset is −3 for Live ABR and −5 for Recording CRF. In those GOPs, Recording offsets paired P pictures by +4 for odd reference numbers and −1 for even numbers. This gives the next P a chance to predict past a coarser anchor. The parity resets on IDR and survives frame number wrap. Unpaired P pictures keep the existing policy. The first transition is a heuristic and can misclassify a long GOP.
- Live ABR keeps one active P reference. In a moving GOP it permits pairing at controller QP up to 40 and motion above one on both sides. In other GOPs it retains QP 32 and motion above eight. Both require at least half the VBV credit. For a quiet GOP, a non-flash P picture with preview distance at most one can try a larger skip error budget on independent bands. At most five of the 256 samples may exceed the reconstruction tolerance. Each accepted skip still checks luma and both chroma planes.

## Selection evidence

The [trial table](dual_trials.csv) uses the original quality controls and four points per curve. Timing from overlapping exploratory runs is excluded. The short trials guided selection on this corpus. They are not a held-out validation set.

| Trial | Difference under test |
|---|---|
| two | Second P reference in both modes, original GOP scheduling |
| wide | Wider integer search and pan hints with two references |
| cheap | Screen older motion by sampled SAD before SATD |
| split | Also let 8×8 quadrants choose different references |
| two2, two3 | Greedy scheduling up to two or three B pictures |
| dp1, dp3 | Uniform anchor weights in group planning, B limits one and three |
| span | Increasing interval prices with a limit of three |
| gap | Anchor weights 1, 0.9, 1.6, 2.5 and one quarter for intermediates |
| key, key9, key13 | Recording moving IDR offsets −5, −9, −13 |
| fine | Apply the −5 offset to low-motion IDRs too |
| layer, layerhd | Alternate +4 and −1 on paired Recording P pictures even for low motion |
| flat | Alternate +8 and 0 instead |
| final3 | Selected Recording policy with the B limit raised to three |
| budget | Update Live rate feedback over the whole group |
| open, openhd | Group feedback with QP 40 and motion threshold one |
| idr3, open44 | Coarser short-reuse IDRs with group feedback, including a QP 44 gate in open44 |
| improve | Finer short-reuse IDRs with group feedback |
| solo, solo7, solo7hd | Per-packet feedback, QP 40 and motion threshold one, B offsets +9 or +7 |
| protect, protecthd | As solo, −3 for IDRs with fewer than four preview reuses |
| deep | −5 on moving Live IDRs |
| all-motion | Build `a487152` with −3 on moving Live IDRs and lower pairing threshold for all GOPs |
| high, sustained | Raise the motion threshold or require three large changes in up to six transitions |
| still | Require a quiet GOP and frame before checking bands, with zero sample misses |
| quiet, strict | Band-only skip detection with up to five or zero sample misses before adding the frame check |

The extra P reference alone reduced the 1080p Recording game SSIM gap from +69.22% to +65.34%. Protecting the IDR reduced it to +51.95%. Alternating paired P quality took it to +48.21%. The same alternation raised the 1080p camera gap from +41.49% to +48.67%, so it is limited to moving GOPs. With a B limit of three, group planning reduced the 720p camera gap from +58.88% to +36.12% before adding the new QP policy. With that policy, a limit of one still wins on both 720p motion clips.

Live game720 now passes all three quality tests. Applying the more permissive pairing policy to all GOPs raised the camera1080 SSIM gap from +34.38% to +38.39%. Requiring motion at the start of the GOP restored both camera curves. With only the strict band check, game1080 PSNR at 4 Mbps fell from 37.88 to 37.57 dB. Adding the frame check restored 37.88 dB. The game1080 VMAF gap still increased from +4.18% to +5.83%. Recording camera1080 VMAF rose from +3.58% to +3.63%.

The strict band test after the frame check (`d60e4b0`) yielded 602.4 fps on screen720 and 311.1 fps on screen1080, or 90.7% and 104.1% of the paired reference. Allowing five sample misses on quiet frames yielded 681.3 and 369.5 fps respectively. All 40 hashes outside the Live desktop curves were unchanged.

Separate regression encodes on the final binary matched all 24 [ZeroLatency hashes](tracks_quality.csv) and all 48 [buffered IDR/P temporal AQ hashes](tree_quality.csv). These confirm unchanged output on the archived inputs. The ZeroLatency speed ladder was not repeated.

## Remaining architecture decision

The [packet attribution](dual_budget.csv) repeats the [zero-cost diagnostic](rdo_review.md#attribution). At unchanged decoded scores, removing all B bytes leaves Recording game SSIM gaps of +32.10% and +32.26% at 720p and 1080p. Removing all IDR bytes alone leaves +4.79% and +11.72%. Even removing both leaves Live camera gaps of +26.89% and +27.03%. This diagnostic isolates direct byte savings. Changing a reference can also change subsequent predictions and quality.

The planner estimates groups with source pictures. Temporal AQ still propagates along adjacent display pictures. The encoder chooses among reconstructed anchors later. A shared plan would give those stages the same picture identities and reference lifetimes, allowing estimated reuse to affect the current choice. The current two reference slots and binary reference index cannot represent a third short-term anchor. The stream configuration couples two reference slots to one frame of display reordering. Search effort can be selected after obtaining a stream snapshot.

Evaluate a bounded decoded picture buffer and explicit reference policy before adding more references. Start by reproducing the two-slot streams, including retry, reset, forced IDR and timestamp behavior. Change the advertised capacity only through explicit session configuration before publishing a stream. Measure additional P references separately from reference B pictures and longer reorder delays. Keep the critical path for Live short. Use the same reference identities to measure the cost of waiting for completed rows before considering frame-level parallelism. The [reference controls](anchor_rdo_review.md#recording-game-reference-controls) give no reason to expect reference count alone to close the remaining gap.

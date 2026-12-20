# R19 H.264 search of the older reference on Apple M1

## Why the older anchor was rarely available to the search

Recording already retains two P references when using RDO and reordering. The recent reference is evaluated first. Previously, a good recent prediction bypassed both the intra search and the older reference because both used the same cutoff. A recently occluded background or a recurring texture can have a good match in the most recent picture and a better one in the preceding anchor.

The optional `MotionTuning::older_threshold` separates these decisions. If the recent SATD cost including signalling is strictly greater than the threshold times the macroblock price, the older reference can compete. This still requires two active references, a usable recent motion candidate and a full cost estimate. Exact matches, simple predictions and early skips keep their shortcuts. The motion search checks the index-one predictor, zero, a motion continuation, twice the current displacement and the current displacement. A shortlisted older prediction must still win the reconstruction and CABAC comparison. The existing intra threshold, partition choices and maximum of two reconstruction trials per block are unchanged.

The control uses `None`, which follows the intra threshold of 160, and four estimated bits for the older reference. The candidate uses `Some(64)` and one bit. This discounts the signalling estimate during shortlisting only. Both builds encode the actual reference index. Live normally searches only the recent P reference, so that experiment also explicitly enables two references. The library defaults remain unchanged.

## Selection

The initial comparisons used the encoder's reconstruction and measured Annex B lengths. They omit VMAF and provide no timing evidence. The full comparisons below use the [track protocol](../tracks_protocol.md) with independent decoding.

- The [motion experiment](motion.csv) covers 72 encodes. The first two variant fields enable diagonal quarter-sample probes and older-reference search below the intra cutoff, respectively. Zero disables each extension. Otherwise the field minus one gives the price multiplier used as its threshold. The third field prices the older reference. With diagonal probes alone, game720 SSIM BD-rate rose from +42.958% to +43.221%. With just the extra reference search and one bit of overhead it fell to +39.594%.
- The [older reference experiment](older.csv) covers 64 encodes. The fields give threshold, reference overhead, candidate mask for low-cost blocks and maximum percentage of the recent cost. Mask bits follow the five candidates listed above. Requiring a 10% predicted saving before the reconstruction trial raised game720 SSIM BD-rate to +44.796%. At a threshold of 64, testing all five and admitting any strict improvement gave +39.637% on game720 and +31.249% on camera720. A threshold of zero gave +39.594% and +31.275%. We kept 64 to skip more work.
- The [Live experiment](dual.csv) covers 48 encodes with both references enabled and the same four fields. The selected configuration lowered camera1080 SSIM BD-rate from +22.091% to +21.510% in this screen.

## Recording quality

[Decoded points](recording.csv) · [Curves](recording-curves.csv) · [Control](../r9/recording-curves.csv)

The six fixed clips use the original x264 medium reference rows at CRF 22, 27, 32 and 37. The control was re-encoded on the new build with the two motion settings left at their defaults. All 24 control hashes matched R9. For the candidate, the independent FFmpeg decode had to match every reconstructed I420 frame in display order. The encoder reached 41 pictures in flight. The rates are measured Annex B lengths. Each cell gives the old and new BD-rate in percent. Lower is better.

| Clip | PSNR | SSIM in dB | VMAF |
|---|---:|---:|---:|
| camera720 | 24.350 → 23.258 | 32.430 → 31.249 | 12.459 → 12.045 |
| camera1080 | 20.351 → 19.272 | 34.370 → 32.844 | 1.962 → 1.462 |
| game720 | 32.290 → 29.232 | 42.958 → 39.637 | 38.228 → 36.710 |
| game1080 | 31.240 → 30.306 | 51.021 → 49.996 | 25.416 → 24.397 |
| screen720 | 6.433 → 6.416 | 16.831 → 16.745 | 21.306 → 21.189 |
| screen1080 | 3.405 → 3.283 | 14.736 → 14.527 | 13.191 → 13.170 |

Every curve improved, but none meets the +10% limit on all three measures. The screen differences are small. The largest reduction is 3.321 percentage points in game720 SSIM. These results use the Recording control's pixel-domain intra search. The [R18 directional option](../r18/README.md) remains off for Recording.

## Live check

[Decoded points](live.csv) · [Curves](live-curves.csv) · [Control](../r18/live-curves.csv)

These twelve points use x264 veryfast, 120 frames at 60 Hz, the one-second buffer check and eleven pictures in flight. The control reproduced the R18 hashes. The two camera clips still miss SSIM. CDEF Dance passes all three quality tests but fails the throughput test below. Leave Live on R18.

| Clip | PSNR | SSIM in dB | VMAF |
|---|---:|---:|---:|
| camera720 | 4.351 → 4.100 | 17.589 → 17.285 | −6.246 → −6.301 |
| camera1080 | 1.901 → 1.557 | 22.091 → 21.510 | −13.567 → −13.448 |
| CDEF Dance | −2.480 → −6.204 | 6.659 → 4.080 | −0.912 → −5.151 |

## Speed on Apple M1

Builds, tests, verification and speed measurements ran serially. Each timing group used three fresh pairs in AB, BA, AB order. The [load guard](../tracks_protocol.md#timing-isolation) waited for at most 0.8 busy cores before each group. A group with more than 1.0 background core on average or 1.5 during a single run was discarded in full. The first Recording point waited through one 120-second preflight timeout before retrying. Five Recording groups, one Live group and one direct build comparison were rejected and replaced. No repeat group was discarded.

| Set | Passes | Lowest fps | Lowest % of reference |
|---|---:|---:|---:|
| Recording fixed | 24/24 | 69.611 | 145.946 |
| Recording repeats | 9/9 | 69.983 | 143.483 |
| Live selected points | 3/4 | 98.044 | 92.720 |
| Live repeats | 3/4 | 97.151 | 90.325 |

The lowest Recording throughput occurred at camera1080 CRF 22 in both runs. All six CRF 22 points and all four camera1080 points were repeated. At CDEF Dance 16 Mbps, Live missed the 95% requirement in all six pairs. At 8 Mbps it reached 97.276% and 96.382%. These selected points do not certify Live. The R19 Recording configuration is the new fixed-set candidate. No full development, validation, test or native Windows results are claimed.

[Recording summary](recording-timing-summary.csv) · [Runs](recording-timing.csv) · [Load](recording-timing-load.csv) · [Repeat summary](recording-repeat-summary.csv) · [Runs](recording-repeat.csv) · [Load](recording-repeat-load.csv)

[Live summary](live-timing-summary.csv) · [Runs](live-timing.csv) · [Load](live-timing-load.csv) · [Repeat summary](live-repeat-summary.csv) · [Runs](live-repeat.csv) · [Load](live-repeat-load.csv)

A separate [Recording build comparison](recording-ab.csv) used the same [load checks](recording-ab-load.csv). Each change compares the medians of three runs per build. At CRF 37, measured throughput fell by 5.80% on camera1080 and 6.06% on game1080. A single group per point cannot establish repeatability for small timing differences.

| Clip | CRF | Control fps | Candidate fps | Change in CPU s/s |
|---|---:|---:|---:|---:|
| camera720 | 22 | 146.62 | 146.91 | +0.19% |
| camera1080 | 22 | 69.41 | 69.41 | +0.58% |
| camera1080 | 37 | 190.27 | 179.24 | +6.93% |
| game720 | 22 | 203.09 | 198.65 | +2.14% |
| game1080 | 22 | 96.88 | 95.65 | +1.55% |
| game1080 | 37 | 168.57 | 158.36 | +4.89% |
| screen720 | 22 | 689.26 | 702.29 | −0.38% |
| screen1080 | 22 | 327.21 | 313.95 | +5.01% |

## Reproduction

In a clean environment apply the [Recording control](../r9/README.md#reproduction) or [Live control](../r18/README.md#reproduction). Use `aq-tree-b-rdo-angles`. Set `WMEDIA_BENCH_OLDER_SEARCH=64,1` for the candidate only. The measured R19 executable has SHA-256 `c89ed21ad8273b89023a441aa7cedd0bb8f97f62d865c3ebc8e2a67ccafc26da`. The direct control executable is R18 with SHA-256 `3af5d73b9df39e9ec7a01e6b3cd968796ce173076321c4a5f8303670d05e0b88`.

Recompute the archived results from the repository root.

```bash
B=crates/wmedia_bench
R="$B/results/r19"
cargo build --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
for track in recording live; do
  target/release/examples/track_bd --full-precision "$R/$track.csv"
  for run in timing repeat; do
    python3 "$B/tools/report.py" "$R/$track.csv" "$R/$track-$run.csv" --load-log "$R/$track-$run-load.csv"
  done
done
```

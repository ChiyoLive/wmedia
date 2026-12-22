# R18 H.264 directional luma prediction on Apple M1

## What changed

With directional intra search enabled, the optional `Tuning::intra_satd` switch ranks the DC, horizontal, vertical and six angular predictions with the sum of absolute Hadamard coefficients. Intra4×4 uses the existing 4×4 transform divided by two. Intra8×8 uses one separable 8×8 transform, rounding the magnitude sum divided by four. A mode that differs from the predicted mode costs three price units at both sizes. The encoder still reconstructs from the H.264 transform and quantizer. The switch defaults to off. Selecting a new encoding mode clears directional search.

The new DSP primitive has a portable implementation and an AArch64 NEON implementation. The maximum coefficient magnitude is 64 × 255. The NEON path widens the absolute values during accumulation. Tests compare both implementations using zero, constant, impulse, quadrant and random inputs. A separate test exercises serial and parallel encoding, bitrate changes and forced refreshes. Windows execution remains unverified.

## Where Recording spends bits

[Per-plane measurements](planes.csv) use FFmpeg to group decoded pictures by type. These diagnostic points compare different CRFs in roughly similar bitrate ranges. Each row reports the whole stream rate, mean picture size within that group, mean per-frame SSIM and mean squared errors. Picture membership differs between encoders. The table cannot establish a BD-rate or isolate the causal effect of the B count.

| 720p clip | Encoder and CRF | kbps | P count | B count | P luma SSIM | B luma SSIM |
|---|---|---:|---:|---:|---:|---:|
| Camera | wmedia 32 | 3240.920 | 77 | 41 | 0.969631 | 0.961077 |
| Camera | x264 22 | 3661.512 | 30 | 88 | 0.976392 | 0.972774 |
| Game | wmedia 32 | 3134.548 | 75 | 43 | 0.985167 | 0.983384 |
| Game | x264 22 | 3252.744 | 50 | 68 | 0.990986 | 0.990571 |
| Screen | wmedia 32 | 500.376 | 118 | 0 | 0.995464 | — |
| Screen | x264 22 | 533.008 | 33 | 85 | 0.996845 | 0.996907 |

On screen720 the two wmedia I pictures average 45,386 bytes and account for about 72.6% of the stream. On both motion clips the luma gap appears in P as well as B pictures. Changing B quantization alone leaves the anchor quality problem in place.

## Candidate selection

The [752 preliminary encodes](trials.csv) use reconstructed I420 and actual Annex B lengths. Only the independent decoded comparisons below include VMAF. Preliminary rows contain no speed evidence. The `b_count` field counts packets whose presentation timestamp is below the running maximum. The trial names identify local prototypes. Their underscore-separated parameters have the following meanings.

| Trial | Fields in order |
|---|---|
| r18qp | Two paired-P offsets, disposable B offset, motion IDR offset |
| r18ac | Magnitude limits for chroma AC, chroma DC, 8×8 luma and grouped 4×4 luma |
| r18bmode | Vector price cap, single, bidirectional and non-direct costs, early exit |
| r18color | Chroma QP offset |
| r18still | Reused IDR discount, still P offset, stationary miss allowance |
| r18aq | Spatial activity slope in quarters, temporal multiplier |
| r18filter | Deblocking offset in steps of two, spatial slope in quarters with zero selecting the existing slope |
| r18trellis | Approximate CABAC rate weights in sixteenths for intra and inter 4×4 quantization |
| r18mode4 | Reconstruction cost weight in sixteenths and mode penalty for 4×4 |
| r18satd | 4×4 and tiled 8×8 direction penalties, zero selects pixel differences |
| r18sa8d | 4×4 and full 8×8 direction penalties, zero selects pixel differences |

[Stronger spatial AQ](aq4.csv) brought screen1080 Recording SSIM BD-rate to +8.325% but increased VMAF BD-rate to +17.409%. The [tiled transform](ang3.csv) brought camera1080 Live SSIM to +22.948%. We selected the full 8×8 version with penalties of three for both sizes and kept these parameters fixed across clips and rates.

## Decoded quality

All comparisons use the [track protocol](../tracks_protocol.md). Each metric must independently reach at most +10% BD-rate over the shared quality interval. Smaller values are better. The [Live points](live.csv) use R17's x264 veryfast rows. [Recording points](recording.csv) use R9's x264 medium rows. Original references and candidate controls use the same sources, frame counts, GOP limit, rate ladders and tool settings as their respective prior comparisons.

The [hash replay](replay.csv) covers all 40 Live and 24 Recording points. Disabling the option reproduced every control hash. With the option enabled, 32 prototype streams were independently decoded and matched byte for byte by the final encoder. The remaining 32 went through independent decoding on the final build. The verification checks decoded frames against reconstruction and measures PSNR, SSIM and VMAF. The maximum number of pictures in flight was 11 for Live and 41 for Recording. Live also checked the one-second buffer. No holdout inputs were used.

| Live clip | PSNR | SSIM | VMAF | R17 SSIM |
|---|---:|---:|---:|---:|
| camera720 | +4.351 | +17.589 | −6.246 | +18.955 |
| camera1080 | +1.901 | +22.091 | −13.567 | +23.806 |
| game720 | +0.921 | −1.915 | −0.959 | −1.461 |
| game1080 | +1.169 | +3.215 | −1.625 | +4.402 |
| screen720 | −49.301 | −44.795 | −44.039 | −44.230 |
| screen1080 | −49.360 | −43.603 | −43.955 | −43.279 |
| CDEF Dance | −2.480 | +6.659 | −0.912 | +8.380 |
| EXVS | +4.108 | +5.601 | +0.571 | +9.148 |
| Ananta | +34.861 | +34.347 | +11.432 | +37.144 |
| Zero AD | +25.918 | +25.553 | +17.978 | +27.494 |

[Live curves](live-curves.csv) improved in PSNR and SSIM on all ten clips. VMAF regressed slightly on game720 and both screen clips. Four of six fixed clips and two of four selected development clips still pass all three metrics. The four development excerpts use 120 frames at 60 Hz. There is no new full development result.

[Recording curves](recording-curves.csv) improved on all three measures on the four motion clips. Game1080 SSIM remains at +49.747%, down from +51.021%. On screen720 SSIM rose from +16.831% to +17.477% and VMAF from +21.306% to +22.374%. Screen1080 also lost ground on both metrics. None of the six clips passes all three limits. We kept the Recording control and did not time this candidate on that track.

## Timing on Apple M1

Builds, tests, quality checks and speed comparisons ran separately. Each point uses three alternating pairs of fresh processes in AB, BA, AB order. Both 60 fps and 95% of reference median speed are required. The guard waits for at most 0.8 background cores before starting. A mean above 1.0 or a single run above 1.5 discards the whole group. One CDEF Dance group at 2 Mbps peaked at 1.78 background cores and was replaced. No repeat group was rejected. One build comparison waited out a 120-second busy period before retrying.

| Live set | Speed passes | Lowest fps | Lowest % of x264 |
|---|---:|---:|---:|
| Fixed | 24/24 | 103.609 | 104.688 |
| Selected development | 16/16 | 132.419 | 98.390 |
| Fixed repeats | 12/12 | 104.279 | 107.990 |
| Selected development repeats | 6/6 | 142.867 | 99.092 |

[First summary](live-timing-summary.csv) · [Runs](live-timing.csv) · [Load](live-timing-load.csv) · [Repeat summary](live-repeat-summary.csv) · [Runs](live-repeat.csv) · [Load](live-repeat-load.csv)

CDEF Dance at 8 Mbps reached 98.390% and 102.093% of x264. At 16 Mbps it reached 100.449% and 99.092%. All twelve pairs passed. Zero AD at 2 Mbps reached 104.820% and 106.000%. A [direct comparison with R17](live-ab.csv) under the [same load checks](live-ab-load.csv) shows how much of the previous margin was spent. Each row below uses one three-pair group with medians per build. The differences include changed bit allocation and prediction decisions. Small differences need further repeats before attributing a speed gain to the change.

| Input | Mbps | R17 fps | R18 fps | Change in CPU s/s |
|---|---:|---:|---:|---:|
| camera720 | 8 | 233.53 | 227.22 | +2.65% |
| camera1080 | 16 | 105.17 | 104.19 | +1.95% |
| game720 | 8 | 309.31 | 308.21 | +1.08% |
| game1080 | 16 | 146.88 | 148.61 | −0.72% |
| screen1080 | 16 | 450.47 | 467.83 | −2.69% |
| CDEF Dance | 8 | 184.49 | 184.38 | 0.00% |
| CDEF Dance | 16 | 148.95 | 143.02 | +3.31% |
| Zero AD | 2 | 212.98 | 197.81 | +5.72% |

Zero AD slowed by 7.12% against R17 in this group. Its three quality gaps remain above target. The next optimization should check how much time goes to directional search and how much goes to extra inter work after the reconstructed references change.

## Reproduction

Start with the [R17 Live settings](../r17/README.md#reproduction) or [R9 Recording settings](../r9/README.md#reproduction) in separate clean environments. Use `aq-tree-b-rdo-angles` with `WMEDIA_BENCH_INTRA_SATD=1` for the candidate and leave the variable unset for the control. Finish all builds and verification runs before [timing](../tracks_protocol.md#timing-isolation).

The SHA-256 of the measured R18 executable is `3af5d73b9df39e9ec7a01e6b3cd968796ce173076321c4a5f8303670d05e0b88`. The R17 control is `d4e2dac8cfea228be4d4ef227969a2483c1a66462c0c9a14e3dc4f6a4cf4dcdc`.

Recompute the archived curves and speed summaries from the repository root.

```bash
B=crates/wmedia_bench
R="$B/results/r18"
cargo build --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
for table in live recording; do
  target/release/examples/track_bd --full-precision "$R/$table.csv"
done
for run in timing repeat; do
  python3 "$B/tools/report.py" "$R/live.csv" "$R/live-$run.csv" --load-log "$R/live-$run-load.csv"
done
```

# P2.11 coefficient decisions on Apple M1

Starting from the [B partition experiment](partition_review.md), keep the [reference engines, operating points and gates](tracks_protocol.md). These are motion-clip diagnostics. They cannot establish a pass. No settings vary by input. Quality runs use independent FFmpeg decoding with pixel comparisons. All process timing in this review comes from separate within-build runs.

## Pricing the last coefficient

The P-picture 8×8 luma trellis compares zero, the nearest level and the next smaller magnitude. An open prefix may extend with a zero or nonzero. A completed path ends on a nonzero or omits the whole block. Distortion uses the inverse basis norms before pixel rounding. The model uses the current CABAC contexts without updating them between coefficients. The actual macroblock writer still updates its contexts normally. This experiment leaves intra, B, 4×4 and chroma quantization alone.

The [trial data](coeff_trials.csv) and [points](coeff_points.csv) use the pinned x264 rows from [partition_quality.csv](partition_quality.csv). `q16` and `q16hd` use the full RDO bit price, `q8` uses half. All set B partition cost eight. The original candidate uses scalar rounding. Lower BD-rate is better.

| Mode | Input | Original SSIM % | Full price SSIM % | Original fps | Full price fps | CPU s/video s before | After |
|---|---|---:|---:|---:|---:|---:|---:|
| live | camera1080 | +34.375 | +36.418 | 85.683 | 80.447 | 2.188 | 2.345 |
| live | camera720 | +36.762 | +36.730 | 170.907 | 157.860 | 1.052 | 1.150 |
| live | game1080 | +16.514 | +16.065 | 103.145 | 101.114 | 1.641 | 1.703 |
| live | game720 | +5.547 | +4.505 | 224.005 | 224.193 | 0.732 | 0.747 |
| recording | camera1080 | +41.432 | +41.897 | 69.759 | 70.993 | 2.739 | 2.766 |
| recording | camera720 | +35.484 | +34.963 | 138.749 | 137.780 | 1.332 | 1.356 |
| recording | game1080 | +48.128 | +47.590 | 94.316 | 91.589 | 1.831 | 1.875 |
| recording | game720 | +46.421 | +43.219 | 184.049 | 185.069 | 0.877 | 0.890 |

[Timing pairs](coeff_timing.csv) use off/on, on/off, off/on at the screening point with parallel lookahead active on both sides. Hashes match the quality runs. No timing from the initial quality sweep enters these medians. Recording game720 PSNR improves from +40.46% to +37.49%, while VMAF moves from +45.53% to +45.54%. Live camera1080 regresses in PSNR, SSIM and CPU cost. Even the sign of the SSIM change differs between resolutions on the same source. Half price gives +41.16% SSIM on Live camera720. Keep this tool disabled by default.

## Committed residual cost

The optional statistics build records differences in the actual CABAC writer position before and after residual syntax. It includes outstanding carries and fractional interval cost. State rollback restores counters. [Totals](coeff_residual.csv) are in 1/256 bits across all 120 outputs. Divide by 2048 for byte equivalents. Statistics and timing builds produced the same hashes at all 16 points.

At Recording camera720 CRF 27, 8×8 inter luma falls from 594,368 to 486,718 equivalent bytes and total stream bytes from 1,423,311 to 1,311,053. In Live game720 at 4 Mbps the same category falls from 99,324 to 87,807, but intra luma, small transforms and chroma rise. Total bytes increase from 914,774 to 931,448. These are single operating points. Only the curves account for the change in reconstruction quality and rate.

## P motion cost sensitivity

Keep scalar rounding and change only `motion.p_vector_rate`, the price for vector differences in the recent-reference P shortlist. The default is 16 sixteenths. `vec8` and `vec8hd` halve that price. Live game720 SSIM falls from +5.55% to +5.30% and camera720 from +36.76% to +36.63%. Both signs reverse at 1080p, with game rising from +16.51% to +18.49% and camera from +34.38% to +35.02%. Removing the price (`vec0`) regresses both 720p curves.

A development build also allowed doubling the price (`vec32`). Camera720 SSIM reached +48.09%. Game720 at 1 Mbps failed to fit the VBV even at QP 51. The failed curve has no score and cannot pass. The public tuning range is 0–16. Replaying the unchanged defaults verified all 120 archived streams and packet totals across the three modes and two buffered tool sets.

The two sizes derive from the same short sources. Keep all six regression inputs and gates. Check independent native game, camera and desktop captures before selecting any content-dependent defaults.

## Reproduction

Use the [protocol](tracks_protocol.md) inputs with D set to their directory. Run with no other overrides. Use `f3aa49e` for the optimized scan and `805704b` for statistics. The first 720p runs used the same decision rule before the all-zero and empty-tail shortcuts. Disable statistics for all speed tests.

```sh
B=crates/wmedia_bench
cargo build --release --locked -p wmedia_bench --features rayon --bins --example track_bd
WMEDIA_BENCH_B_PARTITION=8 WMEDIA_BENCH_INTER8_RATE=16 python3 "$B/tools/tracks.py" recording quality "$D"/{game,camera}{720,1080}.yuv --tools aq-tree-b-rdo-angles --side candidate > q16.csv
awk -F, 'NR==1 || ($1=="recording" && $2 ~ /^(camera|game)/ && $4=="reference")' "$B/results/partition_quality.csv" > controls.csv
target/release/examples/track_bd controls.csv q16.csv
cargo build --release --locked -p wmedia_bench --features rayon,residual-stats --bins
E="$PWD/target/release/wmedia_bench"
D=$(cd "$D" && pwd)
(cd "$(mktemp -d)" && WMEDIA_BENCH_B_PARTITION=8 WMEDIA_BENCH_INTER8_RATE=16 "$E" --track recording aq-tree-b-rdo-angles 27 720 120 "$D/camera720.yuv")
```

The diagnostic writes `residual_q8,decode_index,pts,intra_y,inter4_y,inter8_y,chroma` to stderr per committed CABAC picture. Use a separate working directory for each invocation.

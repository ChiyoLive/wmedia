# Joint gradient refinement on Windows

Use `Tuning::live_balanced()` with `motion.gradient_refinement = true`. The benchmark switch is `WMEDIA_BENCH_PROJECTED=gradient`. This enables [projected search](../projected/README.md) and a local translation estimate. The option defaults to off. The [film holdout](../holdout/README.md) was excluded from development and these measurements.

## Motion estimate

Let `d` be source minus reference at the integer match. Form `x` and `y` from opposite horizontal and vertical neighbour differences of the reference. Each vector has 256 elements. Fit the linearized brightness equation by least squares using five dot products.

```
[ x·x  x·y ] [ qx ]       [ x·d ]
[ x·y  y·y ] [ qy ] = 8 × [ y·d ]
```

The factor eight accounts for two-pixel differences and quarter-pixel coordinates. The solver rounds to nearest with ties away from zero, then limits each displacement to ±3 quarter pixels. A missing margin, cropped block or singular matrix skips the estimate. The local linear model can fail on occlusions or sharp edges. Only run it when a nonzero axial offset wins full-grid verification. Try a distinct proposal once using actual H.264 interpolation. Accept it on strictly lower full SAD plus motion cost.

The gating rule was chosen on development inputs. Testing the estimate after every projected search cost 2.27% PSNR BD-rate on game1080 and saved 1.72% on camera720. Neither diagnostic is an independent validation.

## Measured compression

Each cell gives BD-rate in percent for PSNR / SSIM in dB / VMAF. Negative values save bits. Use actual Annex B rates and the shared quality range of each pair. The [quality data](quality.csv) include the same reference encodes used for the [Live comparison](../README.md). All 24 candidate streams passed strict FFmpeg decoding and matched the internal reconstruction.

| Clip | Relative to projected search | Relative to libx264 veryfast |
|---|---:|---:|
| camera720 | −1.07 / −0.73 / −0.70 | +9.76 / +31.03 / −0.47 |
| camera1080 | −1.10 / −0.80 / −0.67 | +6.02 / +30.60 / −9.04 |
| game720 | −0.82 / −0.72 / −0.32 | +5.82 / +3.32 / +3.85 |
| game1080 | +0.24 / +0.38 / +1.07 | +12.68 / +16.10 / +5.36 |
| screen720 | −0.008 / −0.003 / +0.238 | −30.16 / −20.84 / −33.78 |
| screen1080 | −0.11 / −0.07 / −0.12 | −28.28 / −16.75 / −32.39 |

Camera SSIM and game1080 still miss the [protocol](../../tracks_protocol.md) quality threshold. Both resolutions of a given work share the same source content. The screen curves cover a restricted common quality interval.

## Throughput

The [full sweep](timed.csv) and [summary](summary.csv) report median end-to-end fps as a percentage of the reference median. Both processes use four workers on the same i5-13400F with affinity 0xfff. They read 120 I420 frames at 60 Hz and drain to Annex B. Each point uses three pairs, reversing the order in the middle pair. The last column is a [separate highest-rate repeat](highest.csv). Double the column rates at 1080p.

| Clip | 1 Mb/s | 2 Mb/s | 4 Mb/s | 8 Mb/s | Repeat |
|---|---:|---:|---:|---:|---:|
| camera720 | 165.1 | 162.8 | 121.7 | 105.3 | 101.9 |
| camera1080 | 193.3 | 199.8 | 141.8 | 122.0 | 113.4 |
| game720 | 156.4 | 163.0 | 136.4 | 106.4 | 108.9 |
| game1080 | 158.7 | 165.6 | 143.1 | 117.5 | 121.4 |
| screen720 | 157.3 | 132.6 | 117.6 | 118.6 | 131.3 |
| screen1080 | 160.4 | 140.3 | 117.5 | 125.3 | 121.5 |

All 90 timed candidate hashes matched verified encodes. Re-encoding all points with the switch unset and with `1` reproduced all 48 earlier hashes. Startup, I/O, the different front ends and thread scheduling matter on short clips. The smallest repeat margin was 170.55 versus 167.31 fps at camera720, 8 Mb/s.

## Reproduction

Follow the [PowerShell instructions](../README.md#reproduction) with `$env:WMEDIA_BENCH_PROJECTED = 'gradient'` for both quality and timing. To isolate the search change, replace the reference rows in the quality CSV with the wmedia rows of [projected quality](../projected/quality.csv) relabelled as reference, then run `track_bd`. Run the following with the same affinity in a fresh shell for the standalone DSP comparison. On this machine the gradient estimate measured 397.57 ns scalar and 64.48 ns AVX2. Variance measured 58.70 and 11.81 ns respectively.

```powershell
cargo bench --locked -p wmedia_dsp --bench h264 -- 'gradient_offset|variance16' --warm-up-time 0.5 --measurement-time 2 --sample-size 50 --noplot
```

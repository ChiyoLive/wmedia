# Projected subpixel search on Windows

Use the [Live configuration and inputs](../README.md) with `WMEDIA_BENCH_PROJECTED=1` for all six clips. No input-specific parameters. The [film holdout](../holdout/README.md) was excluded. All results below use the same i5-13400F and four workers.

## Compression

The existing projected policy combines the minimum-cost offsets on the two axes. It checks that candidate, the best axial candidate and the spatial predictor against the integer match on the full grid. It accepts strict improvements only. Changing this search can change the bitstream.

Each entry gives BD-rate in percent for PSNR / SSIM in dB / VMAF, using actual stream rates over the common quality range. Negative values save bits. The first column isolates the effect of enabling projection. The second uses the same reference encodes as the [original comparison](../quality.csv). The [quality data](quality.csv) contain all 24 reference and 24 projected points. Strict FFmpeg decoding checked frame counts and matched the encoder reconstruction byte for byte.

| Clip | Relative to live-balanced | Relative to libx264 veryfast |
|---|---:|---:|
| camera720 | −0.79 / −0.82 / −0.09 | +10.97 / +32.13 / +0.20 |
| camera1080 | −0.31 / −0.41 / −0.13 | +7.26 / +32.08 / −8.48 |
| game720 | −0.48 / −0.01 / −0.42 | +6.73 / +4.12 / +4.16 |
| game1080 | −2.17 / −2.14 / −3.00 | +12.24 / +15.52 / +4.16 |
| screen720 | +0.11 / +0.11 / +0.24 | −30.15 / −20.84 / −33.91 |
| screen1080 | +0.13 / +0.17 / +0.04 | −28.21 / −16.70 / −32.30 |

The largest gain is on game1080. Both screen curves regress slightly. Camera SSIM and game1080 still miss the [protocol](../../tracks_protocol.md) quality threshold. Projection remains opt-in.

The [gradient experiment](../gradient/README.md) measures a further optional refinement when the best axial motion vector wins full-grid verification.

## Internal timing

Two independent implementations of the same search decisions were tested in sequence. Each sweep uses three pairs per point, reversing order in the middle pair. Calculate internal fps as 120 frames divided by the sum of `encode_ns` in the per-frame log. Compare the two median fps values at each point, then take the median of the 24 changes. Each timed output matched the corresponding verified SHA-256. These timings exclude file I/O and priming. Compare whole processes below for x264.

* [AVX2 batch](axial.csv), `width` to `axial`. The existing nine scores and four outer quarter positions share six-tap half samples. The 13-position batch measured 102.23 ns against 271.71 ns for a nine-position batch and four individual searches with no early cutoff. The original nine-position path measured 83.37 ns. Internal encoder throughput rose at 24 of 24 points, median +4.08%.
* [Prediction reuse](cache.csv), `axial` to `cached`. A full-sized P block keeps the interpolated pixels when a fractional candidate wins verification. The SATD trial checks the vector before reusing them. Internal throughput rose at 21 of 24 points, median +1.55%. These are separate sweeps, so the two median gains should not be added.

With projection disabled, the [greedy search control](greedy.csv) compares the initial and final binaries (`width` and `cacheoff`, a copy of `cached`). All 144 outputs matched the [original policy](../quality.csv). The median change was +0.53%, with increases at 14 of 24 points. This small difference is within run-to-run variation.

### Subsequent variance optimization

The [variance comparison](variance.csv) runs `cached` against `moments20` with projection enabled. The updated implementation computes the same spatial AQ activity from the sum and squared norm of each luma block. AVX2 accumulates both in one pass for a full macroblock. Cropped blocks retain the scalar path. All 144 streams matched the verified hashes. Internal throughput rose at 17 of 24 points, with a median change of +1.90%. Individual ratios were noisy, ranging from −10.49% to +11.26%. The process comparison below predates this optimization.

On this CPU the isolated 16×16 variance kernel measured 59.24 ns for scalar and 12.03 ns for AVX2. Use the Criterion command below with the filter `variance16` for both tables.

## Whole-process throughput

The [timed sweep](timed.csv) uses the final `cached` binary against FFmpeg libx264 veryfast. Each cell is a ratio of median process fps in percent, from three pairs in AB, BA, AB order. Both processes read I420, drain and write Annex B. The front ends differ, and startup costs matter on these 120-frame inputs. Double the column rates at 1080p.

| Clip | 1 Mb/s | 2 Mb/s | 4 Mb/s | 8 Mb/s |
|---|---:|---:|---:|---:|
| camera720 | 170.5 | 168.8 | 121.7 | 104.6 |
| camera1080 | 194.0 | 204.3 | 149.2 | 125.0 |
| game720 | 155.4 | 162.9 | 131.2 | 108.5 |
| game1080 | 155.9 | 179.4 | 143.9 | 117.4 |
| screen720 | 155.6 | 131.9 | 114.5 | 118.8 |
| screen1080 | 153.9 | 139.1 | 115.0 | 117.5 |

All 24 medians exceeded the reference. The lowest candidate median was 97.1 fps. The smallest margin was at camera720, 8 Mb/s, with 181.3 versus 173.3 fps. See the [summary](summary.csv) for CPU time, memory and latency. All 72 timed candidate hashes matched the quality runs.

A [separate repeat](highest.csv) at the highest rate on each clip gave ratios from 109.2% to 126.1%, including 112.2% on camera720. Both encoders slowed significantly during the 1080p repeats. For example, camera1080 fell to 71.1 versus 63.9 fps. All 18 candidate hashes matched. The speed result is specific to this machine, these short inputs and the two command-line front ends.

## Reproduction

Follow the [PowerShell instructions](../README.md#reproduction) with `$env:WMEDIA_BENCH_PROJECTED = '1'` before both `quality` and `confirm`. Keep all other overrides unset. For a direct policy comparison, take only the wmedia rows from the parent quality file, relabel their side as `reference` and run `track_bd` with those rows and the projected wmedia rows. To repeat the DSP measurements in a fresh shell with the same processor affinity, run

```powershell
cargo bench --locked -p wmedia_dsp --bench h264 -- 'axial_|cross_batch' --warm-up-time 0.5 --measurement-time 2 --sample-size 50 --noplot
```

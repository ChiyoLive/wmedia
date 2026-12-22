# Live ABR with refined motion estimation

`Tuning::live_refined()` combines [live-balanced](../README.md), [projected search](../projected/README.md), [gradient refinement](../gradient/README.md) and a luma bias penalty. Use the same configuration at every rate and resolution. The six development clips cover three works, each resampled at two resolutions. They informed the design, so these results cannot establish generalization. The [film excerpt](../holdout/README.md) was excluded.

## Quadrant cost

For a P motion candidate, let `e` be source luma minus the predicted luma. In each 8×8 quadrant compute

```
sum of four normalized 4×4 SATD values + floor(abs(sum(e)) / 4)
```

Each normalized 4×4 Hadamard DC contribution already costs half the absolute value of the residual sum in that tile. The extra term can increase that combined DC cost by at most half. It is largest for coherent offsets and vanishes for opposite errors with equal magnitude. This affects the P shortlist, partition comparisons and the threshold for trying intra. Final reconstruction and CABAC trials use the existing distortion and rate metrics. AVX2 reuses signed coefficients before taking absolute values. The scalar and NEON paths evaluate the extra term directly.

## Compression

Each cell gives BD-rate in percent for PSNR / SSIM in dB / VMAF. Negative values mean fewer bits at equal quality. The comparison uses PCHIP on actual Annex B rates over each shared score range. The [quality file](quality.csv) retains the same libx264 encodes as the previous experiments. Strict FFmpeg decoding verified frame counts and matched the encoder reconstruction byte for byte at all 24 candidate points.

| Clip | Bias penalty vs gradient | All changes vs live-balanced | All changes vs libx264 veryfast |
|---|---:|---:|---:|
| camera720 | −0.13 / −0.20 / −0.21 | −1.98 / −1.75 / −1.01 | +9.61 / +30.87 / −0.74 |
| camera1080 | −0.21 / −0.39 / −0.08 | −1.63 / −1.60 / −0.87 | +5.76 / +30.41 / −8.99 |
| game720 | +1.00 / +0.55 / +0.29 | −0.33 / −0.19 / −0.46 | +6.92 / +3.93 / +4.08 |
| game1080 | −1.27 / −1.20 / −2.07 | −3.15 / −2.90 / −4.04 | +11.27 / +14.74 / +3.20 |
| screen720 | −0.40 / −0.48 / −0.81 | −0.30 / −0.38 / −0.35 | −30.44 / −21.21 / −34.44 |
| screen1080 | −0.41 / −0.51 / −0.59 | −0.39 / −0.41 / −0.67 | −28.57 / −17.16 / −32.83 |

The extra penalty alone regresses game720. The combined preset improves all 18 comparisons against live-balanced on these clips. The camera SSIM and game1080 PSNR and SSIM curves still exceed the [protocol](../../tracks_protocol.md) +10% limit. Screen encodes undershoot the target and only part of the quality range overlaps. See the absolute scores and rates before drawing conclusions about a specific target.

## Initial timing and controls

Windows i5-13400F with affinity 0xfff, four workers and the [same inputs and settings](../README.md#reproduction). Each point compares the median process fps over three pairs in reference-first, candidate-first, reference-first order. Each process loads 120 I420 frames at 60 Hz, encodes, drains and writes Annex B. The reference uses FFmpeg with libx264 core 165 veryfast. Process startup and the different front ends matter on these short inputs.

The [initial sweep](initial.csv) used `live-balanced` with `WMEDIA_BENCH_PROJECTED=gradient` and `WMEDIA_BENCH_DC_PENALTY=1`. The encoder used the same metric for both P references, though Live uses a single reference by default. All 72 candidate hashes matched the quality runs. All 24 median ratios exceeded 100%, with camera720 at 8 Mb/s the closest at 182.98 versus 180.45 fps. A [separate repeat at the highest rates](highest.csv) gave 181.43 versus 180.27 fps for camera720 and 210.18 versus 211.64 fps for game720. All 18 repeat hashes matched. The small speed margins do not establish a reliable win at every operating point.

Development controls used the same gradient policy. Increasing both deblocking offsets by one syntax unit changed SSIM BD-rate by −0.04% on camera720, −1.42% on game1080 and +0.52% on screen720. Forcing large transforms on all eligible inter blocks cost 18.82% on screen720. Forcing small ones cost 7.48% on camera720. The final preset keeps the original filter and transform selection. A separate SIMD experiment for early skip and squared error reproduced the same 144 streams across three pairs per point, but median encoder throughput fell 0.51%. That code was removed.

The [paired kernel measurements](kernel.csv) compare two equivalent AVX2 implementations. In the `max` experiment, the final butterfly uses `(|s+t| + |s-t|) / 2 = max(|s|, |t|)`. The `dc` implementation accumulates the original absolute values and keeps the signed DC coefficients separately. In three alternating pairs the median times with the penalty were 25.16 ns for `max` and 24.64 ns for `dc`. Without the penalty the medians were 22.40 and 22.39 ns. Keep the original butterfly. An earlier unpaired timing run coincided with unrelated compilation and is excluded.

## Preset throughput

The [preset sweep](timed.csv) runs the final executable with `--tools live-refined` and no environment overrides. The [summary](summary.csv) includes CPU time, memory, latency and curve checks. Each cell gives the candidate median process fps as a percentage of the reference median. Double the column rates for 1080p. The final column is a [separate repeat](repeat.csv) at the highest rate for each input. All 90 timed candidate streams reproduced the quality hashes. The final build also reproduced the 72 archived hashes across the balanced, projected and gradient policies.

| Clip | 1 Mb/s | 2 Mb/s | 4 Mb/s | 8 Mb/s | Repeat |
|---|---:|---:|---:|---:|---:|
| camera720 | 166.0 | 156.5 | 117.8 | 102.8 | 111.4 |
| camera1080 | 192.9 | 198.8 | 142.8 | 114.4 | 122.8 |
| game720 | 162.4 | 149.6 | 129.2 | 111.9 | 108.6 |
| game1080 | 160.5 | 180.1 | 143.1 | 116.1 | 116.1 |
| screen720 | 155.3 | 130.7 | 105.7 | 119.5 | 113.6 |
| screen1080 | 164.1 | 140.3 | 119.1 | 124.9 | 123.2 |

All 24 final medians exceeded the reference. The median of the 24 ratios was 141.5%, with a minimum of 102.8% at camera720, 8 Mb/s. The slowest candidate point ran at 82.27 fps. The separate repeat ranged from 108.6% to 123.2%. Interpret these results together with the earlier repeat, which showed a narrow loss on game720. The 60 fps frame rate does not imply one-frame latency in this buffered mode.

## Reproduction

Follow the [Live PowerShell instructions](../README.md#reproduction), replacing `--tools live-balanced` with `--tools live-refined` and keeping environment overrides unset. Use the same build for quality and speed. The recorded preset executable SHA-256 was `561eb289507422cab254c44f2ca3c39ef0618685c230446ba0ff6f243fd65598`. For the feature comparison use `--tools live-refined` with `$env:WMEDIA_BENCH_DC_PENALTY = '0'`. To recompute the two internal columns from the archived data, run the following after building the example.

```powershell
$D = 'crates/wmedia_bench/results/live_balanced'
$rows = Get-Content "$D/dc/quality.csv"
$candidate = $rows | Where-Object { $_ -match ',wmedia,' }
foreach ($base in ('gradient', '.')) {
    $control = Get-Content "$D/$base/quality.csv" | Where-Object { $_ -match ',wmedia,' }
    $rows[0], ($control -replace ',wmedia,', ',reference,'), $candidate |
        ForEach-Object { $_ } | Set-Content -Encoding ascii target/motion-comparison.csv
    target/release/examples/track_bd.exe target/motion-comparison.csv
}
```

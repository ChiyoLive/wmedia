# R11 H.264 chroma deblocking on Apple M1

The encoder now collects four luma strengths and filters an entire 4:2:0 chroma edge at once. Each strength covers two samples. The NEON kernel transposes the vertical edge and filters all eight lines in parallel. Other targets use the same interface with scalar arithmetic. The change applies to all three tracks without adding an encoder option.

The [stream replay](replay.csv) matches all 88 candidate SHA-256 values across [R10 Live](../r10/live.csv), [R10 ZeroLatency](../r10/zero.csv) and [R9 Recording](../r9/recording.csv). This includes 72 fixed points and 16 Live development points, each with 120 input frames. The earlier decoded quality curves therefore apply. A separate differential test covers QP 0 through 51, both edge directions, all 256 combinations of weak or disabled strengths and the full strong edge. It includes stride padding and a short final row. Invalid footprints, QPs and strengths must leave the buffer unchanged.

## Paired measurements

All runs used four workers and four slices. The two groups at each selected point ran control and candidate in AB, BA, AB order with three independent processes per side. Each throughput change uses the ratio of the two median wall frame rates. CPU is process CPU time per second of input. Each p99 value is the median of the three runs' p99 values. The first candidate was built before formatting and adding unit tests. The second build was used for the replay and all external comparisons.

| Mode and input | Point | Throughput change | CPU change | p99 change |
|---|---|---:|---:|---:|
| Live camera720 | 8 Mbps | +5.42% / +0.41% | −4.20% / −0.54% | −5.12% / −0.81% |
| Live camera1080 | 16 Mbps | +3.65% / +2.23% | −2.70% / −1.84% | −4.23% / −0.64% |
| Live game1080 | 16 Mbps | +1.15% / +2.34% | −1.65% / −2.15% | +0.61% / −3.27% |
| Recording camera1080 | CRF 22 | +0.72% / +1.15% | −0.88% / −1.23% | −0.63% / −0.74% |
| Recording game1080 | CRF 22 | +2.26% / +2.19% | −1.71% / −1.90% | −2.26% / −2.64% |
| ZeroLatency camera720 | 8 Mbps | +1.05% / −0.19% | −1.05% / −0.29% | −8.20% / −6.07% |
| ZeroLatency camera1080 | 16 Mbps | +1.50% / −0.44% | −1.30% / +0.12% | −7.88% / −0.54% |
| ZeroLatency game1080 | 16 Mbps | +0.56% / +1.78% | −0.37% / −2.07% | +3.73% / −0.98% |

[First measurements](a-ab.csv) and [load checks](a-ab-load.csv) · [Second measurements](b-ab.csv) and [load checks](b-ab-load.csv)

One Live camera720 group averaged 1.600 background cores and peaked at 1.872. The guard rejected all six runs before retrying. The two accepted groups differ considerably in effect size. The ZeroLatency camera changes switch sign, so a consistent throughput gain remains unproven there.

## External comparisons

The six selected points were each measured twice. A speed pass requires a median of at least 60 fps and 95% of the reference median. All other speed points retain only their earlier measurements.

| Mode and input | Candidate fps | Reference fps | Relative speed | Speed pass |
|---|---:|---:|---:|---|
| Live camera720, 8 Mbps | 200.09 / 200.49 | 213.71 / 212.90 | 93.63% / 94.17% | No |
| Live camera1080, 16 Mbps | 91.50 / 90.92 | 85.29 / 84.85 | 107.28% / 107.16% | Yes |
| Live game1080, 16 Mbps | 120.62 / 120.79 | 109.15 / 110.97 | 110.51% / 108.85% | Yes |
| Recording camera1080, CRF 22 | 62.40 / 61.90 | 34.86 / 34.49 | 179.04% / 179.47% | Yes |
| ZeroLatency camera720, 8 Mbps | 277.96 / 279.30 | 399.47 / 406.46 | 69.58% / 68.72% | No |
| ZeroLatency game1080, 16 Mbps | 181.59 / 181.65 | 186.34 / 188.77 | 97.45% / 96.23% | Yes |

[First report](timing-summary.csv), [runs](timing.csv), [load](timing-load.csv) · [Repeat report](repeat-summary.csv), [runs](repeat.csv), [load](repeat-load.csv)

The references are x264 veryfast for Live, x264 medium for Recording and OpenH264 2.7.0 for ZeroLatency. Both Live camera720 groups had one passing pair out of three. Recording camera1080 had one pair below the gate in the repeat. Its median is only 1.90 fps above the absolute floor. The fixed set, full development set and Windows AVX2 still need testing before product acceptance.

## Camera quality diagnosis

[Per-plane measurements](planes.csv) use FFmpeg decoding in display order, grouping frames by the decoded picture type. The x264 streams were generated again for this diagnosis. Threaded ABR can produce different rates, so the published curves keep their original references. Group averages cover different sets of timestamps when the two encoders choose different picture types.

For Live camera720 at a 1 Mbps target, the measured rates were 976.280 and 892.416 kbps for the candidate and x264 veryfast respectively. Mean SSIM was 0.912446 versus 0.935460. Luma explains about 93% of this gap after the 4:2:0 weighting. The two I pictures scored 0.949303 and 0.949663. The candidate emitted one B picture while x264 emitted 88.

Three screening experiments used reconstructed samples and actual stream sizes. These exploratory measurements omit VMAF and have no timing significance.

- [B-picture screen](b-screen.csv). Allowing pairs up to QP 51 for both conventional and moving pairs increased the B count to 41 at 1 Mbps but produced 1205.532 kbps and SSIM 0.865588. A second variant also raised the B motion price cap from 12 to 64 and set the pan threshold to 100% at 24 pixels. It emitted 58 B pictures with SSIM 0.913788 at 959.872 kbps. At 2, 4 and 8 Mbps both rate and SSIM decreased. Neither change was adopted.
- [P refinement screen](gate-screen.csv). Requiring full-block distortion above 64, 128 or 192 times the motion price before considering adjacent quarter samples increased camera720 SSIM BD-rate from +27.717% to +28.374%, +29.904% and +30.160% against the same reference. At 192 the CDEF Dance development curve moved from +9.017% to +10.248%. The buffered tracks retain the zero threshold.
- [Spatial AQ screen](aq-screen.csv). On camera720, use the average variance of 8×8 or 4×4 tiles within each macroblock (`8` and `4`), their mean integer log activity (`8g`, `4g`), always use the stronger mapping for `8g` (`8gs`), take the minimum variance (`8m`), or zero spatial offsets while keeping temporal adjustments (`z`). Variant `4` brought Live PSNR BD-rate down to +8.477%, but SSIM stayed at +27.293%. Its Recording PSNR and SSIM results were +23.076% and +32.302%. No variant passed both metrics.

## Reproduction

Use the [R10 settings](../r10/README.md) for Live and ZeroLatency and the [R9 settings](../r9/README.md) for Recording. Use the [timing isolation procedure](../tracks_protocol.md#timing-isolation) and separate build, test, replay and timing phases. Start each comparison with an unused load log. For internal pairs, use the same clip and point on both sides, substituting the previous binary for the external encoder. Both sides must match the corresponding replay hash. The external reports use the archived quality files linked above and the final release binary.

| Release binary | SHA-256 |
|---|---|
| Control | `7805243a7119bf7b975b6d6e21ee2c60040b22121ecc80a747e63dd918c2276d` |
| First | `1acef3505a502f3b1d939fb15376bc0ae0b790c06d220214a26df16611a969a2` |
| Final | `37cb9d3543406e37d7936810c2793874c27783929e4ab92933b1d89ad093c4e1` |

Rebuild the two reports from the repository root after compiling the release example `track_bd`. The resulting rows are sorted by mode and clip.

```bash
B=crates/wmedia_bench
R="$B/results/r11"
awk 'FNR > 1 || NR == 1' "$B/results/r10/live.csv" "$B/results/r10/zero.csv" \
  "$B/results/r9/recording.csv" > target/r11-quality.csv
for tag in timing repeat; do
  python3 "$B/tools/report.py" target/r11-quality.csv "$R/$tag.csv" \
    --load-log "$R/$tag-load.csv"
done
```

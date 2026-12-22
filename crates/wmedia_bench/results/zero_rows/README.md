# ZeroLatency slice layout and motion search

The current `zero-fast` preset rounds independent Baseline slice boundaries up when the macroblock rows cannot be divided evenly. With 45 rows and four workers the first slice takes the extra row. The last worker also handles bottom-border motion. At 1080p there are 68 macroblock rows, so all four slices stay equal. The [previous preset](../zero_fast/README.md) used floor division.

Projected search extends a single 22×22 neighbourhood per border block and keeps the validity checks for each candidate. Uniform inter blocks with no coded luma can skip internal deblocking. Chroma coding reuses the transform's nonzero mask. The search range, quantizer settings, motion candidate list and rate policy are unchanged. No clip identifier, resolution or target bitrate selects a shortcut.

## OpenH264 2.7.0 comparison

Windows i5-13400F, affinity 0xFFF, four independent CAVLC slices, four workers, one reference, ABR, 120 frames at 60 Hz. The [protocol](../tracks_protocol.md) and [input hashes](../mac_protocol.md) specify the test. The [quality sweep](quality.csv) uses verified OpenH264 scores and fresh FFmpeg verification of the candidate. All 144 [timed outputs](timed.csv) matched their quality hashes. [Per-point results](summary.csv) include actual bitrates, latency, CPU time and score differences.

BD-rate against OpenH264 uses actual bitrates. Negative values favour wmedia. Each speed is the ratio of three-run medians, in ascending order of target rate. Targets are 1, 2, 4 and 8 Mbps at 720p and twice those at 1080p.

| Input | PSNR | SSIM dB | VMAF | Process speed % | Encode-only speed % |
|---|---:|---:|---:|---|---|
| camera1080 | +2.757% | +8.158% | -4.981% | 104.7, 106.9, 113.8, 108.1 | 89.0, 89.9, 100.4, 99.9 |
| camera720 | +1.878% | +2.721% | -3.010% | 111.7, 103.2, 103.2, 109.2 | 77.7, 76.1, 83.8, 85.8 |
| game1080 | -17.260% | -18.086% | -20.443% | 91.8, 107.3, 114.1, 116.1 | 72.2, 87.5, 97.1, 106.9 |
| game720 | -36.665% | -39.600% | -34.608% | 115.2, 105.3, 116.7, 114.5 | 81.7, 81.6, 91.7, 93.9 |
| screen1080 | -33.705% | -32.549% | -33.712% | 199.2, 188.0, 179.1, 167.6 | 224.9, 200.4, 197.1, 162.4 |
| screen720 | -31.371% | -30.697% | -30.313% | 200.5, 194.1, 197.0, 180.5 | 185.8, 170.6, 149.9, 142.9 |

Process throughput led on 23/24 points. The exception was game1080 at 2 Mbps, at 91.8% of OpenH264. Encode-only throughput led on 10/24 points. All 18 quality curves meet the +10% limit. The reference retains a PSNR and SSIM advantage on natural scenes. At game720 8 Mbps the candidate used 4.91% more bits for +1.91 VMAF. At camera720 1 Mbps it used 7.30% more for +1.48 VMAF, with SSIM down 0.00499.

## Comparison with the previous zero-fast

The [separate paired runs](paired.csv) used before/after, after/before, before/after at each point. Changes are based on median encode-only fps. The [quality curves](prior.csv) compare against the previous zero-fast. All 12 candidate hashes at 1080p matched the previous preset. A separate zero-realtime run reproduced all 24 of its previous hashes.

| Input | PSNR | SSIM dB | VMAF | Encode-only change by rate |
|---|---:|---:|---:|---|
| camera1080 | +0.000% | +0.000% | +0.000% | +3.0%, +3.7%, +5.0%, +6.2% |
| camera720 | -0.155% | -0.004% | -0.227% | +10.5%, +14.1%, +13.3%, +13.6% |
| game1080 | +0.000% | +0.000% | +0.000% | +1.5%, +2.4%, +3.6%, +1.2% |
| game720 | +0.197% | -0.147% | -0.368% | +5.0%, +7.4%, +7.5%, +8.7% |
| screen1080 | +0.000% | +0.000% | +0.000% | +1.9%, +0.5%, +2.8%, +2.8% |
| screen720 | -1.347% | -1.379% | -2.261% | +32.0%, +2.2%, +3.8%, +2.6% |

Slice boundaries can shift individual rate points even with unchanged motion scoring. At game720 1 Mbps the candidate spent 0.72% more than the previous preset and lost 0.217 dB PSNR, 0.00313 SSIM and 1.06 VMAF. To retain the original boundaries, set `leading_rows = false` on `Tuning::zero_fast()`. No input-specific exceptions were added.

The [additional movie check](film.csv) was excluded from tuning. At an 8 Mbps target over 719 frames at 1920×804 and 24000/1001 Hz, the candidate measured 7.924 Mbps and 95.149 VMAF. [Previous zero-fast](../zero_fast/film.csv) measured 7.925 Mbps and 95.134 VMAF. [OpenH264](../zero_realtime/film.csv) measured 7.860 Mbps and 94.394 VMAF. One point cannot establish a curve.

## Reproduction

Follow the [Windows setup](../zero_realtime/README.md#reproduction) using `--tools zero-fast` with both quality and confirm. Use the [external driver](../../tools/openh264.cpp) built with OpenH264 2.7.0 MSVC Release, NASM and AVX2. Run `tools/report.py` with `--point-deltas` and `target/release/examples/track_bd.exe prior.csv` for the previous-preset comparison. For paired timings run each native executable with `--track zero zero-fast RATE HEIGHT 120 INPUT` in a separate output directory. Divide 120 billion by the sum of `encode_ns` in `latency.csv`. Short runs are sensitive to system load.

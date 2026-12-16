# Windows Live ABR with motion and skip tuning

The opt-in `live-balanced` configuration improves the camera and game curves over `aq`. Camera SSIM and game1080 remain outside the [protocol](../tracks_protocol.md) quality limit. Keep the existing defaults.

See the [separate film holdout](holdout/README.md) for a native-rate evaluation with the policy frozen and a byte-for-byte comparison of the subsequent arithmetic optimizations on the original inputs.

The [projected motion experiment](projected/README.md) measures an optional change to the subpixel search and isolates the effects of batching interpolation and reusing the winning prediction.

The [live-refined preset](dc/README.md) combines projected search, [gradient refinement](gradient/README.md) and a penalty for coherent luma prediction errors. It improves all 18 BD-rate comparisons with `live-balanced` on these development inputs. The camera and game1080 quality gaps remain.

## Compression

BD-rate in percent against FFmpeg libx264 veryfast. Negative values mean fewer bits for the same score. Integrate over each pair's shared quality range using actual Annex B rates, SSIM in dB and PCHIP. Each cell gives the original `aq` result followed by `live-balanced`.

| Input | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| camera720 | +26.41 → +11.86 | +52.41 → +33.30 | +11.26 → +0.32 |
| camera1080 | +20.77 → +7.57 | +47.89 → +32.57 | +0.76 → −8.31 |
| game720 | +27.03 → +7.28 | +37.85 → +4.16 | +22.80 → +4.53 |
| game1080 | +28.86 → +14.54 | +49.69 → +17.95 | +16.12 → +7.33 |
| screen720 | −42.58 → −30.23 | −34.99 → −20.93 | −40.25 → −34.12 |
| screen1080 | −39.60 → −28.29 | −31.62 → −16.83 | −35.38 → −32.33 |

The screen tradeoff matters. At the 4 Mb/s screen720 setting, PSNR grows from 46.89 to 52.25 dB while bitrate grows from 0.746 to 1.503 Mb/s. A direct comparison with `aq` on their narrower shared PSNR range costs 17.8% more bits at 720p and 15.0% more at 1080p. At the highest screen1080 target, the candidate still spends only 3.10 Mb/s and scores 55.31 dB. x264 spends 5.09 Mb/s and scores 59.41 dB. At the other extreme, game720 spends 1.093 Mb/s at the 1 Mb/s setting. A one-second VBV permits short-term excursions. Every wmedia access unit fit the packet credit.

## Implementation

The [policy](../../../wmedia_h264_enc/src/tuning.rs) runs with `aq-b-rdo-angles`. It adjusts ABR feedback and the QP floor, adds the exact spatial motion predictor to the P shortlist, lowers the vector bit price and caps the normal High P skip probe at MSE 8. A minimum screening price of 7 limits expensive searches at fine quantizers. A disposable B picture can accept inferred Direct motion before searching the two lists. It checks the averaged prediction against Y, U and V independently with the same per-sample error budget. Reference B pictures use the ordinary search.

Two independent changes reuse exact transform and prediction structure. With no AC, the inverse 8×8 transform broadcasts the dequantized DC term, including for negative levels. Add 32 and shift once before clipping. For a whole B prediction interpolate one 8×8 chroma tile per active list and average after interpolation. Neither shortcut changes syntax. The [4×4 coefficient experiment](../inter4/README.md) remains Recording-only. This comparison measures the combined policy and coding tools. It cannot assign the compression gains to a mathematical theory or to one shortcut.

## Measurement

Use the [six regression inputs](../mac_protocol.md), 120 frames each at 60 Hz, three works at two resolutions. Four slices and four Rayon workers, High, GOP limit 60, one second of VBV, no drops. The Windows reference uses FFmpeg N-121656-g222127418b with libx264 core 165, four encoding threads and the default tune. This differs from the pinned x264 CLI. Short clips include process startup, file I/O and drain. Threaded x264 ABR can vary. These results cover this Windows host and these inputs only.

See [verified candidate and reference](quality.csv) and [original aq control](aq.csv). Strict FFmpeg decoding checked frame counts and byte equality with wmedia's reconstruction. All 24 original `aq` stream hashes also matched a fresh encode using the updated native build. Ignore timing fields in quality runs, which include reconstruction writes.

## Process speed

Median process fps as a percentage of the reference median. Run three pairs per point in reference-first, candidate-first, reference-first order. Both processes inherit affinity 0xfff on an i5-13400F. Rates in the headings apply to 720p. Double them for 1080p.

| Input | 1 Mb/s | 2 Mb/s | 4 Mb/s | 8 Mb/s | Highest rate retest |
|---|---:|---:|---:|---:|---:|
| camera720 | 159.0 | 158.4 | 120.5 | 99.2 | 92.6 |
| camera1080 | 190.0 | 195.2 | 142.4 | 156.4 | 116.1 |
| game720 | 148.3 | 139.3 | 139.3 | 106.0 | 130.3 |
| game1080 | 151.0 | 164.0 | 111.3 | 120.0 | 119.8 |
| screen720 | 142.7 | 132.6 | 117.5 | 113.1 | 100.6 |
| screen1080 | 153.0 | 138.0 | 112.4 | 126.2 | 116.5 |

The [full sweep](timed.csv) has 23 of 24 points above 100% and a minimum candidate median of 84.6 fps. See the [summary](summary.csv) for CPU, peak working set, buffered latency and protocol flags. The 95% speed flag allows a slowdown. Timing was noisy, including a 48.7 fps reference run at camera720's highest rate. A [separate repeat](highest.csv) at the highest rate on every clip still trails on camera720, 143.2 versus 154.7 fps. Both sets keep all pairs. All 90 timed wmedia hashes match the verified streams. These results do not establish a consistent win over veryfast.

## Reproduction

Use PowerShell from the repository root with no `WMEDIA_BENCH_*` overrides. Set `$D` to the directory with the six I420 files. Run the following in a fresh shell on the same CPU. The tool requires FFmpeg with libx264 and libvmaf on PATH.

```powershell
$B = 'crates/wmedia_bench'
$files = 'game720','camera720','screen720','game1080','camera1080','screen1080' |
    ForEach-Object { Join-Path $D "$_.yuv" }
$env:RUSTFLAGS = '-C target-cpu=native'
$env:CARGO_PROFILE_RELEASE_LTO = 'thin'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '1'
cargo build --release --locked -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
(Get-Process -Id $PID).ProcessorAffinity = 0xfff
$options = '--ffmpeg-x264','--tools','live-balanced','--encoder','target/release/wmedia_bench.exe'
python "$B/tools/tracks.py" live quality @files @options | Set-Content -Encoding ascii quality.csv
python "$B/tools/tracks.py" live confirm @files @options | Set-Content -Encoding ascii timed.csv
python "$B/tools/report.py" quality.csv timed.csv --bd target/release/examples/track_bd.exe
```

To reproduce the control, use `--tools aq` for quality. For the archived control against the same x264 samples, extract the header and reference rows of `quality.csv` and pass that file and `aq.csv` together to `track_bd.exe`. To check the archived repeat, pass `highest.csv` in place of `timed.csv` to `report.py`.

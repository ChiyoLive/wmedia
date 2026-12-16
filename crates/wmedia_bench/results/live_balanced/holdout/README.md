# Live ABR on an independent film excerpt

The [six development inputs](../README.md) informed the original `live-balanced` policy. The film excerpt was reserved for a single evaluation of that policy. No parameter depends on a title, filename, source category or hash. Both encoders get the same unscaled I420 file and the same target ladder. This one excerpt is too small to establish general performance on films.

## Input and isolation

* Use the supplied CtrlHD BluRay transfer of *Forrest Gump* (1994), video stream 0. Keep presentation timestamps in [1020 s, 1050 s). This stream has a 1 ms clock. The first and last included frames are at 1020.019 and 1049.966 seconds. The next frame at 1050.007 falls outside the interval.
* The native stream is progressive 1920×804 at 24000/1001 fps. The 719 frames occupy 1,664,858,880 bytes. Use the actual 719 frame periods when computing rates. Input SHA-256 is `111f77fa7b6b1c6d46d374e7722a2ad5eb254c60514601ef88da3436ba6d5fad`.
* Freeze the same policy and tool set before measuring. Native MSVC build, i5-13400F, affinity 0xfff, four workers, GOP limit 60 and one second of VBV. The existing Live protocol assigns 2, 4, 8 and 16 Mb/s to heights above 720. The reference uses FFmpeg N-121656-g222127418b with libx264 veryfast. The command-line front ends differ.
* Use the same executable for quality and timing. The measured wmedia executable SHA-256 is `c58f67fdeaef0a4b40839b966e4675ecbf40e0ba4ec9afd07834d7843ebe4b4f`. Only measurements and hashes are archived. The movie, extracted pixels and encoded streams remain outside the repository.

## Compression

The candidate needs **34.0% more bits for equal PSNR, 55.2% more for equal SSIM and 11.8% more for equal VMAF**. All three estimates use PCHIP integration over the common score range, actual Annex B rates and SSIM converted to dB. The candidate misses the [Live protocol](../../tracks_protocol.md) +10% threshold on every metric.

Each cell below gives wmedia / libx264 veryfast. These [quality runs](quality.csv) include reconstruction I/O and are excluded from speed comparisons.

| Target Mb/s | Actual Mb/s | PSNR dB | SSIM | VMAF |
|---:|---:|---:|---:|---:|
| 2 | 1.963 / 1.779 | 35.71 / 36.78 | 0.92324 / 0.94005 | 78.33 / 80.96 |
| 4 | 3.920 / 3.855 | 38.62 / 39.48 | 0.95114 / 0.96095 | 89.96 / 90.65 |
| 8 | 7.666 / 7.961 | 40.83 / 42.03 | 0.96598 / 0.97477 | 95.29 / 95.98 |
| 16 | 15.296 / 16.015 | 43.30 / 44.86 | 0.97780 / 0.98525 | 97.99 / 98.03 |

Strict FFmpeg decoding returned the expected frame count in all eight runs. Every decoded wmedia frame matched the encoder reconstruction byte for byte. At the highest target both VMAF scores approach 98, but PSNR still differs by 1.56 dB. These metrics answer different questions.

## Whole-process throughput

Median fps over [three pairs](timed.csv) per target. The reference ran first in pairs one and three. Each process starts fresh, reads all input, drains and writes the stream. All 12 timed candidate hashes match the independently decoded outputs. The [summary](summary.csv) also records CPU usage, peak working set and buffered latency. Threaded x264 ABR varies across runs.

| Target Mb/s | wmedia fps | libx264 fps | Relative speed |
|---:|---:|---:|---:|
| 2 | 156.1 | 112.9 | 138.3% |
| 4 | 120.1 | 117.8 | 102.0% |
| 8 | 92.0 | 107.5 | 85.6% |
| 16 | 73.5 | 100.7 | 73.0% |

The candidate leads at 2 Mb/s. The 4 Mb/s difference is small. Both higher rates trail. None of the four targets demonstrates a simultaneous win in speed and all three quality metrics. Keep the film results separate from the development curves and reserve fresh material for future independent checks.

## Arithmetic changes

The new code keeps the quantization and motion decisions of the prior policy. For residual r and rounded reconstruction d, the SSE gain before clipping equals d·(2r−d). The estimated rate of a 4×4 block is two plus twice the sum of the bit widths of the absolute levels. Since each width is bounded by the magnitude itself, an L1 bound can certify a win. Otherwise the exact width sum decides, including ties. The motion search uses the same bit-width identity for signed vector codes. It skips rounded hints that would re-evaluate the same integer location and recovers the whole-block predictor from the original vector and its coded difference.

On the six development inputs, all 144 encodes in the [paired comparison](arithmetic.csv) matched the [verified stream hashes](../quality.csv) at their respective points. Each pair ran the previous native build (`balanced`) and the updated build (`width`), reversing order in the middle pair. The median change across the 24 ratios of median internal encode fps was +0.2%, with 13 increases. This is within run-to-run noise. The internal timing excludes input and output. Use whole-process fps for comparisons against x264.

## Reproduction

Use the [same build and affinity](../README.md#reproduction) and set `$source` to the original local MKV. Run from the repository root. Exclude the initial seek preroll and trim against original timestamps. An output duration alone can include an extra frame.

```powershell
$raw = 'target/film.yuv'
ffmpeg -nostdin -hide_banner -loglevel error -xerror -copyts -ss 00:16:59 -i $source -map 0:v:0 -an -sn -dn -vf 'trim=start=1020:end=1050,setpts=PTS-STARTPTS' -fps_mode passthrough -pix_fmt yuv420p -f rawvideo -n $raw
if ($LASTEXITCODE -ne 0) { throw 'Extraction failed' }
if ((Get-FileHash -LiteralPath $raw).Hash -ne '111F77FA7B6B1C6D46D374E7722A2AD5EB254C60514601EF88DA3436BA6D5FAD') { throw 'Unexpected input pixels' }
$B = 'crates/wmedia_bench'
$options = '--format','1920x804@24000/1001','--frames','719','--ffmpeg-x264','--tools','live-balanced','--encoder','target/release/wmedia_bench.exe'
python "$B/tools/tracks.py" live quality $raw @options | Set-Content -Encoding ascii target/film-quality.csv
if ($LASTEXITCODE -ne 0) { throw 'Quality checks failed' }
python "$B/tools/tracks.py" live confirm $raw @options | Set-Content -Encoding ascii target/film-timed.csv
if ($LASTEXITCODE -ne 0) { throw 'Speed checks failed' }
python "$B/tools/report.py" target/film-quality.csv target/film-timed.csv --bd target/release/examples/track_bd.exe
```

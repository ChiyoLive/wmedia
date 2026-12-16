# ZeroLatency motion search on Windows

`zero-realtime` uses four independent CAVLC slices, ABR, subpixel search and mode decision. The encoder defaults are unchanged. The [Rust policy](../../../wmedia_h264_enc/src/tuning.rs) combines the existing projected search configuration with the default residual price, extra spatial seeds and a partition screen. One configuration was used throughout. The encoder has no access to input names or benchmark labels.

The integer search tries the vector of the touching partition on the left and above when the current match is expensive. It keeps the original multiscale diamonds. A second change compares the four quadrant errors after motion compensation. Low dispersion suppresses split trials while leaving whole-block competition and residual coding intact. The dispersion calculation uses SATD already available from mode decision. See [OpenH264 attribution](../../../wmedia_h264_enc/LICENSE-OpenH264). Single-step diamonds and early termination from predicted neighbour SAD were discarded after quality regressions.

## Comparison with OpenH264 2.7.0

The [six resampled inputs](../mac_protocol.md) each contain 120 frames at 60 Hz. Both camera clips originate from the same enlarged CIF source. This is a development set. [Quality](quality.csv) uses actual Annex B bitrate and the [track protocol](../tracks_protocol.md). Negative BD-rate means fewer bits for the same score. The reference quality rows come from earlier independent decodes. All 144 [timed outputs](timed.csv) matched the corresponding SHA-256 values. The new candidate reconstructions matched independent FFmpeg decodes byte for byte.

| Input | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| camera1080 | +2.63% | +7.70% | -4.47% |
| camera720 | +0.77% | +1.36% | -3.59% |
| game1080 | -17.99% | -18.69% | -19.94% |
| game720 | -36.69% | -39.55% | -34.38% |
| screen1080 | -33.84% | -32.67% | -33.84% |
| screen720 | -30.42% | -29.74% | -28.71% |

All 18 quality comparisons meet the +10% limit. Camera SSIM and PSNR still trail the reference. Short runs allow startup bursts. For example, at a 2 Mbps target camera1080 averaged 2.510 Mbps and OpenH264 averaged 2.380 Mbps. The [point report](summary.csv) gives three-pair median process throughput. The candidate won 10 of 24 points on process speed and 9 of 24 on encode-only speed. Only 12 of 24 met the 95% process-speed threshold. The slowest candidate median was 136.8 fps. Full speed acceptance remains open.

## Trading a little bitrate for quality

The [point comparisons](points.csv) pair the same requested bitrate. The rate difference is relative to OpenH264's actual bitrate. Other differences are candidate minus reference in dB, raw SSIM and VMAF points. The diagnostic uses a 5% overhead limit, positive VMAF change and maximum losses of 0.2 dB PSNR and 0.002 SSIM. These are review preferences for this run. They do not affect rate control, speed checks or curve acceptance. Small numerical differences can be imperceptible.

- Six of eight camera points fit this preference. At 1080p and 8 Mbps the candidate used 1.22% more bits, gained 1.32 VMAF and lost 0.094 dB PSNR and 0.00111 SSIM. Both lowest camera points exceeded the rate allowance.
- Three of eight game points fit. At 1080p and 16 Mbps the candidate used 4.12% more bits, gained 0.14 VMAF, 0.93 dB PSNR and 0.00269 SSIM. At 720p and 8 Mbps it gained 1.92 VMAF but spent 5.35% more bits.
- Two of eight screen points fit. The other six used substantially fewer bits with lower VMAF. For that tradeoff consult the curves above.

## Comparison with the original modes preset

The [control curves](default.csv) use the original `modes` encode as reference. All six curves improve on all three metrics.

| Input | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| camera1080 | -17.29% | -20.10% | -12.60% |
| camera720 | -14.72% | -17.21% | -12.74% |
| game1080 | -27.55% | -26.94% | -28.66% |
| game720 | -9.73% | -12.10% | -12.36% |
| screen1080 | -13.18% | -9.54% | -9.89% |
| screen720 | -8.21% | -5.69% | -7.06% |

[Five alternating pairs](games.csv) per point used the same native executable for both settings. Encode-only fps excludes input, output and process startup. Both configurations reproduced their quality hashes. OpenH264 fps below comes from the separate three-pair run.

| Game input | Mbps | modes | zero-realtime | Change | OpenH264 |
|---|---:|---:|---:|---:|---:|
| 720p | 4 | 503.4 | 429.2 | −14.75% | 748.7 |
| 720p | 8 | 369.2 | 411.3 | +11.4% | 631.7 |
| 1080p | 8 | 236.9 | 241.0 | +1.7% | 301.8 |
| 1080p | 16 | 169.1 | 186.6 | +10.3% | 237.5 |

## Isolating the two motion changes

For the [control](ablation.csv), turn off only `neighbour_seeds` and `uniform_partitions` in `Tuning::zero_realtime()`. Both sides use the same rate control, residual pricing, skip policy and fractional search. Curves cover all four rates. The last three columns use [three alternating pairs](abtime.csv) at the highest rate of each ladder and give median encode-only fps.

| Input | PSNR | SSIM dB | VMAF | Both off | Both on | Change |
|---|---:|---:|---:|---:|---:|---:|
| camera1080 | -1.34% | -0.37% | -1.98% | 133.5 | 169.3 | +26.8% |
| camera720 | -1.20% | -0.15% | -2.35% | 286.0 | 344.0 | +20.3% |
| game1080 | -9.94% | -8.92% | -11.04% | 160.4 | 186.0 | +16.0% |
| game720 | -1.72% | -1.80% | -1.38% | 352.8 | 412.0 | +16.8% |

For a command-line control, use `--tools modes` with the following environment settings. Remove these overrides before running `zero-realtime`.

```powershell
$env:WMEDIA_BENCH_CAVLC_I16 = '2'
$env:WMEDIA_BENCH_INTER_PRICES = '12,8,16'
$env:WMEDIA_BENCH_ABR = '43,60,6,60'
$env:WMEDIA_BENCH_COARSE = '24,6'
$env:WMEDIA_BENCH_SEARCH = '4,16,24'
$env:WMEDIA_BENCH_P_VECTOR_RATE = '10'
$env:WMEDIA_BENCH_QUIET = '64'
$env:WMEDIA_BENCH_PROJECTED = '1'
$env:WMEDIA_BENCH_PARTITION_PROBE = '16,6,2'
```

## Additional movie check

The [single 8 Mbps point](film.csv) used a pre-existing 719-frame I420 excerpt at 1920×804 and 24000/1001 Hz, starting at 17 minutes. This sample was used in earlier work and was excluded from this round of tuning. Its separate reference driver accepted the original dimensions and rational frame rate. All three streams were independently decoded. VMAF was 95.246 at 7.947 Mbps for zero-realtime, 94.591 at 7.798 Mbps for modes and 94.394 at 7.860 Mbps for OpenH264. The rate difference prevents an equal-rate conclusion from this point alone.

## Reproduction

Windows, i5-13400F, process affinity 0xFFF, native Rust release, thin LTO and one codegen unit. Use the [external driver](../../tools/openh264.cpp) with a separate MSVC x64 Release build of OpenH264 2.7.0 with NASM, X86_ASM and HAVE_AVX2. The timing driver used bulk reads, four fixed slices and medium complexity. Its outputs matched the original driver's quality hashes. The updated repository driver uses the same bulk read and was checked on game720 at 8 Mbps.

From the workspace root in PowerShell, set `$inputDir` to the directory of the six YUV files and `$oh` to the external executable. Use a clean environment with no benchmark overrides.

```powershell
$env:RUSTFLAGS = '-C target-cpu=native'
$env:CARGO_PROFILE_RELEASE_LTO = 'thin'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '1'
cargo build --release --locked -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
(Get-Process -Id $PID).ProcessorAffinity = 0xfff
$files = 'game1080','game720','camera1080','camera720','screen1080','screen720' | ForEach-Object { Join-Path $inputDir "$_.yuv" }
$tools = 'crates/wmedia_bench/tools'
python "$tools/tracks.py" zero quality @files --tools zero-realtime --openh264 $oh > quality.csv
python "$tools/tracks.py" zero confirm @files --tools zero-realtime --openh264 $oh > timed.csv
python "$tools/report.py" quality.csv timed.csv --bd target/release/examples/track_bd.exe > summary.csv
python "$tools/report.py" quality.csv timed.csv --point-deltas --bd target/release/examples/track_bd.exe > points.csv
```

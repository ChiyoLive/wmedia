# mac-dev2 on Apple M1

[31 regression and development clips](dev2.csv) · [4 supplemental motion clips](dev2-motion.csv) · [Preset](../../presets/mac-dev2.json) · [Previous results](m1.md)

The [protocol](../tracks_protocol.md) requires PSNR, SSIM dB and VMAF BD-rate each at or below +10% on actual bitrates. Every point must run at least 60 fps and at least 95% as fast as its control, including repeat runs. Groups count clips passing both gates. A missing curve fails. Related resolutions count separately.

## Main comparison

| Mode | Quality | Speed | Both, previous → current | Fixed | Platform | Development | Speed points | Repeats |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| ZeroLatency | 29/31 | 29/31 | 23 → 27/31 | 6/6 | 4/4 | 17/21 | 121/124 | 53 |
| Live | 20/31 | 31/31 | 18 → 20/31 | 6/6 | 2/4 | 12/21 | 125/125 | 52 |
| Recording | 2/31 | 31/31 | 2 → 2/31 | 0/6 | 0/4 | 2/21 | 124/124 | 49 |

* ZeroLatency checks the residual of a stationary prediction before motion search and reacts faster after a large rate overshoot. The camera720 minimum rose from 94.88% to 95.46% of OpenH264 speed. Ananta at 8 Mbps and Zero AD at 8 and 16 Mbps still fell short. [Duplicate OpenH264 endpoints](angles.md) still invalidate Not Broken and Omuomu. All 31 separate half-rate stress runs finished without buffer debt across 5,640 pictures. Minimum credit was 3,320 bits.
* Live and Recording can compare a spatial Intra8×8 candidate against inter prediction in P pictures using reconstructed samples and CABAC cost. Live gained Pac-Man 256 on quality and CDEF Dance on speed. The latter has just 0.43 percentage points of speed margin. All 11 remaining quality failures miss SSIM. Six also miss PSNR and three miss VMAF.
* Recording improved SSIM BD-rate on 30 clips, with a median paired change of −3.04 percentage points. Only Kindred Zia and Probably Stolen pass. All other clips still miss SSIM, 19 miss PSNR and 21 miss VMAF.

| Median BD-rate | PSNR | SSIM dB | VMAF | Clips improved in metric order |
|---|---:|---:|---:|---:|
| ZeroLatency, 29 valid curves | −15.65% → −14.85% | −19.42% → −20.08% | −16.61% → −18.01% | 18 / 21 / 24 |
| Live | −4.37% → −6.08% | +6.77% → +2.33% | −13.05% → −13.15% | 28 / 29 / 26 |
| Recording | +14.74% → +12.12% | +30.51% → +26.80% | +17.95% → +15.06% | 29 / 30 / 30 |

The arrows compare medians of the same sets of clips. The largest ZeroLatency regression was game1080 at +3.91, +3.82 and +2.45 percentage points respectively. All three metrics stayed within the limit.

| Mode | Minimum fps | Minimum relative speed | Median relative speed | Median CPU seconds per input second | Median peak RSS (MiB) | Largest p99 (ms) |
|---|---:|---:|---:|---:|---:|---:|
| ZeroLatency | 166.09 | 91.77% | 130.28% | 0.25 | 18.52 | 11.07 |
| Live | 83.09 | 95.43% | 150.91% | 0.53 | 58.14 | 193.62 |
| Recording | 76.95 | 137.74% | 214.68% | 0.63 | 147.99 | 576.58 |

Medians weight first-pass points equally. Extrema include repeats. The p99 values include queuing. Peak in-flight picture counts were 1, 11 and 41, respectively. Energy was unavailable.

## Motion supplement

[Four windows from three works](../../datasets/motion-dev.csv) add 1,920 pictures per mode at native frame rates. They are development inputs. Neither this comparison nor the main run used validation or final test media.

| Mode | Quality | Speed | Both | Speed points | Repeats | Minimum fps |
|---|---:|---:|---:|---:|---:|---:|
| ZeroLatency | 2/4 | 1/4 | 0/4 | 8/16 | 7 | 138.07 |
| Live | 1/4 | 2/4 | 1/4 | 12/16 | 5 | 76.58 |
| Recording | 0/4 | 3/4 | 0/4 | 15/16 | 6 | 55.32 |

ZeroLatency gained Crowd Run on quality as VMAF BD-rate fell from +10.29% to +6.89%. Ducks still misses VMAF at +18.51%. Blue Sky has a non-increasing reference VMAF curve. Live passes both gates on Blue Sky only. Ducks at 4 Mbps passed speed initially and failed its repeat. Recording missed all three quality targets on all four clips. Crowd Run at CRF 22 measured 55.4 and 55.3 fps. Both were over twice the control throughput but below the absolute floor.

## Reproduction

Use release encoder `e98062c` with `rayon`, without statistics, and tools from `4dfce9e`. Use separate directories for each mode and set. Each main run contains 22,560 candidate pictures plus the existing 120-picture extension in Live. The controls remain OpenH264 2.7.0, x264 veryfast and x264 medium.

1. Follow the [quality procedure](recording.md#controls-and-checks) with `--preset mac-dev2` and `--side candidate` on the regression and dev splits. Use the same Recording controls. For ZeroLatency and Live pass [the pinned controls](../freeze1/baseline/quality.csv) to `join_quality.py --controls`. For Live also save the header and the Mini Metro candidate row from the dev `--half-rate` run as `extension.csv` before joining. Keep ZeroLatency [half-rate stress](refresh.md#reproduction) separate.
2. For the [motion set](../../datasets/README.md) use `--manifest crates/wmedia_bench/datasets/motion-dev.csv`, its own cache and both sides on `--split dev`. Pass the same manifest to [join_quality.py](../../tools/join_quality.py) without historical controls.
3. Use [confirm.py](../../tools/confirm.py) with `--preset mac-dev2` and [scorecard.py](../../tools/scorecard.py) with the corresponding mode. Supply matching splits and manifest to both. Concatenate the three scorecards in table order with one header per set.

Every timed wmedia and OpenH264 bitstream matched its independently verified quality run by SHA-256. The [threaded x264 control](../tracks_protocol.md) can vary. In Live, 415/531 main and 15/63 supplemental timed control hashes differed. Across the 531 main runs the median absolute rate change was 0.068% and the largest was 3.64%. Only the pinned quality controls entered BD-rate. The load guard discarded 24 attempts. Local timings, process samples, traces and logs stay outside Git.

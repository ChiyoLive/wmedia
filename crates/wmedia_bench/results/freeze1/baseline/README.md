# B. Frozen Apple M1 baseline

Both modes passed all six original regressions. On the 21 development sources each mode passed 11, with just seven successes in common. The two modes have different controls. The [scorecard](scorecard.csv) keeps every input, including the one that failed to encode at all four rates.

| Group | Mode | All speed checks | All quality checks | Both |
|---|---|---:|---:|---:|
| Fixed | ZeroLatency | 6/6 | 6/6 | 6/6 |
| Fixed | Live | 6/6 | 6/6 | 6/6 |
| Platform | ZeroLatency | 1/4 | 2/4 | 1/4 |
| Platform | Live | 4/4 | 2/4 | 2/4 |
| Development | ZeroLatency | 16/21 | 13/21 | 11/21 |
| Development | Live | 21/21 | 11/21 | 11/21 |

Ikiru, Mini Metro, Pac-Man 256 and Requiem pass only in ZeroLatency. CDEF Dance, EXVS, Not Broken and Omuomu pass only in Live. These are development results on sources available during tuning. They establish no held-out pass.

## Coverage and quality

We measured the [mac-v1 preset](../README.md) once per mode, across all 10 regression and 21 development clips. The original six represent three works at two resolutions each. The extra four represent two works. The development set has 21 content IDs. Each nominal rate covers 5,640 source frames per mode. Four 600-frame clips run continuously. The lock preserves the original rates from 25 to 60 Hz, including 30000/1001.

[Verified points](quality.csv) · [All BD-rates](curves.csv) · [Failed encodes](failures.csv) · [Additional points](extension.csv)

| Group | Mode | Verified candidate points | PSNR ≤ +10% | SSIM ≤ +10% | VMAF ≤ +10% | All three |
|---|---|---:|---:|---:|---:|---:|
| Fixed | ZeroLatency | 24/24 | 6/6 | 6/6 | 6/6 | 6/6 |
| Fixed | Live | 24/24 | 6/6 | 6/6 | 6/6 | 6/6 |
| Platform | ZeroLatency | 11/16 | 2/4 | 2/4 | 2/4 | 2/4 |
| Platform | Live | 16/16 | 2/4 | 2/4 | 2/4 | 2/4 |
| Development | ZeroLatency | 80/84 | 13/21 | 13/21 | 15/21 | 13/21 |
| Development | Live | 85/85 | 14/21 | 11/21 | 18/21 | 11/21 |

All 249 fresh controls decoded. Every completed wmedia stream passed packet accounting, queue bounds, one-second credit and bytewise reconstruction against FFmpeg. With 240 successful wmedia runs, the 489 streams cover 89,400 independently decoded pictures. No clips were rescaled to fit a track.

- The narrowest fixed quality margins are camera1080 SSIM at +9.778% in ZeroLatency and camera720 SSIM at +9.459% in Live. Both camera clips come from the same source.
- Both modes pass both Circus sizes. ZeroLatency rejects 2340×1080 Dream before encoding. Its 147×68 macroblocks exceed the [implementation limit](../../../../wmedia_h264/src/lib.rs) of 8,704 for the Baseline path. Dream 590p at 1 Mbps exhausts credit at input PTS 109. In Live the two Dream SSIM penalties reach +62.531% and +130.006% respectively.
- ZeroLatency exhausts credit on EXVS and Zero AD at both 2 and 4 Mbps. OpenH264 produces identical streams at the top two rates on Not Broken and Omuomu. The repeated streams invalidate both curves. These two cases give no measured BD-rate loss. All six incomplete or invalid ZeroLatency curves across regression and development count as failures.
- In development, Freedoom, Manifold Garden, Shaka Apex and Shaka Driving miss quality in both modes. ZeroLatency exceeds all three limits on both Shaka clips. Live additionally misses on Ananta, Ikiru, Mini Metro, Pac-Man 256, Requiem and Zero AD. Every Live development quality failure exceeds the SSIM limit.
- On Mini Metro, the highest Live SSIM was 0.998620 while the lowest x264 SSIM was 0.998673. Halving the low end to 0.5 Mbps on both sides gave an overlapping range. All five points contribute to each metric. The resulting BD-rates are −6.413% PSNR, +26.763% SSIM and −13.052% VMAF. At a target of 8 Mbps this candidate used 0.961 Mbps, so a same-target comparison would hide the actual rate difference.

## Threaded control sensitivity

The primary comparison retains all 108 previously measured Live reference rows from R25 and the development baseline. The four additional regressions and Mini Metro extension use their fresh controls. Replacing the 108 archived rows with the [new x264 runs](fresh-x264.csv) changed 81 hashes and zero per-metric decisions. The largest movement was Ananta SSIM, from +32.958% to +33.504%. The new camera720 and camera1080 SSIM results were +9.484% and +9.362%. Both still passed. The [second calculation](fresh-curves.csv) measures sensitivity to one additional reference encode per point.

## Timing

Each point uses three separate processes per side, in AB, BA, AB order. We kept 240 groups and repeated 107 under the [predeclared rules](../README.md#timing-and-audit-procedure). The preflight check recorded 14 two-minute timeouts before the first point. The load check rejected 11 first-sweep attempts and 6 repeat attempts. All 347 accepted groups met the CPU limits. The 2,082 accepted processes include 1,041 wmedia encodes. Every candidate and OpenH264 hash matched its decoded counterpart. No speed measurement includes reconstruction output or an independent decode.

[First summary](timing-summary.csv) · [Processes](timing.csv) · [Load](timing-load.csv) · [Repeat summary](repeat-summary.csv) · [Processes](repeat.csv) · [Load](repeat-load.csv)

| Group | Mode | Speed passes, first | Repeat | Min fps | Min vs control | Max CPU s/s | Max RSS MiB | Max p99 ms |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Fixed | ZeroLatency | 24/24 | 24/24 | 203.305 | 95.908% | 0.918 | 19.344 | 8.855 |
| Fixed | Live | 24/24 | 24/24 | 107.652 | 109.757% | 1.739 | 59.406 | 116.870 |
| Platform | ZeroLatency | 10/11 | 3/4 | 258.353 | 92.853% | 0.340 | 19.188 | 11.398 |
| Platform | Live | 16/16 | 4/4 | 101.781 | 119.216% | 0.899 | 81.453 | 151.560 |
| Development | ZeroLatency | 69/80 | 19/27 | 182.066 | 73.213% | 1.056 | 29.188 | 11.710 |
| Development | Live | 85/85 | 24/24 | 96.734 | 95.110% | 1.937 | 79.578 | 147.252 |

Speed fractions count measured groups. The opening table counts missing points as failures. Each extreme is over point medians in both sweeps. CPU is seconds per second of source. Energy was unavailable. Six out of 90,000 accepted ZeroLatency pictures exceeded one input frame period. In Live 72,752 out of 92,520 did so, including 10 frames of lookahead and queue residence in unpaced processing. These are no-drop throughput tests. They do not measure end-to-end playout delay.

- On the fixed inputs, ZeroLatency came closest to the relative floor at camera720 4 Mbps, reaching 95.908% and 96.955% of OpenH264. Circus 1080p at 8 Mbps missed in both runs at 92.853% and 93.584%.
- ZeroLatency was fast enough in absolute fps on all measured points. The relative speed check cost two otherwise passing development curves, Ananta and CDEF Dance. Ananta at 16 Mbps was the only point to change decision between sweeps at 94.880% and 95.009%. Its miss stands. Zero AD at 16 Mbps had the lowest relative speed at 73.213%.
- Live CDEF Dance at 4 Mbps reached 95.110% and 95.196% of x264 veryfast. Only two of three repeat pairs passed. [R25](../../r25/README.md) measured 94.433% then 96.162% on the same setting. The prior miss still stands in that study. The current margin is too small to count on in deployment.

## Reproduce the extension

Follow the [quality procedure](../README.md#reproduction). Before joining the outputs, write the two extra rows from this command to the same scratch directory R. Use the same locked Mini Metro input and mac-v1 binary. A subsequent candidate should use only the candidate row and share this control.

```sh
PYTHONPATH=crates/wmedia_bench/tools python3 - "$R" <<'PY'
import sys
from pathlib import Path
from types import SimpleNamespace
import confirm, tracks

tools, env = tracks.preset("mac-v1", "live")
args = SimpleNamespace(mode="live", tools=tools, encoder_env=env, test="quality",
                       encoder=Path("target/release/wmedia_bench"), no_bframes=False, flat_b=False)
(path, w, h, fps, frames), = tracks.locked_inputs("dev", tracks.corpus.cache_root(), {"mini-metro"})
rows = [tracks.measure(args, path.resolve(), h, 500000, ours, 0, width=w, fps=fps, frames=frames)
        for ours in (False, True)]
confirm.write(Path(sys.argv[1]) / "extension.csv", tracks.HEADER,
              ([round(x, 6) if isinstance(x, float) else x for x in row] for row in rows))
PY
```

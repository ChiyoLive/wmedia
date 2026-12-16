# Live motion prediction at coarse quantization

The [R7](../r7/README.md) Live settings serve as the control. On the low-rate camera clips, the CABAC residual counters attributed about 11% (720p, 1 Mbps) and 9% (1080p, 2 Mbps) of non-IDR bytes to luma and chroma coefficients. This left little room for coefficient-only changes. The remaining bytes include motion information, flags, headers and escape bytes.

The candidate compares two ways of using the neighbours' motion information. A zero vector above or to the left can force P_Skip to zero even when the predicted vector is fractional. Retain the unrounded predictor in the existing SATD comparison. Its vector difference costs little to signal. Also compare P_Skip to the coded candidate using reconstructed samples and the current CABAC state. Both changes start at local luma QP 36. The thresholds are independent and both settings are opt-in.

The final skip comparison can reuse the sum of squared errors accumulated by the three plane checks. Only visible samples count on partial macroblocks. The optional structural distortion calculation still reads the reconstructed samples. This removes a redundant pass when the skip probe succeeds. Its effect on wall time remains unmeasured.

## Quality against x264 veryfast

All entries are BD-rate percentages over the common quality range at actual Annex B rates, control → candidate. The [control points](control.csv) and [candidate points](candidate.csv) share the exact same external reference rows. See the [control curves](control-curves.csv) and [candidate curves](candidate-curves.csv). A clip passes quality only when all three metrics are at most +10%.

| Clip | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| camera720 | 15.749 → 13.708 | 33.679 → 32.086 | 3.472 → 0.179 |
| camera1080 | 12.156 → 10.527 | 36.225 → 35.023 | −5.117 → −7.640 |
| game720 | 2.932 → 0.409 | 3.810 → 2.123 | 4.023 → −4.717 |
| game1080 | 2.786 → 1.920 | 12.272 → 12.061 | −2.135 → −5.847 |
| screen720 | −49.379 → −49.375 | −41.935 → −41.928 | −45.597 → −45.579 |
| screen1080 | −49.046 → −49.047 | −40.473 → −40.472 | −45.137 → −45.140 |
| ananta | 55.292 → 50.641 | 81.785 → 78.316 | 27.645 → 22.386 |
| exvs | 3.657 → 0.791 | 11.245 → 8.417 | 1.083 → −2.382 |
| zero-ad | 70.168 → 69.367 | 55.530 → 52.805 | 29.314 → 27.104 |

The six fixed regressions remained at 3/6 quality passes. At 1 Mbps game720 gained 1.63 dB PSNR and 11.37 VMAF points while using 15.7 kbps less. The 2 Mbps game720 SSIM fell by 0.00043. The two screen curves moved by less than 0.02 percentage points on each metric. The two camera SSIM gaps still exceed +30%.

On the three selected development inputs, EXVS crossed the SSIM threshold. Ananta and Zero AD improved on all metrics and still miss all three limits. The [historical development baseline](../development/README.md) had incomplete curves on EXVS and Zero AD. Both sides here use the existing Live low-credit skip policy and complete those curves. The new changes cannot be credited with recovering the missing packets.

Each run used four workers, four slices, ten future pictures and a one-second VBV. The driver checked peak in-flight count, packet lengths, drain and the Live budget in decode order. The initial full buffer permits short bursts. At a 2 Mbps target, EXVS averaged 2.559 Mbps and Zero AD averaged 2.659 Mbps in the candidate. At 4 Mbps Zero AD averaged 5.195 Mbps. These 120-frame samples do not demonstrate long-run rate convergence.

## Full Live development sweep

The [84 operating points](native.csv) use all 21 development clips at their locked frame rates and lengths, with 4,440 frames per pass through the corpus. All 17,760 candidate frames decoded correctly. The three selected inputs from the controlled experiment above are included once. The x264 veryfast rows are identical to the [historical baseline](../development/quality.csv). The comparison with `7216b5f` includes earlier changes to motion search, B-picture scheduling, startup and VBV handling. Only the nine-clip comparison above isolates the two new settings together.

| Live configuration | Encodes completed | PSNR passes | SSIM passes | VMAF passes | All three |
|---|---:|---:|---:|---:|---:|
| [Historical baseline](../development/curves.csv) | 81/84 | 12/21 | 7/21 | 13/21 | 7/21 |
| [Candidate, original ladder](native-curves.csv) | 84/84 | 14/21 | 9/21 | 17/21 | 9/21 |
| [Candidate with Mini Metro extension](extended-curves.csv) | 85/85 | 14/21 | 9/21 | 17/21 | 9/21 |

All seven earlier passes held. EXVS and Ileheart Milk Crown also passed. SSIM exceeded +10% on all twelve remaining inputs after the extension. The largest excesses were Ananta (+78.316%), Ikiru (+64.808%) and Shaka Apex (+54.173%). Of the 18 clips with comparable four-point SSIM curves on both sides, 14 improved. Kindred Zia, Ohka Art, QuizKnock and RWBY Ruby regressed. Ohka Art reached +9.495% and needs another independent comparison near the threshold.

Mini Metro had no SSIM overlap on the original ladder. At an 8 Mbps target the candidate used 983.72 kbps and reached 0.998579 SSIM. The lowest x264 point reached 0.998673. Following the [extension rule](../tracks_protocol.md), double the top candidate target to 16 Mbps and retain every original sample. The [additional encode](extension.csv) used 1,887.544 kbps and reached 0.999128 SSIM. The five-point candidate against the four original x264 samples gave −4.238% PSNR, +44.710% SSIM and −22.184% VMAF. The narrow overlap and substantial bitrate undershoot warrant further investigation.

## Scope and reproduction

The fixed control and x264 rows come from the [buffered comparison](../buffered/README.md). The native x264 rows come from [development](../development/quality.csv). FFmpeg decoded the 109 candidate encodes (24 fixed, 84 native, one extension) and 12 new native control encodes with strict error handling. The decoded I420 samples matched the encoder's reconstruction byte for byte. The candidate changed 22 of 36 control hashes. No validation or test inputs were used. These measurements establish quality only. Ignore clock fields collected during reconstruction. Use separate [load-checked speed trials](../tracks_protocol.md#timing-isolation) for performance.

After reusing the skip error, the [release replay](replay.csv) reproduced 193 expected SHA-256 hashes across 30,840 frames. The `joint` rows cover the 109 Live candidates. The `base` rows cover the 36 Live controls, 24 [ZeroLatency](../motion/moving_skip.csv) and 24 [Recording](../buffered/recording.csv) encodes. The replay used the corresponding settings and omitted reconstruction output. Every stream passed the driver checks for packet count, packet bytes, peak queue depth and, for Live, VBV credit.

All build, test and replay jobs had finished before the [CPU preflight](preflight.csv). The 120 one-second samples ranged from 0.934 to 3.841 busy logical cores with a median of 1.856. None reached the 0.8-core start limit. No speed group started. The earlier R7 timings apply to the earlier build only.

Run from the repository root after [corpus preparation](../../datasets/README.md). Keep the reference rows in each archive for the same x264 comparison. Recompute the tables with the following commands.

```sh
B=crates/wmedia_bench
cargo build --offline --locked --release -p wmedia_bench --features rayon --bins --example track_bd
target/release/examples/track_bd "$B/results/r8/control.csv"
target/release/examples/track_bd "$B/results/r8/candidate.csv"
target/release/examples/track_bd "$B/results/r8/native.csv"
```

To repeat the wmedia encodes, use the common and Live [buffered settings](../buffered/README.md#reproduction) with `--tools aq-tree-b-rdo-angles` for both runs. Set `D` to the directory of the six verified regression files. For Ananta, EXVS and Zero AD use their prepared files at the [locked geometry and frame rate](../../datasets/wmedia-bench.lock.csv) with `--format WIDTHxHEIGHT@FPS` when the filename lacks a resolution suffix. All nine inputs use 120 frames.

```sh
python3 "$B/tools/tracks.py" live quality "$D"/{camera,game,screen}{720,1080}.yuv --tools aq-tree-b-rdo-angles --side candidate > control-wmedia.csv
WMEDIA_BENCH_ZERO_MVD_QP=36 WMEDIA_BENCH_SKIP_RDO=8,256,36 python3 "$B/tools/tracks.py" live quality "$D"/{camera,game,screen}{720,1080}.yuv --tools aq-tree-b-rdo-angles --side candidate > candidate-wmedia.csv
```

For the native sweep, keep the same environment and pair the new candidate with the original x264 rows to avoid differences between threaded ABR runs. Check the unrounded percentages before formatting the table.

```sh
WMEDIA_BENCH_ZERO_MVD_QP=36 WMEDIA_BENCH_SKIP_RDO=8,256,36 python3 "$B/tools/tracks.py" live quality --split dev --tools aq-tree-b-rdo-angles --side candidate > native-wmedia.csv
awk -F, 'NR == 1 || ($1 == "live" && $4 == "reference")' "$B/results/development/quality.csv" > native-x264.csv
target/release/examples/track_bd --full-precision native-x264.csv native-wmedia.csv
target/release/examples/track_bd --full-precision "$B/results/r8/native.csv" "$B/results/r8/extension.csv"
```

To regenerate the extra point, use the same Live environment including both candidate settings. The input is 1280×716 at 60 Hz.

```sh
PYTHONPATH="$B/tools" WMEDIA_BENCH_ZERO_MVD_QP=36 WMEDIA_BENCH_SKIP_RDO=8,256,36 python3 - <<'PY'
from pathlib import Path
from types import SimpleNamespace
import csv, sys, tracks

(path, w, h, fps, frames), = tracks.locked_inputs("dev", tracks.corpus.cache_root(), {"mini-metro"})
args = SimpleNamespace(mode="live", test="quality", tools="aq-tree-b-rdo-angles",
                       encoder=Path("target/release/wmedia_bench"), no_bframes=False, flat_b=False)
row = tracks.measure(args, path.resolve(), h, 16000000, True, 0, width=w, fps=fps, frames=frames)
csv.writer(sys.stdout).writerow(round(v, 6) if isinstance(v, float) else v for v in row)
PY
```

Use the [residual counters](../coeff_review.md) only in a separate diagnostic build. Sum the four Q8 counters for each non-IDR picture and divide by 2,048 to estimate bytes. Use the same non-IDR subset of packet lengths as the denominator.

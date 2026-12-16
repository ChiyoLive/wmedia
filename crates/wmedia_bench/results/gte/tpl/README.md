# GTE-2 reconstruction error in Live

> **Archived experiment.** Run these commands against `da554b1` with its research tools. See the [archive notes](../README.md).

**Stop this predictor at the ranking stage.** The [rule fixed in
013a5b8](../../../../wmedia_h264_enc/RESEARCH.md#gte-2-reconstruction-error-in-live)
required a positive score above all four controls on three works and on
the equal-work mean. T passed only on Ohka Art. It beat D on three works
but lost enough on EXVS to trail D overall. No joint intervention or
preset change follows. This screen cannot establish BD-rate or speed.

## Results

Values are mean measured net savings per individual selection, in squared
error units. Higher is better. Zero is the cost of leaving the block alone.
Each window contributes the average of four independent interventions.
Eight windows per work and four works receive equal weight. See the
[window choices](windows.csv), [clip scores and rank correlations](scores.csv)
and [decision](decision.csv).

| Work | A, MB-tree | Count | B, simple | D, add local SSE | T, add propagation | T picks (+ / 0 / −) |
|---|---:|---:|---:|---:|---:|---:|
| EXVS | -136.75 | -105301.34 | -61521.63 | -50655.28 | -64693.44 | 1 / 23 / 8 |
| Ananta | -6826.53 | 684.75 | -485.09 | -4514.28 | -2553.34 | 7 / 8 / 17 |
| Ohka Art | 170.38 | 78.28 | 112.63 | 96.50 | 189.22 | 9 / 21 / 2 |
| Shaka Driving | -18863.72 | -6936.00 | -13040.38 | -9618.88 | -5813.31 | 9 / 8 / 15 |
| Mean (counts summed) | -6414.16 | -27868.58 | -18733.62 | -16172.98 | -18217.72 | 26 / 60 / 42 |

T improved over D in 10 windows, tied in 10 and lost in 12. These examples
pair the lowest scoring T pick with the best unselected block in the
window of greatest regret on each work. See [predictions](probes.csv)
and the [original intervention records](../live/probes.csv).

| Work | Display PTS | Selected block | Net | Missed block | Net |
|---|---:|---:|---:|---:|---:|
| EXVS | 37 | 5777 | -380419 | 5064 | 1592639 |
| Ananta | 82 | 6803 | -57869 | 4498 | 53522 |
| Ohka Art | 188 | 2675 | 0 | 2770 | 4845 |
| Shaka Driving | 35 | 2273 | -417679 | 3071 | 43240 |

At EXVS PTS 37, T replaced D's neutral block 3108 with 5777. Predicting
from reconstructed pixels increased estimated distortion for both 5777
and 5064. Lowering the target QP by one produced opposite effects on
dependent pictures, costing 330295 for 5777 and saving 1732602 for 5064.
The error relative to a pristine reference and the recoverable portion
of that error under one QP step are different quantities.

Of 163 probes with no incoming preview path, 46 still changed the net
cost of dependent pictures and 16 saved cost overall. Both propagation
features are zero there. This includes the missed Ohka Art block 2770 and
the costly Shaka Driving pick 2273. Full-picture effects can include
neighbor decisions and entropy coding. These observations alone cannot
attribute the losses to missed motion links. In R3 keep this subset visible
when comparing past, future and joint predictors. Revisit this approximation
if a model of marginal changes improves ranking on matched controls.

## Method and limits

Use the [GTE-1 Live configuration and labels](../live/README.md) without
resampling. Re-encode all 1440 control pictures on Apple M1 with Rust
1.98.1, native release, Rayon and four slices. Require identical locked
inputs, schedules, probe manifests, streams and reconstructions. FFmpeg
7.1.1 independently decoded the controls to the same display-order I420
hashes. Reuse the prior 512 verified trials. Validation and test stay sealed.

The test implementation (`crates/wmedia_h264_enc/src/gte/tpl.rs`) uses
the paired-reference idea from [Han et al.](https://arxiv.org/abs/2108.11586).
D adds the anchor's local luma SSE to B. T adds two signed differences.
Trace each admitted future source block along the same positive-weight
preview links used for B. Retain the endpoint at four-pixel precision.
Only measure visible tiles overlapping the assigned anchor block. Across
2554 paths this gives 35732 pairs of 4×4 luma residuals.

Hold motion and anchor slice QP fixed. Transform, quantize, reconstruct
and clip both predictions. Subtract the original-reference cost from the
reconstructed-reference cost and sum SSE and bits separately per probe.
Bit counts cover CAVLC residual syntax at fixed `nC = 0` before padding.
The real Live stream uses CABAC. Motion search, mode changes, chroma,
deblocking and recursive prediction changes are outside this proxy.
It needs a preliminary anchor encode. Only forward display-time preview
paths enter the features, even where the measured outcome includes a
reordered B picture. No trial results or future reconstructions enter
the [feature table](features.csv).

Fit B, D and T separately with the same ridge estimator (`crates/wmedia_bench/tools/gte_report.py`)
on three works, then score the excluded fourth. Keep the original penalty,
training-only normalization and raster tie break. See [models](models.csv).
The best four labels in hindsight average 60909.16, a diagnostic ceiling
for these particular samples.

## Cost and reproduction

[Timings](timings.csv) are elapsed time on one thread per sampled
16-candidate window, excluding file I/O and the preliminary encode.
Projection includes retracing the preview paths. The three reusable luma
buffers occupy 6220800 bytes. Scratch counts the estimates, field pointers
and bit buffer capacities. It excludes allocator overhead, stack and the
offline frame index.

| Work | Median local (µs) | Median projection (ms) | Peak scratch (bytes) |
|---|---:|---:|---:|
| EXVS | 4.08 | 1.155 | 728 |
| Ananta | 4.25 | 1.242 | 736 |
| Ohka Art | 4.60 | 1.245 | 736 |
| Shaka Driving | 4.48 | 1.062 | 728 |

The [four Cargo test runs](runs.csv) with a warm build took 13.584 s
wall and 30.703 s CPU in total, with peak RSS up to 97.969 MiB. This
includes control encoding, sampling and file I/O. External FFmpeg and
Python scoring are separate. These timings cannot predict full-frame
online overhead.

At commit `e989da9` the commands below reproduce scoring and collection.
The first command audits the archived features and GTE-1 labels offline.
The second needs the four prepared clips, cached build dependencies,
FFmpeg and a fresh output directory. Intermediate media stay in
`target/gte2`. Two collections produced identical feature, model, probe,
window and decision tables.

```sh
uv run --no-sync python crates/wmedia_bench/tools/tpl.py
uv run --no-sync python crates/wmedia_bench/tools/tpl.py --collect target/gte2-reproduction
```

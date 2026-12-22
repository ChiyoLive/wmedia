# GTE-1 reference block ranking in Live

> **Archived experiment.** Run these commands against `da554b1` with its research tools. See the [archive notes](../README.md).

The [protocol](../../../../wmedia_h264_enc/RESEARCH.md#gte-1-first-experiment)
asks whether adding one geometric feature helps choose four of 16 candidate
blocks in a reference picture. Commit `0164e30` fixes the [sample list](manifest.csv),
[control schedule](control.csv) and replay code before measuring interventions.
This is an offline diagnostic on four development works. Validation and test
remain sealed.

## Result on Apple M1

**Stop this feature at the ranking experiment.** C earned a positive score
and beat every control on **0 of 4** works. The rule required at least three
such wins and a positive equal-clip mean above every control. Keep A as the
existing MB-tree comparison and B as a simple learned control for R2.
No online settings changed. This experiment measures neither BD-rate nor
throughput of a product preset.

Each value is mean net savings per selected block in squared-error units,
rounded to two decimals. Zero corresponds to making no intervention.

| Work | A, MB-tree | Count | B, simple features | C, add hull | Best four observed |
|---|---:|---:|---:|---:|---:|
| EXVS | -136.75 | -105301.34 | -61521.63 | -45246.25 | 186558.38 |
| Ananta | -6826.53 | 684.75 | -485.09 | -485.09 | 20416.88 |
| Ohka Art | 170.38 | 78.28 | 112.63 | 112.63 | 692.00 |
| Shaka Driving | -18863.72 | -6936.00 | -13040.38 | -14370.78 | 35969.38 |
| Equal-clip mean | -6414.16 | -27868.58 | -18733.62 | -14997.38 | 60909.16 |

In 464 of 512 probes the hull half-perimeter matched maximum displacement
within 1e-7 macroblocks. Adding the feature changed only three of 32 selected
sets. C improved on B at EXVS PTS 8, tied at EXVS PTS 22 and lost at Shaka
Driving PTS 250. The mean improvement over B therefore rests on one window.
Only Ohka Art had a positive C score, where A did better.

Of the 512 interventions, 91 saved cost, 273 broke even and 148 lost cost.
The effective block QP changed in 236 cases. At least one reconstructed
picture changed in 222 cases. A bit count can change even when pixels match.
The best four observed labels use hindsight and cannot serve as a production
predictor. R2 should test whether reconstructed reference error helps separate
profitable changes from no-ops and expensive mistakes.

Examples from the window with the largest C regret on each clip follow.
IDs use zero-based display PTS and raster block indices.

| Work | PTS | Selected block | Net | Missed block | Net |
|---|---:|---:|---:|---:|---:|
| EXVS | 37 | 5777 | -380419 | 5064 | 1592639 |
| Ananta | 51 | 1087 | -40610 | 5090 | 71542 |
| Ohka Art | 111 | 2 | -174 | 3008 | 2695 |
| Shaka Driving | 35 | 2273 | -417679 | 7137 | 72580 |

For EXVS block 5064, the current picture cost rose by 139963 while dependent
pictures saved 1732602. For block 5777 both the current picture and its
dependents lost cost. Even on that same picture, the two decisions needed
very different treatment.

## Coverage and cost

FFmpeg 7.1.1 matched all 21505 decoded pictures byte for byte, including
replayed prefixes. The 512 pairs contributed 5296 scored picture comparisons,
including 80 B pictures. At PTS 340 in Shaka Driving the window includes
the B picture at PTS 339. No probe exhausted VBV credit.

[Feature timings](features.csv) cover the 16 sampled candidates per anchor.
Tracing includes global motion estimation, finding paths and collecting
points. Hull time covers sorting and geometry only. Heap capacity counts the
point vectors and reusable hull scratch space. It excludes allocator overhead,
the preview fields and shared tracing structures.

| Work | Median trace (ms) | Median hull (µs) | Peak point and hull storage (bytes) |
|---|---:|---:|---:|
| EXVS | 1.493 | 1.854 | 1984 |
| Ananta | 1.387 | 1.625 | 2064 |
| Ohka Art | 1.371 | 0.750 | 1864 |
| Shaka Driving | 1.454 | 1.604 | 1504 |

Collection took 293.034 s wall and 723.199 s CPU across four processes.
The largest reported peak RSS was 1789.531 MiB. These offline harness costs
include replay, decoded pixels and verification. They cannot be extrapolated
to a full-picture online implementation.

## Measurement

Run the normal Live configuration on Apple M1 at 1920×1080, 8 Mbps ABR,
one second of VBV credit, 10 future pictures, GOP limit 60, four workers,
four slices and `aq-tree-b-rdo-angles`. Preserve the [locked](../../../datasets/wmedia-bench.lock.csv)
frame counts and rates. Use the test-only replay (`crates/wmedia_h264_enc/src/gte/live.rs`)
to record the accepted decisions after rate control. Compare the complete
stream and display-order reconstruction hashes with an uninstrumented bench
run. Recheck both hashes and the sample list during collection.

- Take the midpoints of eight equal bins of eligible P anchors in time order.
  Split full blocks by the upper medians of MB-tree benefit and squared
  motion magnitude. Ties go to the lower group. Sample four evenly spaced
  entries per group, filling shortages from unselected blocks in raster order.
- Replay from the preceding IDR with the same references, stationary hints,
  accepted slice QPs and post-AQ targets. Include the IDR's temporal allocation.
  The baseline replay must reproduce every packet and reconstructed byte.
  Lower only the selected P block's target by one after QP hysteresis. Keep
  local prediction decisions free. Skips and empty residuals can inherit a
  different signalled QP. Keep unchanged outcomes in every comparison.
- Count each picture once in decode order from the intervention through the
  available window. Include reordered B pictures displayed before the anchor.
  Stop before a preview boundary, IDR or unavailable reference. Verify every
  stream, including the prefix, against FFmpeg in display order. The
  [run receipts](runs.csv) count these pictures for 8 control and 128 trial
  replays per clip. They exclude the preliminary planning pass.
- Use actual Annex B bits and unweighted visible YUV SSE. Price each bit at
  the accepted control picture's `price_q8(slice_qp) / 256`. Freeze rate
  feedback for replay and check the original VBV credit schedule with every
  trial's actual sizes. The [picture records](pictures.csv) contain both
  measurements, the slice QP before and after retries, available references
  and the effective QP of the probed block. References identify picture
  relationships, not a claim that every block used both predictors.

## From observations to scores

The preview code (`crates/wmedia_h264_enc/src/gte/geometry.rs`) uses fields
admitted when choosing the anchor. Follow positive-weight links backwards,
rounding only at grid lookups. Attribute a future block to one endpoint.
Count the endpoints reaching each candidate and take the furthest temporal
offset. Compensate each step with the component-wise median translation
of reliable links. Measure distances in macroblocks relative to the anchor.
For C, add the half-perimeter of the convex hull including the origin.

[Probe labels](probes.csv) use trial minus control for bit and SSE changes.
Savings use control minus trial. Net savings include the current picture and
all remaining pictures in the window. Larger values are better. Zero means
leaving the block unchanged would cost the same.

Fit B and C separately on the other three works (384 samples). Use training
means and population deviations with unit scale for constant columns.
Minimize mean squared error plus 0.01 times the squared weight norm, with
an unpenalized intercept. [Coefficients](models.csv) use those standardized
units. Score the excluded 128 probes and rotate through all four works.
A uses the benefit before QP thresholds. Count alone is another control.

Each [window](windows.csv) reports the mean observed savings of four
individually perturbed blocks selected by each ranking. Lower raster
indices win ties. The oracle picks the best four observed labels, including
negative labels if necessary. These means do not estimate the joint effect
of changing all four at once. [Clip scores](scores.csv) weight each window
equally and include Spearman correlations over all 128 probes with average
ranks for ties. [Decision](decision.csv) uses the predeclared strict comparisons.

## Reproduction

From the repository root, audit the archived results without any media,
network access or encoding.

```sh
uv run --no-sync python crates/wmedia_bench/tools/gte_report.py
```

To run from the prepared cache with FFmpeg, Cargo dependencies and the
Python environment available, choose a fresh output directory for the last step.
Keep `target/gte1` private. It contains intermediate media.

```sh
T=crates/wmedia_bench/tools
uv run --no-sync python "$T/corpus.py" verify --clip exvs --clip ananta --clip ohka-art --clip shaka-driving
uv run --no-sync python "$T/gte.py" plan
uv run --no-sync python "$T/gte.py" collect
uv run --no-sync python "$T/gte_report.py" --gather target/gte1-report
```

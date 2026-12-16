# GTE-3 reference availability on matched B blocks

> **Archived experiment.** Run these commands against `da554b1` with its research tools. See the [archive notes](../README.md).

**Keep the simple SAD improvement as the comparison for later experiments.**
Access to the future helped on average in every work. Adding residual
correlation to the fitted SAD model failed the [screen](decision.csv)
on all four works. Leave the encoder defaults unchanged. No online curve
test is warranted for this feature.

## How much did access to a second list help?

Each number is mean net savings in squared-error units per single-block
intervention. Positive means that normal access to both lists reduced
the total B picture cost. Each work has 128 probes. The last column
compares against the better single direction chosen with hindsight.

| Work | Add future to past | Add past to future | Over best single |
|---|---:|---:|---:|
| EXVS | 35572.16 | 35061.67 | -19377.07 |
| Ananta | 3025.83 | 2418.08 | -24.58 |
| Ohka Art | 344.77 | -59.80 | -151.80 |
| Shaka Driving | 2862.19 | 3192.55 | -949.10 |
| Equal-work mean | 10451.23 | 10153.12 | -5125.64 |

- Compared with past only, normal access won 324 times, tied 133 and
  lost 55. Compared with future only the counts were 285, 135 and 92.
- Against the better single direction, normal access won 151 times,
  tied 229 and lost 132. The five largest losses were all EXVS probes
  at slice QP 48 or 50. They account for 1936067 of 3117518 gross loss
  units. The average hides large differences in the price of a bit.
- Of the 163 coordinates without an incoming R2 preview path, adding
  the future helped 117, tied 33 and hurt 13. See the [per-work
  breakdown](subsets.csv). This is a useful group to retain. The labels
  measure a different intervention from R2, so they cannot identify
  the cause of the earlier P-anchor errors.

At EXVS anchor PTS 51, B block 986, past, future and blend SAD were
2154, 3314 and 1876. The unrestricted encode matched the past-only
bits and SSE. Future alone cost 52093 more squared-error units but
saved 208 bits. At slice QP 48 the price is 3584 per bit, giving
`208 × 3584 − 52093 = 693379` net savings for future alone. Conversely,
at Ohka Art anchor PTS 188, block 2770, normal access saved 684 over
past alone and 1630 over future alone. Keep both examples for a
future RDO comparison using the same candidate pairs. This experiment
does not isolate the syntax choice that caused each difference.

## Can a ranking find profitable positions?

Each entry is the mean gain from adding the future at the selected
positions. See [clip scores and Spearman correlations](scores.csv).
The per-work winner among predictors is the raw SAD improvement on
all four works. The oracle uses measured outcomes.

| Work | A | T | SAD | S | G | Oracle |
|---|---:|---:|---:|---:|---:|---:|
| EXVS | -3315.66 | 68750.22 | 75266.41 | 63419.00 | 60642.38 | 113228.31 |
| Ananta | 3929.56 | 3331.84 | 6914.00 | 6810.19 | 6810.19 | 9390.12 |
| Ohka Art | 304.19 | 371.31 | 642.47 | 244.53 | 246.34 | 1130.03 |
| Shaka Driving | 856.19 | 7639.31 | 9281.66 | 8691.56 | 8391.84 | 12787.59 |
| Equal-work mean | 443.57 | 20023.17 | 23026.13 | 19791.32 | 19022.69 | 34134.02 |

G changed eight of S's 32 selected sets. It improved the score in
two windows, tied in 25 and lost in five. The required three positive
wins against all controls and a positive overall win were missed.
Revisit correlation only with evidence of a stable advantage over
the raw SAD difference. This comparison has no ground-truth occlusion
annotations and establishes neither subjective quality nor BD-rate.

## Verification and overhead

On Apple M1, Rust 1.98.1 native release with Rayon and FFmpeg 7.1.1,
all 1088 diagnostic streams matched decoder output for 35054 pictures
including repeated prefixes. All 1440 ordinary Live control pictures
also matched the archived stream and reconstruction hashes. The
[receipts](runs.csv) include the four Cargo invocations and their
children, including build work and trial decodes. Together they took
225.007 s wall and 426.955 s CPU, with peak reported RSS 3070.797 MiB.
Separate Python audits and external control decodes are excluded.

Median elapsed time for the three SADs and residual correlation was
167 ns per observed block, measured on the first restricted run after
alignment. Two aligned luma blocks use 512 bytes of sample storage.
Timing excludes motion search, interpolation, model fitting, ranking,
re-encoding and I/O. No product throughput or memory claim follows.

## What the comparison measures

The original [Live sample](../live/manifest.csv) contains B pictures in
only one work. To make the same comparison on all four works, use the
[protocol fixed at 0e3547](../../../../wmedia_h264_enc/RESEARCH.md#gte-3-reference-availability-in-live)
and test harness (`crates/wmedia_h264_enc/src/gte/sharing.rs`) at
`f5073d6`. Keep the 32 anchor times and 16 spatial coordinates per time.
The new labels concern B blocks at the same coordinates one frame later.
Motion can move content between these coordinates.

1. Reproduce the locked 1080p Live controls, including the schedule, probe
   manifest, stream and reconstruction hashes. Replay from IDR through
   anchor t, including any preceding B in display order. Require every
   prefix packet and reconstructed byte to match.
2. Within the admitted preview encode t+2 as P and t+1 as disposable B.
   Hold the slice QP at the control anchor's accepted value, retain spatial
   AQ, CABAC, four slices and four workers. Freeze the references. The
   imposed order and fixed price isolate the list decision from ABR.
3. Encode the unrestricted B. For each probe, repeat with just its past
   candidate and then just its future candidate. Use the ordinary joint
   search pair, including any local refinement. Require identical motion,
   AQ target and predictors' statistics across restrictions. Each restricted
   block uses a whole-block vector. The unrestricted choice can use one
   list, a blend, direct mode or a split. Subsequent blocks may adapt.
   Verify the unrestricted packet and pixels again after all 32 changes.
4. For all 34 streams per window decode from IDR with FFmpeg, checking
   every display-order I420 byte. Measure total visible B-picture YUV SSE
   and complete B access unit bits. Use the same `price_q8(slice_qp)/256`
   per bit in every arm. The identical prefix and future anchor cancel.

The [observations](observations.csv) store anchor PTS, raster index,
quarter-pixel motion vectors, feature measurements, bits and SSE. In the
[probe table](probes.csv), `net` gives the gain from adding the future to
the past, `add_past` gives the reverse, and `over_best` is their minimum.
The latter compares against the better single direction in hindsight.
It includes partition, syntax and downstream effects. The search still
sees both anchors when proposing the pair. These interventions measure
the value of allowing the resulting predictors at a block, with no
claim about running a single-reference encoder end to end.

## Ranking and reproduction

The scoring script (`crates/wmedia_bench/tools/sharing.py`) excludes each work in
turn, training on the other 384 probes. Use training-only standardization,
ridge penalty 0.01 and a free intercept. [Fitted models](models.csv)
predict the gain from allowing future prediction. Larger scores rank first,
with lower raster index breaking ties. Each [window](windows.csv) averages
the observed gains of four individual picks. Weight windows equally within
works, then average works equally. Joint gains from four simultaneous
changes remain unmeasured.

- A uses the anchor MB-tree score. T refits the [R2 features](../tpl/features.csv)
  on the new task. Both describe the earlier P anchor.
- SAD uses past SAD minus the smallest of past, future and rounded blend
  SAD. S learns from all three aligned luma SADs and the B block target QP.
- G adds one scalar to S, the Pearson correlation between the two
  motion-compensated residuals over 256 luma samples. Use zero if either
  residual is constant. S and G require both motion candidates to be
  available. Neither predicts whether to skip searching for the second.
- The all-block mean is the expected score of uniform random picks.
  The oracle ranks by the observed outcome. Neither uses a fitted model.

Run the first command for an offline audit without video. To repeat the
measurement use the four prepared dev clips, cached dependencies, FFmpeg
and a fresh destination. Intermediate media stay under `target/gte3`.
Validation and test remain sealed.

```sh
uv run --no-sync python crates/wmedia_bench/tools/sharing.py
uv run --no-sync python crates/wmedia_bench/tools/sharing.py --collect target/gte3-reproduction
```

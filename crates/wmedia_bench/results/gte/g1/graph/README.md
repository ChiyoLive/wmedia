# G1.2a · Local sharing hypergraph

**Retain the representation for controlled comparisons. The prediction
screen failed.** A graph with overlapping source edges recovered mixed
tracks that the single-source version missed. Including its prediction
lowered mean squared error on three of eight natural crops. Five wins
were required. No H.264 syntax, bitrate, geometric price or tensor theorem
was tested. The encoder remains unchanged.

## Source recovery

The [protocol](../../../../../wmedia_h264_enc/RESEARCH.md#g12a-local-sharing-hypergraph)
at `8728f4d` preceded the experiments. Two 60-window panels use 96×96
luma, lengths 8 and 16 and three seeds per panel. The first nine scenes
reuse [G1.1](../README.md). Panels uses independent texture fields in static, horizontal, vertical
and mixed quadrants, with two sources in the mixed region. The same deterministic texture generator is reused across
conditions. Repeating with new seeds tests texture sensitivity only.

| Pooled site F1 | [Seeds 1–3](graph_summary.csv) | [Seeds 4–6](graph-repeat_summary.csv) | Single source, seeds 4–6 |
|---|---:|---:|---:|
| Static | 1.000 | 1.000 | 1.000 |
| Pan | 0.995 | 0.995 | 0.995 |
| HUD | 0.953 | 0.955 | 0.972 |
| Reveal | 0.991 | 0.992 | 0.998 |
| Brightness ramp | 0.989 | 0.991 | 0.995 |
| Repeated texture | 0.995 | 0.995 | 0.995 |
| Equal blend | 0.999 | 1.000 | 0.013 |
| Panels | 0.996 | 0.996 | 0.756 |
| Rotation and scale, stress | 0.148 | 0.149 | 0.174 |

- Both panels passed the nine gated scene checks including noise.
  Reveal recovered 3,257/3,312 and 3,262/3,312 first visible returns.
  All 3,456 eligible Repeat probes in each panel had an alternate physical
  copy. Exact nonflat patch equality is deliberately easy on this fixture.
  It does not establish approximate substitutability or a coding benefit.
- The [first run](initial.csv) at `e8f3970` incorrectly linked noise 5,283
  times in 34,560 opportunities. Inner prediction alone admitted chance
  splits. The additional motion support check at `b684b6e` reduced this to
  zero on [the same seeds](graph.csv) and [fresh seeds](graph-repeat.csv).
  With zero positive labels and predictions, noise F1 is undefined.
- In a [paired exploratory test](graph-offset.csv) with seeds 7–9, the
  partition intersection moved from (48,48) to (44,52), cutting 8×8 tiles.
  [F1 fell from 0.9958 to 0.9392](graph-offset_summary.csv), versus 0.7318
  for single-source tracking on the shifted scene. The fixed local lattice
  remains a limitation. Rotation and scaling violate constant translation.
  Keep single-source controls, which also did better on HUD and Reveal.

## Construction and scoring

A vertex indexes one visible pixel by frame, row and column. Each source
edge joins observations with the same velocity v and coordinate p−tv.
A pixel can contribute to zero, one or two source edges. Different frames
can connect across gaps without filling occluded positions. Within-frame
aliases group identical nonflat interior 3×3 patches with distinct centers.
Alias membership never merges physical identities or enters the fit. The
[incidence export](../../../../examples/g1/graph/model.rs) uses separate
edge ID spaces for sources and aliases. Only the source graph predicts luma.

1. Drop t=N/2 before analysis. Withhold t−1 again to select models. In
   each fixed 8×8 tile, rank the 25 integer shifts within ±2 per axis by
   summed spatial covariance between consecutive visible frames. Skip
   gaps and out-of-bounds sites. Single-source observations need one other
   patch on the same edge within mean absolute error 12. Filter this way
   even when only one source is allowed in the ablation. Discard singleton
   edges. In mixtures the two contributions can change independently, so
   individual observations need not match.
2. Compare the one- and two-source fits on the inner holdout. Require
   at least 10% tile SSE reduction for a split, ignoring machine-zero
   single errors. After the noise failure, require each of the two motion
   peaks to score at least 1/8 and their sum at least 1/2. Each score is
   summed covariance divided by summed mean marginal variance on the inner
   training frames. These are heuristics, not inferred opacity.
3. Rebuild the graph with those tile choices. Fit centered luma as the
   sum of incident source contributions by updating each contribution
   with the mean residual on its edge. Use one sweep for disjoint edges
   and 32 for overlapping edges. Predict the missing site from its fitted
   sources or copy the previous pixel if any required source is missing.
   Restore the training mean and clip to [0,255].
4. The [scorer](../../../../examples/g1/graph/score.rs) starts at (2,2)
   every four pixels of frame zero. For every later visible frame follow
   the source edges of each anchor directly, crediting each original label
   at most once. Missing labels and unsupported anchor tracks count against
   recall. Extra sites count against precision. A gap return requires an
   observed absence followed by presence. The unknown query never counts
   as absence. Repeat counts frame-zero probes with a different same-row
   alias at a multiple of the known eight-pixel period. The estimator
   never sees this period.

## Held-out prediction

The [eight dev crops](development.csv) exactly match the G1.1b hashes,
previous-frame SSE and global selector SSE. Each contributes one 88×88
interior. Compare two selectors on the same inner target. For each tile
take the minimum inner SSE, breaking ties in column order. Refit motion
and contributions with t−1 restored, keeping the tile choices. All
candidates use only visible frames. The inner frame influences both the
graph split and the candidate choice, so only the outer target evaluates
generalization.

- The baseline includes copy, motion compensation from the previous
  frame using displacement fitted on the two previous pictures, the
  average after following motion back one more step, single-motion aligned
  average across visible pictures, local three-point cancellation and the
  prior [G1.1b global selector](../layers/README.md). Extended adds the
  graph prediction. These are prediction errors without signalling costs.
- [Equal-work mean MSE](decision.csv) went from 129.1451 to 126.6924
  (−1.90%). Ananta, Shaka Driving and EXVS improved. Shaka Apex regressed
  and four were unchanged. Copy alone achieved 107.4583. The EXVS target
  exactly duplicated its previous interior. Despite the apparent EXVS win
  against the baseline, both selectors missed that zero-error option.
- The graph won the inner contest on 45/1,152 tiles. It raised outer
  error on 21 of those. Knowing the outer errors would reduce the baseline
  candidate minimum to 40.8118 MSE and the extended minimum to 39.9570.
  This small change in the available minimum and the large selection gap
  motivate comparing rankings on a common candidate set in G1.2b.

Raw prediction columns are tile-summed SSE. `split` counts two-source
tiles, `chosen` graph selections and `worse` selections losing to baseline.
`base_miss` and `miss` count tiles above each pool's hindsight minimum.
`base_best` and `best` sum those minima. Blank gates indicate exploratory
tests and blank ratios have zero denominators.

## Reproduction

From the repository root with the existing locked dev cache. Omit both
`--dev` and `--dump` for synthetic panels only. The optional dump writes
local incidence CSVs without luma. No media is downloaded.

```sh
cargo test --locked --release -p wmedia_bench --example g1
cargo build --locked --release -p wmedia_bench --example g1
uv run --no-sync python crates/wmedia_bench/tools/g1_graph.py --dev --dump target/g12a/incidence
diff -u crates/wmedia_bench/results/gte/g1/graph/decision.csv target/g12a/report/decision.csv
target/release/examples/g1 graph-sources | shasum -a 256
target/release/examples/g1 graph-repeat-sources | shasum -a 256
target/release/examples/g1 graph-offset-sources | shasum -a 256
/usr/bin/time -l target/release/examples/g1 graph >target/g12a/measure.csv
```

SHA-256 of concatenated luma in panel row order follows.

- 1–3 `9021a796920f7662cb1090cd928613df2640040fea3a1599ea9797a64c953977`
- 4–6 `f4728481343b665a280732bab1c2340e83d8c7fc18d37ccdccf15e19b104cda6`
- 7–9 paired boundary test `f8f78d8894fb77610782546238e570293febff1bd48f73f87f745efa602fc0c5`

The [driver](../../../../tools/g1_graph.py) and offset test are at
`fedd35a`. The original two panels, all eight incidence files and dev
scores reproduced byte for byte. Apple M1, macOS arm64, rustc 1.98.1,
release defaults, one thread. At `b684b6e` the two synthetic processes
including fixtures and scoring took 6.38/6.28 s wall, 6.28/6.24 s user,
0.04/0.03 s system and 50,626,560/49,086,464 bytes peak RSS. The eight
dev processes took 1.246 and 1.280 s in two runs including pipes and
startup, excluding hashes, crop preparation and separate incidence dumps.

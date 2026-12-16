# G1.0 and G1.1 source recovery

The [protocol](../../../../wmedia_h264_enc/RESEARCH.md#first-g10-and-g11-protocol)
at `326c45c` predates the fixtures (`ad3a6a5`), tracker (`822852f`) and driver
(`6e7ca9a`). The primary tracker passed all five synthetic F1 thresholds.
The two-frame aligned control matched or exceeded its F1 on all five.
Keep this pairwise baseline for G1.2. These tests exercised no
encoder, geometric cost, arithmetic approximation bound or bitrate comparison.

[G1.1b](layers/README.md) follows up the blend failure with independent motions and a held-out prediction test.

[G1.2a](graph/README.md) tests local source hyperedges and distinct appearance substitutes.

## Observations

The [four-level experiment](bits.csv) enumerates all 16 equiprobable assignments
of four independent bits. The pairs fixture ignores one bit. Both fixtures
have three 2-bit marginals and three 1-bit pairwise mutual informations.
The observed joint entropies are 4 and 3 bits. Equality of decoded bit planes
finds one three-way source in the former and three pair-only sources in the
latter. The equality test assumes the known four-level representation.
The full pairwise distributions need not be identical. This proves a limitation
of the six scalar summaries on this example only.

[Counts by length and seed](synthetic.csv) and [pooled scores](summary.csv)
use all 54 scenes. Entries below are F1 rounded to three decimal places.

| Scene | SAD | Rank one | Chain | Visible (primary) | Aligned | Bridge |
|---|---:|---:|---:|---:|---:|---:|
| Static | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 |
| Pan | 0.988 | 0.967 | 0.983 | 0.984 | 0.984 | 0.984 |
| HUD | 0.978 | 0.927 | 0.967 | 0.969 | 0.970 | 0.976 |
| Reveal | 0.994 | 0.982 | 0.614 | 0.991 | 0.991 | 0.991 |
| Ramp | 0.426 | 0.967 | 0.983 | 0.984 | 0.984 | 0.984 |
| Zoom and rotation | 0.851 | 0.677 | 0.621 | 0.825 | 0.842 | 0.832 |
| Repeated texture | 0.365 | 0.352 | 0.980 | 0.292 | 0.362 | 0.957 |
| Independent noise | — | — | — | — | — | — |
| Equal blend | 0.000 | 0.000 | 0.001 | 0.004 | 0.005 | 0.004 |

- Visible recovered 3,068 of 3,456 first observations after occlusion.
  SAD recovered 3,191. Chain could never resume. Visible recovered 85.07%
  of complete reveal tracks. High point F1 can mask gaps.
- The ramp adds four luma units per frame to the same pan. Both brightness
  compensation and a change of spatial support are present in Aligned.
  A pairwise model suffices here. A clean attribution to either change alone
  would require another control.
- In repeated texture, a nearest tied match to frame zero can pick the wrong
  copy after sustained motion. Short steps preserve identity much better
  here. Such an alias might still be a useful coding predictor.
- Blending two independent moving textures breaks single-site matching.
  Even an ideal single-output track cannot recover both visible origins at
  once. A future test should emit a set of weighted sources per observation.
  Noise has zero true links and zero false positives for all methods. F1 is
  undefined. Blank CSV ratios denote zero denominators.

## Method

The [generator](../../../examples/g1/scenes.rs) stores up to two layer and
texture-coordinate labels per pixel. Motion and visibility follow from their
positions in each frame. There is no subpixel tolerance. The labels stay out
of [analysis](../../../examples/g1/analysis.rs). The [scorer](../../../examples/g1/score.rs)
accepts any target location carrying the same physical label. Each prediction
can satisfy one label. Whole-track accuracy requires no errors across the
window and at least one visible target. Return recall counts the first
visible frame after each gap. The same seeds recur across lengths and scenes.
These are controlled comparisons, not independent samples of natural video.

Every fourth pixel from (2,2) in frame zero starts a track. There are 576
anchors. Ties prefer smaller Manhattan displacement, then raster order.
Patches replicate edges. Searches cover integer sites within ±16 per axis of
the anchor unless otherwise stated. Each method emits at most one site per
target frame. This representation misses sources first appearing later.

- SAD minimizes 5×5 absolute differences with mean error at most 12.
- Rank one fits a positive multiple of the centered anchor patch to the
  centered target. Require at most 10% unexplained energy, quantized in
  1/10000 units. Reject flat patches.
- Chain follows the previous site within ±4 and stops on rejection.
  Its cost compensates the difference between rounded 5×5 means and combines
  25 fine samples with nine stride-two samples of a 3×3 box-filtered image.
  Require mean absolute error at most 12.
- Visible uses that cost averaged over the anchor and last accepted observation.
  It requires the reverse search to return to the anchor within the same
  error threshold. The anchor persists across gaps.
- Aligned and Bridge are exploratory additions after the first synthetic run.
  Aligned uses the compensated two-scale cost against the anchor alone.
  Bridge follows short steps first and uses Visible when a step fails or
  the previous site is missing. Neither changes the primary verdict.
  The original four methods reproduced their first counts exactly.

[Development coverage](development.csv) checks the central 16 frames and
96×96 center crop from eight locked dev clips after freezing the tracker.
The driver verifies the full I420 hashes in the [lock](../../../datasets/wmedia-bench.lock.csv).
Each row records the crop hash and the hash of the complete six-method
track output for that crop. Coverage counts filled target sites. The last
column counts the fraction of anchors observed in at least three frames
including the anchor. Visible coverage ranges from 11.85% on EXVS to
89.20% on ohka-art. Coverage cannot establish correctness. Validation and
test were not decoded or measured.

## Reproduction

Run from the repository root with the locked dev cache. Omit `--dev` for
synthetic data only. The driver also accepts `--root` for the corpus cache.
It never downloads video.

```sh
cargo build --release --locked -p wmedia_bench --example g1
uv run --no-sync python crates/wmedia_bench/tools/g1.py --dev --out target/g1/replay
diff -u crates/wmedia_bench/results/gte/g1/summary.csv target/g1/replay/summary.csv
target/release/examples/g1 sources 2>target/g1/order.txt | shasum -a 256
/usr/bin/time -l target/release/examples/g1 synthetic >target/g1/measure.csv
```

Synthetic luma SHA-256 in generator order is
`464fd2542d7e1b7a62b4bb786d16c19100a21540a767bc92fd4486e1c3b434fd`.
Two full runs produced identical CSVs. On Apple M1, macOS arm64, rustc
1.98.1, release defaults, one thread, one synthetic process including
generation, all six methods and scoring took 9.76 s wall, 9.38 s user,
0.05 s system and 25,346,048 bytes peak RSS. One replay of all eight
development crops took 1.734 s for the tracking processes including pipes
and startup, excluding cache verification and crop extraction. These are
cost observations only.

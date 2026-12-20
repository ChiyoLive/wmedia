# GTE-4 motion seed comparison

> **Archived experiment.** Run these commands against `da554b1` with its research tools. See the [archive notes](../README.md).

**Keep the existing temporal option for further study. Stop this local
rank-one proposal.** L cleared all simpler policies on zero of four
works. Advancing required at least three wins and a win on the equal-work
mean. The temporal path T ranked first on three works. No default changed.

## Integer search results

Hit rates and gaps use equal anchor and work weighting. A hit reaches
the exhaustive minimum cost. Gap is excess luma SAD plus motion-vector
cost over that minimum, lower is better. The counts on the right cover
all 3222 searched blocks. Wins and losses are changes in cost against C.

| Proposal | Hit rate | Gap | Generated | New evaluations | Wins | Losses |
|---|---:|---:|---:|---:|---:|---:|
| C, common search | 79.30% | 116.65 | — | — | — | — |
| T, temporal path | 80.22% | 98.62 | 2401 | 600 | 107 | 38 |
| G, global median | 79.30% | 116.65 | 3222 | 0 | 0 | 0 |
| M, local median | 79.71% | 103.89 | 2905 | 490 | 64 | 31 |
| L, local rank-one fit | 79.40% | 112.49 | 2123 | 203 | 8 | 4 |

| Work | C hit | T hit | M hit | L hit | C gap | T gap | M gap | L gap |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| EXVS | 63.10% | 65.24% | 64.48% | 63.48% | 298.42 | 248.92 | 264.70 | 293.21 |
| Ananta | 93.91% | 94.10% | 93.91% | 93.91% | 8.57 | 8.52 | 8.57 | 8.57 |
| Ohka Art | 98.61% | 98.46% | 98.61% | 98.61% | 0.35 | 0.67 | 0.50 | 0.35 |
| Shaka Driving | 61.58% | 63.07% | 61.85% | 61.58% | 159.27 | 136.35 | 141.77 | 147.84 |

T recovered 54 exhaustive hits and lost 21. Its advantage appeared in
both [sampling groups](panels.csv). Counting individual hits without
reweighting, T improved from 289 to 292 on the 391 searched original
coordinates, and from 2205 to 2235 on the 2831 additional ones. Global
medians were zero on all sampled anchors. C already tests zero, so this
sample provides no evidence on a coherent nonzero global pan.

At EXVS PTS 97 block 7066, T proposed (-48, 44) and reduced cost from
17508 to the minimum of 2236. At PTS 37 block 3172, T proposed (-4, -8)
and cost rose from 2262 to 3526 against a minimum of 2056. A proposal
can change the diamond center or displace another visit. At Shaka Driving
PTS 106 block 6218, L reduced cost from 9731 to 1499. M reached the same
minimum. A single large win accounts for the entire improvement of L
on this work before its one loss. Revisit the fit if it can produce
useful candidates that the cheaper median and temporal path both miss.

## Follow-up on the existing temporal switch

Because T led the integer screen, separately test the existing
`WMEDIA_BENCH_TEMPORAL_SEED=1` option against the unchanged Live control
on the same locked works. This exploratory comparison uses production
motion search, ABR with a one-second VBV, 10-picture lookahead and
`aq-tree-b-rdo-angles`. All other tuning overrides are unset. Neither
the 24-visit budget nor the L fit is present in these encodes.

| Work | Actual kbps C → T | Δ PSNR (dB) | Δ SSIM | Δ VMAF | Wall fps C → T |
|---|---:|---:|---:|---:|---:|
| EXVS | 6708.8 → 6688.5 | +0.1917 | +0.003386 | +0.862 | 127.1 → 127.3 |
| Ananta | 8153.1 → 8143.7 | -0.0262 | -0.000192 | -0.072 | 125.1 → 124.3 |
| Ohka Art | 2951.5 → 2950.3 | -0.0011 | -0.000002 | +0.002 | 213.8 → 207.2 |
| Shaka Driving | 7872.6 → 7858.2 | -0.0173 | -0.000073 | -0.023 | 111.3 → 115.0 |

Only EXVS improved all three metrics. Shaka Driving improved integer
hit rate while all three full-encode metrics slipped slightly. Actual
rates differ. A single 8 Mbps target cannot establish BD-rate, a speed
advantage or conformance to the full product protocol. Keep temporal
seeding optional. A broader test would need matched curves and more
examples of motion that the default hints miss.

The [32 runs](live.csv) comprise eight verified encodes and 24 timing
runs, ordered CT, TC, CT for each work. Quality runs compare every
reconstructed byte against FFmpeg, then measure PSNR, SSIM and VMAF.
All eight quality stream hashes match their three timing repeats.
The four control hashes match GTE-1. The driver checks packet sizes,
VBV credit and queue depth. The [summary](live_scores.csv) uses separate
timing medians. Wall fps includes process overhead.

## Fixed-budget method

The [protocol](../../../../wmedia_h264_enc/RESEARCH.md#gte-4-motion-seeds-in-live)
was committed at `f56a0a2` before measuring the new candidates. The
panel builder (`crates/wmedia_h264_enc/src/gte/seeds.rs`) reuses
the 32 P anchors and 512 coordinates from [GTE-1](../live/manifest.csv).
From each anchor's remaining complete 16×16 blocks take the midpoints of
128 equal raster bins before inspecting search results. The 4608 positions
include 1386 early skips. They have empty search fields and are excluded
from all five arms. Of the other 3222, 2520 meet the difficult-block gate.

Reproduce the four locked 1080p Live controls at the 8 Mbps point on
Apple M1 with Rust 1.98.1, native release, Rayon, four workers and four
slices. Require the original schedule, manifest, streams and display-order
reconstructions, with an independent FFmpeg 7.1.1 decode. Replay each
prefix from IDR to the P decision in decode order. Verify every packet
and reconstructed byte. At Shaka Driving PTS 340 the previous anchor is
338. Trace through both preview fields, including the one for 339.

The test-only integer search (`crates/wmedia_h264_enc/src/picture/motion/seeds.rs`)
observes the state after early skip and before the normal P search.
Keep the reconstructed reference with its coded padding and slice
margins, causal motion predictors, strip hints and post-AQ QP. Minimize
full 16×16 luma SAD plus the encoder's predictor-relative vector price.
All arms and the exhaustive comparison use the same cost. Limit legal
positions to ±48 pixels on each axis and require a full coded block.
Score ties count as hits even when vectors differ.

- C tries the predictor, zero, the colocated reference vector above
  48 times the vector price, and the strip hint. Above 64 times the
  price, offer the experimental seed and then the usual neighbor seeds.
  C itself has no experimental seed.
- T traces positive-weight preview links back to the previous reference,
  rounding only for field lookup. One preview pixel spans four luma pixels.
  G takes component-wise upper medians over all valid paths.
- M and L exclude the center and require eight valid neighbors in a 5×5
  neighborhood. M takes component-wise upper medians. L fits a translation
  plus spatial variation of rank at most one. Center positions and vectors,
  fit the two slopes by least squares, project the fitted variation onto
  its leading output axis and predict the center. Reject singular geometry
  or a vector RMS error above four pixels. Round predictions to integer
  pixels. Missing, repeated and illegal seeds consume no search slots.
- Use diamond steps of 4, 2 and 1 pixels, at most four iterations per
  step, breaking on no movement. Fill unused slots in raster order on
  expanding square rings around the last winner. Stop at exactly 24
  distinct legal evaluations. Keep the first winner on ties. These rules
  equalize pixel comparisons. They differ from production early termination,
  tile probes and fractional refinement.

[Observations](observations.csv) record generated vectors in pixels.
`offered` means the experimental proposal consumed a slot after the gate,
bounds and duplicate checks. The [window scores](windows.csv) average
within searched blocks. The [clip scores](scores.csv) weight anchors equally,
and the [decision](decision.csv) weights works equally. Counts are summed.
The oracle is the minimum over 29135286 legal integer positions across
the panel. Each arm evaluated 77328 positions.

## Measurement overhead

Median [per-anchor times](timings.csv) for the preview field and global
median were 52.75 and 30.04 µs. Across the 144 sampled locations per
anchor, gathering neighborhoods took 9.37 µs, local medians 13.92 µs
and low-rank fits 16.92 µs (medians of the respective totals).
These timings include proposals for early skips. Peak vector and
neighborhood buffer capacity was 164224 bytes, excluding the sample
records, allocator overhead and encoder. Per-block search and exhaustive
times are elapsed intervals inside concurrent slice workers.

The [four harness runs](runs.csv) took 24.659 s wall and 54.277 s CPU
with peak reported RSS up to 100.500 MiB. They include the controls,
966 replayed prefix pictures, exhaustive search and file I/O. External
decoding of controls and Python scoring are separate. Harness timing
does not estimate the cost of enabling a feature in production.

## Reproduction

Use the implementation at `eab5906`. Two independent panel collections
matched on all non-timing observations, window scores and decisions.
The archived timing data come from the first collection. From the
repository root, audit the CSVs without preparing media or encoding.

```sh
T=crates/wmedia_bench/tools
uv run --no-sync python "$T/seeds.py"
uv run --no-sync python "$T/seed_live.py"
```

To repeat on the four prepared development clips, use cached dependencies
and FFmpeg with libvmaf. Leave all `WMEDIA_BENCH_*` variables unset.
Use a fresh destination and run the two measurements sequentially.
Intermediate media remain under `target` or in temporary directories.
Validation and test remain sealed.

```sh
T=crates/wmedia_bench/tools
D=target/gte4-reproduction
cargo build --locked --offline --release --features rayon -p wmedia_bench --bin wmedia_bench
uv run --no-sync python "$T/seeds.py" --collect "$D"
uv run --no-sync python "$T/seed_live.py" --collect "$D/live.csv"
```

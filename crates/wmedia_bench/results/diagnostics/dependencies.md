# Which parts of temporal analysis save bits?

[Recording controls](tool-sensitivity.md) · [Search baseline](search.md) · [Earlier I/P results](../tree_review.md) · [Logarithmic allocation](allocation.md) · [Measurement protocol](../tracks_protocol.md)

The largest single switch in the x264 CLI screen was MB-tree. Removing temporal QP adjustments from our Recording build also hurt SSIM on all ten clips, by a much smaller amount. The tree supplies motion information as well. For example, Dream lost only 0.15% from removing the QP map and 8.37% from removing the whole path.

## Controlled Recording comparisons

Use the same ten [development windows](tool-sensitivity.md#method), 120 frames each, native geometry of each locked input, GOP limit 60, four workers and CRF 22, 27, 32 and 37. Start from `47cb0b4` with `mac-dev2`, `SEARCH=4,16,180`, `INTER8_RATE=16` and `INTER4_TRELLIS=1`. Remove one function at a time. Compare the changed encoder **directly with its own enabled build** using `track_bd --full-precision` and measured stream rates. Each cell shows the median BD-rate and the number of clips that needed more bits at equal quality. Identical streams count as ties.

| Removed function | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| wmedia temporal QP map | +1.12% (9) | +1.14% (10) | +0.36% (7) |
| wmedia P search seed | +1.09% (8) | +1.02% (8) | +0.71% (7) |
| wmedia B motion limit | 0.00% (3) | 0.00% (3) | 0.00% (4) |
| wmedia entire tree path | +3.36% (10) | +3.65% (10) | +3.66% (10) |
| [x264 CLI `--no-mbtree`](tool-sensitivity.md) | +12.91% (10) | +12.83% (10) | +10.64% (9) |

The last row compares x264 medium with itself. Its rate control, picture types and other decisions may change together. The difference between the last two rows cannot predict the gain available to wmedia.

| Clip | QP map | P seed | B limit | Entire path | x264 switch |
|---|---:|---:|---:|---:|---:|
| Ananta | +4.04 | +0.05 | 0 | +4.04 | +13.73 |
| Camera 1080 | +0.06 | +0.23 | +0.80 | +1.44 | +6.92 |
| CDEF Dance | +7.48 | −0.11 | 0 | +7.38 | +20.43 |
| Dream 590 | +0.15 | +4.90 | +5.90 | +8.37 | +6.61 |
| EXVS | +0.72 | +3.95 | 0 | +4.65 | +8.31 |
| Game 1080 | +0.17 | +10.21 | −8.06 | +0.81 | +16.43 |
| Ikiru | +2.07 | −0.15 | 0 | +2.14 | +19.67 |
| Manifold Garden | +0.46 | +1.08 | 0 | +1.68 | +13.24 |
| Screen 720 | +1.57 | +0.97 | 0 | +3.25 | +12.42 |
| Zero AD | +7.93 | +1.18 | +4.38 | +13.69 | +5.60 |

Entries are SSIM BD-rate percentages. On Game 1080 the search seed and the motion limit pulled in opposite directions. Disabling the B limit gave identical streams on all four points of six clips and changed every point on the other four. Combining switch medians would hide both effects.

* For the QP-only diagnostic, replace the final assignment to `*qp` in [`Tree::plan`](../../../wmedia_h264_enc/src/lookahead/tree.rs) with zero in a scratch build. Keep the full-sized zero maps, cache, spatial AQ, temporal seeds and scheduling. The optional extra B credit is already off.
* For the other single removals omit `WMEDIA_BENCH_TEMPORAL_SEED` or `WMEDIA_BENCH_B_PAN` respectively. For the full removal use `aq-b-rdo-angles` and omit both switches and `WMEDIA_BENCH_OVERLAP`. Spatial AQ, reordering, RDO and directional intra stay enabled.
* All 160 variant points used the quality verifier or reused an exact SHA-256 match on the same input. All 120 metric curves were evaluable. The ten windows were used for development. There are no validation, final or speed results in this comparison.

## From future dependencies to a QP map

The step model in that build assigns one unit of 256 per block. A link returns up to 224 of those units to its predecessor, together with the same fraction of incoming credit. On a uniform stationary chain without other contributors, the unrounded recurrence converges to 1,792. A P block that also copies its predecessor perfectly keeps only one eighth of that score, about 224. The first protection threshold is 352. Additional contributors and new detail can push a block over the threshold. An independent IDR usually keeps its entire score.

Instrument the map at planning time and count it once on successful output. Include reference P pictures encoded ahead of a B picture. Exclude disposable pictures and report map coverage separately. Use Recording CRF 27 and Live 4 Mbps, the tighter search on both and the two trellises only on Recording. All 20 instrumented streams matched the corresponding uninstrumented SHA-256 digests.

| Mode | Reference P pictures with a map | Blocks in those maps | Raw score ≥352 | Proposed decrease ≥1 | Proposed decrease ≥2 | Mean decrease |
|---|---:|---:|---:|---:|---:|---:|
| Recording | 765/787 | 5,385,840 | 44.22% | 2.55% | 0.32% | 0.029 |
| Live | 781/803 | 5,506,000 | 44.74% | 1.82% | 0.14% | 0.020 |

These percentages pool blocks. Among 1,150,390 Recording P blocks with both sufficient raw credit and a perfect collocated predecessor, 919 still received protection. The mean decrease on IDR maps was 0.952 QP in Recording and 0.810 in Live. A proposal can be clipped by spatial AQ or suppressed during coding. A skipped block can inherit its neighbour's signalled QP.

## What the decoder saw

Replay the four Recording configurations at CRF 27 on the ten windows. Use wmedia with and without temporal QP allocation, and x264 with and without MB-tree. Check all 40 hashes against their quality runs before reading the 4,800 decoded pictures. FFmpeg 7.1.1 with `-threads 1 -debug qp` reports a luma QP grid in display order. Check each row and column count against the coded macroblock dimensions. Pair the same display positions within each encoder where **both** pictures are reference P pictures, using the NAL reference flag to exclude disposable P pictures.

| Enabled vs disabled | Paired P pictures | Any QP change | Absolute change ≥2 | Between pictures | Within a picture |
|---|---:|---:|---:|---:|---:|
| wmedia QP map | 787 | 28.24% | 9.61% | 0.13 | 0.85 |
| x264 CLI switch | 362 | 90.57% | 73.13% | 1.92 | 3.38 |

Take the median over clips for each statistic except the total pair count. For the last two columns form the signed QP difference at each macroblock. Report the population standard deviation of picture means and the RMS difference after subtracting each picture's mean. The latter removes any uniform shift in picture QP. Changing a QP grid can also change skip patterns and subsequent predictions. The table measures the extent of redistribution, without treating every changed block as a quality gain.

Within the enabled builds the mean QP of disposable pictures exceeded that of reference P pictures by a median of 9.42 steps in wmedia (nine clips with both roles) and 5.07 steps in x264 (ten clips). These different picture structures motivate testing the existing frame offsets together with any new allocation rule.

The [original macroblock-tree paper](https://www.pdf-archive.com/2014/07/08/mbtree-paper/mbtree-paper.pdf#page=4) describes propagation of predicted coding costs and a logarithmic quantizer adjustment. [Han et al.](https://arxiv.org/abs/2108.11586) discuss the effects of reconstruction and quantization on dependency estimates. Both provide useful models to test. x264 and FFmpeg were used exclusively as external programs.

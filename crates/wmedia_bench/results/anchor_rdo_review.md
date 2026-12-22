# P-picture AQ and transform selection on Apple M1

Build `3e12c65` uses the [buffered RDO configuration](rdo_review.md) and the [same acceptance protocol](tracks_protocol.md). All 48 [candidate streams](anchor_rdo_quality.csv) matched independent FFmpeg decoding byte for byte in presentation order. The 48 original x264 rows are unchanged. The [timing screen](anchor_rdo_screen.csv) contains three paired runs at each midpoint. The [summary](anchor_rdo_summary.csv) checks the timed bitstreams against the quality hashes and includes CPU, memory and latency. These are resampled inputs and short runs on one Mac.

With RDO and AQ enabled, a P block keeps its last signalled QP if the target differs by one. Larger changes take effect immediately. Skips do not advance the signalled QP. The final VBV retry still uses QP 51. RDO also checks residual correlation for simple and partitioned inter predictions when choosing a transform automatically. A P partition covers complete 8×8 quadrants. Neither change applies to B pictures or ZeroLatency.

## Results

Relative to [coded Direct](rdo_summary.csv), 23 of the 24 camera and game measurements improved. Live game720 SSIM went from +17.25% to +17.67%. One of the 12 desktop measurements improved and 11 regressed. Recording screen720 VMAF went from +20.96% to +23.58%. All 36 comparisons improved over the [temporal AQ baseline](tree_summary.csv).

Quality requires all three BD-rate percentages ≤+10% per curve. 2 of 12 curves passed. At the measured midpoints 7 of 12 met both 60 fps and 95% of the corresponding reference speed. A midpoint cannot qualify a full ladder. Neither buffered mode passes.

| Mode | Clip | PSNR | SSIM | VMAF | fps | x264 fps | Ratio |
|---|---|---:|---:|---:|---:|---:|---:|
| Live | camera1080 | +10.78% | +34.38% | -4.45% | 84.5 | 88.4 | 95.6% |
| Live | camera720 | +15.39% | +36.76% | +4.68% | 169.6 | 223.0 | 76.0% |
| Live | game1080 | +15.00% | +25.55% | +4.18% | 101.8 | 113.1 | 90.0% |
| Live | game720 | +13.90% | +17.67% | +15.01% | 218.8 | 268.4 | 81.5% |
| Live | screen1080 | -48.24% | -40.21% | -44.68% | 264.6 | 282.1 | 93.8% |
| Live | screen720 | -48.51% | -40.99% | -44.53% | 545.9 | 636.3 | 85.8% |
| Recording | camera1080 | +27.66% | +41.73% | +3.58% | 75.3 | 50.1 | 150.3% |
| Recording | camera720 | +29.51% | +35.86% | +13.52% | 148.1 | 113.4 | 130.6% |
| Recording | game1080 | +52.06% | +69.22% | +38.56% | 93.4 | 75.7 | 123.4% |
| Recording | game720 | +51.90% | +64.06% | +49.83% | 195.0 | 166.2 | 117.3% |
| Recording | screen1080 | +4.17% | +15.59% | +14.38% | 283.2 | 182.3 | 155.4% |
| Recording | screen720 | +7.66% | +18.16% | +23.57% | 658.8 | 411.0 | 160.3% |

## Selection on 720p motion clips

The [trial results](anchor_rdo_trials.csv) use the same controls on camera and game. The exploratory encodes overlap other quality runs, so their timings are excluded. All 16 candidate hashes in p4 were reproduced in the separate quality run.

| Trial | Change |
|---|---|
| direct | Previous RDO build |
| p1 | Also check correlation for simple and partitioned P predictions |
| p2 | Prefer 8×8 for all automatic P transform decisions |
| p3 | p1 plus 8×8 residual rejection using estimated coefficient bits and squared error reduction |
| p4 | p1 plus one-step QP tolerance |
| p5 | p1 with spatial AQ disabled on P pictures, retaining temporal AQ |
| p6 | p1 plus two-step QP tolerance |
| p7 | p4 plus diagonal half- and quarter-sample motion candidates |
| p8 | One-step QP tolerance alone |

Additional subpixel candidates helped camera, but p7 raised all three Recording game differences relative to p4. Removing spatial AQ also helped camera PSNR while worsening game SSIM. These trials inform selection on this corpus. They do not establish the optimum for unseen inputs.

Use the [reproduction commands](rdo_review.md#reproduction) at the revision above. Keep the x264 reference rows fixed and run quality, packet accounting and paired timing separately.

## Reference dependencies

A second encoding run verified all 48 wmedia hashes and the [packet counts](anchor_rdo_cost.csv). Using the [same diagnostic](rdo_review.md#attribution), we assigned zero cost to B pictures, IDRs and then both, keeping the actual decoded scores and P-picture bytes fixed. In the [last scenario](anchor_rdo_budget.csv) the Live camera SSIM gaps were still +26.89% at 720p and +27.03% at 1080p. Recording game remained at +17.31% and +25.68% respectively. This rules out closing those gaps through direct savings on B pictures and IDRs alone. Different anchors can change both quality and residual size.

We also tested a lookahead prototype on Recording CRF at 720p. It projected one disposable B picture between moving anchors when both preview distances exceeded one and the pair did not cross a cut. For predicted pairs it searched the older anchor directly, and estimated B dependencies toward both anchors. For weights a and b, each anchor received its squared weight divided by their sum, or zero if both weights were zero. Unavailable history at the front of a batch fell back to the adjacent link. The stronger variant halved the inherited weight discount and the QP thresholds. The [prototype sweeps](anchor_rdo_tree_trials.csv) retain the original scores and hashes. The extra searches and fields were discarded after mixed quality results.

| Variant | Camera PSNR | Camera SSIM | Camera VMAF | Game PSNR | Game SSIM | Game VMAF |
|---|---:|---:|---:|---:|---:|---:|
| p4 | +29.51 | +35.86 | +13.52 | +51.90 | +64.06 | +49.83 |
| Projected pairs | +29.28 | +35.84 | +13.27 | +51.96 | +64.26 | +49.16 |
| Stronger | +29.47 | +36.47 | +11.76 | +51.89 | +63.30 | +49.87 |

## Recording game reference controls

Each row uses the unchanged x264 medium CRF reference at its own resolution. The [four-point sweeps](anchor_rdo_gop.csv) group each diagnostic under a distinct variant. The x264 rows specify `--ref R --bframes B --b-pyramid none` after the medium preset. The wmedia rows use `aq-tree-b-rdo-angles` with the B limit varied between one and three. All B limits are maxima. Neither encoder is forced into a particular cadence. Only quality is compared.

| Variant | 720 PSNR | 720 SSIM | 720 VMAF | 1080 PSNR | 1080 SSIM | 1080 VMAF |
|---|---:|---:|---:|---:|---:|---:|
| x264-r1-b1 | +11.86% | +13.43% | +7.01% | +10.35% | +11.24% | +8.25% |
| x264-r1-b3 | +9.11% | +8.56% | +6.89% | +7.79% | +7.63% | +4.96% |
| x264-r3-b1 | +5.57% | +7.12% | +2.72% | +4.20% | +5.13% | +3.68% |
| x264-r3-b3 | +3.67% | +3.18% | +2.82% | +2.07% | +1.84% | +1.08% |
| wmedia-b1 | +51.90% | +64.06% | +49.83% | +52.06% | +69.22% | +38.56% |
| wmedia-b2 | +58.45% | +66.24% | +55.73% | +70.11% | +82.51% | +59.52% |
| wmedia-b3 | +74.56% | +78.17% | +73.58% | +81.64% | +91.41% | +72.42% |

With the B limit held at one, increasing x264's reference setting from one to three reduced the SSIM gap by 6.31 percentage points at 720p and 6.11 at 1080p. Three non-reference B pictures with a single reference also helped x264. In wmedia, moving the anchor further away increased all three gaps on both clips. These are implementation-specific results. They do not establish a minimum number of references, or that matching x264's reference count would suffice.

The next architectural change should let a P block choose among reconstructed anchors and charge for the selected reference in its mode decision. The lookahead needs to price the cost of a longer prediction interval against the savings on intermediate pictures. Preserve the existing timestamp contract while testing short-term P references. Test reference B pictures and deeper reordering separately.

To recompute the table, extract the reference and one variant, dropping the first column. Repeat for each variant.

```sh
F=crates/wmedia_bench/results/anchor_rdo_gop.csv
awk -F, 'NR==1 || $1=="reference" || $1=="x264-r3-b1"' "$F" | cut -d, -f2- > pair.csv
target/release/examples/track_bd pair.csv
```

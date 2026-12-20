# mac-dev3 development quality checkpoint

[Preset](../../presets/mac-dev3.json) · [Per-clip results](dev3-quality.csv) · [mac-dev2](dev2.md) · [Protocol](../tracks_protocol.md) · [Later comparison with automatic threading and timing](machine.md)

At `c9e75f2`, Live passes the quality gate on 22 of 31 main windows and Recording on 10 of 31. ZeroLatency retains the mac-dev2 options. This checkpoint covers development quality only. There is no mac-dev3 speed or joint pass claim. The validation, final and separate animation/screen audit sets stayed closed.

## Main and motion results

Each cell gives median BD-rate against the fixed x264 controls, veryfast for Live and medium for Recording. A quality pass requires three valid rates at most +10% each, before rounding. A change against the previous preset uses a separate integration over those two builds' shared quality range.

| Inputs | Preset | PSNR | SSIM dB | VMAF | Quality passes |
|---|---|---:|---:|---:|---:|
| Main, Live | mac-dev2 | −6.08% | +2.33% | −13.15% | 20/31 |
| Main, Live | mac-dev3 | −10.13% | −7.59% | −14.83% | 22/31 |
| Main, Recording | mac-dev2 | +12.12% | +26.80% | +15.06% | 2/31 |
| Main, Recording | mac-dev3 | +6.57% | +14.39% | +8.63% | 10/31 |
| Motion, Live | mac-dev2 | +28.20% | +24.06% | +20.95% | 1/4 |
| Motion, Live | mac-dev3 | +17.22% | +12.63% | +8.82% | 1/4 |
| Motion, Recording | mac-dev2 | +25.34% | +21.10% | +34.12% | 0/4 |
| Motion, Recording | mac-dev3 | +21.48% | +13.28% | +27.38% | 0/4 |

In direct comparison with mac-dev2, Recording saved 7.04%, 10.66% and 9.56% at equal PSNR, SSIM and VMAF respectively. All three improved on all 31 windows. Giving each of the 26 works one vote also showed improvements on all 26 at common measured bitrates. Live saved 7.55%, 11.53% and 5.71%, improving 27, 29 and 25 windows respectively. No main window lost a quality pass. The SSIM limit accounts for all nine Live misses and 20 of the 21 Recording misses.

## What changed

The buffered presets combine the [P search changes](search.md), [logarithmic allocation](allocation.md) and extra source motion paths. Live also uses the IDR budget. Recording uses the [flat and smoothed map](recording-tree.md), a disposable B offset of +6 and the [P inter trellis](trellis.md). Library defaults retain the threshold model.

* `TEMPORAL_SEED=3` extends the colocated path with the right and lower source neighbours when the P search still has a high cost. It reads the existing fields across slice boundaries. Missing links terminate a path. Set it to `1` for the colocated path alone.
* In logarithmic Recording CRF, blend the saved intra cost with a quantization-dependent estimate of how much reference error remains uncorrected. For sixteen preview samples let `d` be residual SAD without the motion charge and `n` the squared inverse DC scale divided by 16, rounded. Average the old nonzero weight with `round(240 × n / (n + d²))`, rounding the mean upward. Keep unsupported links at zero and the previous separate flat-block rule. This is a heuristic motivated by [Han et al.](https://arxiv.org/abs/2108.11586). It uses no reconstructed lookahead pictures.
* `INTER8_RATE=16,local` reduces the trellis bit price for low-variance 8×8 source regions. Both transform sizes share a scale of `min(8, floor(log2(variance + 32))) / 8`. Removing `,local` preserves the other tools. The local change alone gave +0.02%, −0.28% and −0.21% direct median BD-rate on the main set. It helped SSIM on 23/31 windows and left the gate count at 10/31.

Against the immediately preceding smoothed Recording build, the three changes together saved 0.13%, 1.09% and 0.31% directly. SSIM improved on 31/31 and Requiem newly passed. Camera 1080 cost 1.70% more at equal PSNR and 1.53% more at equal VMAF. For Live, the added paths alone saved 0.20%, 0.20% and 0.17%. These are development observations from multiple trials.

## How much does the tree contribute?

Use the [ten diagnostic windows](tool-sensitivity.md) and the [smoothed Recording checkpoint](recording-tree.md), before mac-dev3. Compare normal and tree-disabled versions of both encoders with [`--tool-effect`](../../README.md#cost-of-disabling-mb-tree-in-x264). Use `--no-mbtree` for x264. For wmedia use `aq-b-rdo-angles` without `TREE_ALLOCATION`, `TEMPORAL_SEED`, `B_PAN` or `OVERLAP`, preserving the other settings. This removes motion and scheduling information along with the temporal QP map.

| Metric | Median share of original x264 span | x264 rate cost | wmedia rate cost | wmedia vs x264, both enabled | Both disabled |
|---|---:|---:|---:|---:|---:|
| PSNR | 55.41% | +14.12% | +8.30% | +12.56% | +4.33% |
| SSIM dB | 61.19% | +12.34% | +7.87% | +27.87% | +25.88% |
| VMAF | 40.56% | +11.27% | +7.13% | +16.23% | +8.75% |

Using each encoder's own overlap instead, full removal cost wmedia 7.59% at equal SSIM. Zeroing the temporal QP map and picture adjustment while retaining the motion and scheduling paths cost 5.25% on those same ten windows. These effects interact.

The four curves share one quality interval per window and metric. The [two-curve x264 result](tool-sensitivity.md) of +12.83% for SSIM uses a wider interval. Both encoders benefited on all ten SSIM curves. x264 benefited more on seven. Large gaps remain with both trees disabled. Medians cannot be subtracted to attribute the gap. The additional full-corpus ablation and repeated Live controls were interrupted at the pause and are excluded.

## Verification and reproduction

Use the [mac-dev2 quality procedure](dev2.md#reproduction) with `--preset mac-dev3` and the same reference observations. The main comparison includes four points per window and one extra Live point at 500 kbps for Mini Metro. The motion inputs keep their native 25 or 50 fps. The per-clip table includes 141 Live and 140 Recording operating points across 49,080 pictures. Each point used independent decoding and reconstruction checks or an exact same-input stream hash match to an already checked point. Threaded Live controls can vary across runs.

Quality sweeps used the precursor builds of each configuration. The integrated release executable reproduced all 14 sampled stream hashes across 1,680 pictures, including both transform pricing options and the motion inputs. A separate test of direct I420 plane reads reproduced all 421 hashes across 73,560 pictures from the preceding three-mode configurations. That test covers the benchmark reader. No speed improvement is assumed.

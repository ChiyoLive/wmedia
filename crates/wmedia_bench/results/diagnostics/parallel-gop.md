# Frame scheduling and adaptive GOP experiments on Apple M1

[Protocol](../tracks_protocol.md) · [Measured curves](parallel-gop.csv) · [Previous GOP baseline](gop.md) · [Encoder options](../../../wmedia_h264_enc/README.md)

**Keep frame dependencies and four slice bands together. Keep up to three B pictures and shorten the interval when the motion estimate breaks down.** The encoder exposes these options. The CLI and the published benchmark presets still use [mac-dev3](../../presets/mac-dev3.json). There is no new acceptance result or frozen preset.

These are development experiments. They use regression and development windows, including several windows from the same work. The four additional camera sources, validation, audit and final test sets stayed closed. The selected stress windows overrepresent known failures.

## How much parallelism helped

The scheduler can begin a dependent band when the reference rows it can read are ready. It assembles the pictures and commits VBV charges in decode order. A failed reference trial invalidates the affected speculative work. Frame depth limits outstanding work inside the existing 10-frame Live or 40-frame Recording lookahead.

The early scheduler comparison used the same B-picture policy with a four-slice baseline encoding one picture at a time. Each cell is the median throughput change across seven clip and operating point pairs, using the mean of two runs in opposite orders at each point. The clips were Ananta, CDEF Dance, Crowd Run, Ducks, Game 1080, Screen 720 and Shields. The comparison measures wmedia against itself. Live rate decisions can change with scheduling.

| Mode | Workers | Frame depth | One slice | Two slices | Four slices |
|---|---:|---:|---:|---:|---:|
| Live | 4 | 5 | −39.36% | −5.76% | +14.41% |
| Live | 8 | 5 | −34.01% | +3.52% | +27.17% |
| Recording | 4 | 12 | −33.44% | +5.75% | +8.84% |
| Recording | 8 | 12 | −31.00% | +11.15% | +31.93% |

A single slice left too little independent work along the reference chain. Four bands also cost memory. Peak process RSS in the eight-worker sample rose from 63 to 88 MiB for Live and from 155 to 204 MiB for Recording. The later change to release ready bands individually (`10fed02`) preserved all 30 measured stream hashes. Its median gains over the preceding frame scheduler were 3.75% and 2.80% for Live, 4.96% and 3.63% for Recording, at four and eight workers respectively. These experiments used different builds and samples. Do not add the percentages.

## Quality against the product controls

The control is native arm64 x264 r3222 with automatic threads, veryfast for Live and medium for Recording. The ladders, two- and four-second GOP caps and archived reference measurements match the [baseline](gop.csv). Each row below uses eight workers and four bands. The CSV reports the four-point BD-rates on each window against x264 and separately against mac-dev3 with eight workers and eight slices. The latter comparison includes the change in slice count. Lower is better. Quality requires all three unrounded values against x264 to be at most +10% on that window.

| Checkpoint | Quality | Median PSNR | Median SSIM | Median VMAF | Median vs mac-dev3, same metric order |
|---|---:|---:|---:|---:|---|
| Live before pan search | 10/13 | −7.74% | +2.77% | −9.88% | −6.61%, −9.54%, −8.43% |
| Recording before midpoint fallback | 7/13 | +3.64% | +4.28% | +0.20% | −12.54%, −18.79%, −12.05% |

Live missed SSIM on Ikiru and both Shaka windows. Recording also missed on Dream 590, Crowd Run and Ducks. The medians hide large deviations, especially on fast changes and textured motion. These checkpoints combine search, quantization, temporal allocation, scheduling and GOP changes. They cannot isolate the gain from any one of them.

An earlier one-slice experiment compared three and seven B pictures on seven windows. Each version cleared one window. Seven B pictures improved median VMAF BD-rate from +13.20% to +10.88%, while PSNR worsened from +11.38% to +12.55% and SSIM from +21.31% to +22.82%. We kept the smaller reference hierarchy.

## Follow-up decisions

* **Live pan motion** (`3b80d5e`). Reuse a time-scaled motion estimate when spatial and temporal predictions agree with a coherent pan. Four windows were rechecked at all 16 points and all four cleared the quality limits. On Shields at 8 Mbps, throughput rose 21.5% with four workers and 16.8% with eight in alternating runs against the preceding encoder. The benefit did not generalize to every clip. Measure remaining speed margins against the control before release.
* **Recording midpoint fallback** (`bedb409`). With adaptive B groups, temporal AQ and Recording CRF RDO, loss of support on fast tracks moves the P picture from display step four to step two. The single B is disposable. Live retains the two-B fallback. A two-B tail before an IDR or drain still uses a reference B. Across four CRF 32 probes the median throughput cost was 1.73% at four workers and 6.55% at eight. The eight-worker Apex probe lost 15.4%. These are development timing samples.
* **ZeroLatency** retained the OpenH264 control. The separate candidate cleared quality on 31 main, four motion and seven extended windows at both 4×4 and 8×8. Five decisions per schedule used [measured point coverage](pointwise.md). The 169 operating points per schedule include the paired extension. This result covers quality only.

### Recording follow-up on five complete windows

All 20 streams decoded successfully and matched the experimental build byte for byte. These are paired snapshots of the same five windows. Each cell shows the previous and new BD-rate against x264 medium. Two windows met all three quality limits in both runs.

| Window | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| Shaka Apex | +16.81% → +14.23% | +28.54% → +24.49% | +8.92% → +7.03% |
| Shaka Driving | +16.04% → +13.37% | +21.99% → +18.57% | +8.10% → +5.85% |
| Dream 590 | +10.97% → +9.63% | +18.35% → +17.05% | +9.50% → +8.02% |
| Camera 1080 | −2.91% → −2.68% | −0.03% → +0.28% | −10.50% → −10.46% |
| Game 1080 | −1.13% → −1.28% | +1.52% → +1.22% | −4.54% → −4.54% |

The midpoint fallback improved all three metrics on the most difficult three clips. Camera 1080 gave up 0.32 percentage points of SSIM efficiency. Recording still needs better compression on high motion, especially at equal SSIM.

## Rate control experiments that stayed out of the preset

The Live controller can increase QP several times inside a single prediction group when the first expensive reference picture consumes a large fraction of the available credit. On Pac-Man 256 at a 2 Mbps target, pooling feedback from a P and its dependent B pictures reduced actual rate from 2.462 to 2.094 Mbps and raised PSNR from 29.72 to 35.19 dB. Every packet still had to fit the VBV separately.

A wider four-point screen measured PSNR and SSIM on 14 windows. The group policy moved Pac-Man 256 from +18.0% to +7.2% SSIM BD-rate against veryfast, but changed Shields from −17.5% to −13.3% and Crowd Run from +3.0% to +6.9%. The median SSIM change across the 14 was **+0.7 percentage points**. A separate soft QP ceiling with Qstep feedback (`ABR=43,60,6,60,qstep`) cleared both metrics on 11/14, including Zero AD and Pac-Man. It still missed SSIM on both Shaka windows and Ikiru. These screens used encoder reconstruction and omitted VMAF. Neither policy has a full speed or delay check.

Other discarded trials included spending more bits on every B picture, using a temporal prefilter and adding affine motion seeds. The isolated wins did not justify the regressions or extra work. A scene-change trial on Dream 590 favored interrupting the B group without forcing another IDR at CRF 32. That remains a single-point observation.

## Settings for the last encoder checkpoints

Start from the mac-dev3 options. For buffered modes, set the benchmark tools to `aq-tree-b3-rdo-angles`. Keys below omit the `WMEDIA_BENCH_` prefix. Remove the indicated options from the inherited configuration. The reference bitstreams and mac-dev3 curves are fixed across each comparison.

| Scope | Overrides | Remove |
|---|---|---|
| Both buffered modes | `SLICES=4`, `B_FULL_SPAN=1`, `SPARSE_HINTS=1`, `INTRA_TRELLIS=1`, `MERGE_SKIPPED_SLICES=1`, `B_SPATIAL_PROBE=100`, `B_PAN=6,24,12,48`, `B_PYRAMID=2,adaptive`, `B_SPARSE_GROUPS=1` | `B_TEMPORAL`, `OVERLAP`, `SATD_REFINEMENT` |
| Live | `FRAME_DEPTH=5`, `INTER_SEARCH=coupled`, `LIVE_RESIDUAL=1`, `B_QP=4,0`, `B_PAIR_QP=32,51`, `LIVE_IDR_BUDGET=measured`, `REPEAT_FEEDBACK=6,6,60,disposable` | `BALANCE_SLICES` |
| Recording | `FRAME_DEPTH=12`, `INTER_SEARCH=thorough`, `B_QP=6,0`, `TREE_ALLOCATION=visibility`, `B_TRELLIS=1` | `B_TEMPORAL_COVERAGE` |
| ZeroLatency, original tools and schedule | `SPARSE_HINTS=1`, `PARTITION_NEIGHBORS=1`, `SEARCH=4,12,80`, `PARTITION_PROBE=160,96,2`, `INTER_PRICES=12,8,16`, `MERGE_SKIPPED_SLICES=1` | `FAST_SEARCH_QP` |

The next decision requires a single frozen configuration with independent decoder checks, paired speed repeats, Live packet delay and the fresh development windows. Keep the final test sealed until Recording is ready.

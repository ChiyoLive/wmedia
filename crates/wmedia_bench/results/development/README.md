# Native development baseline on Apple M1

The frozen encoder at `7216b5f` uses four workers, four slices and `aq-tree-b-rdo-angles` without tuning overrides. The 21 development sources in the [lock](../../datasets/wmedia-bench.lock.csv) contribute 4,440 frames per sweep. Seventeen have 120 frames and four have 600. Fifteen run at 60 Hz, three at 30 Hz, two at 30000/1001 Hz and one at 25 Hz. The input hashes were verified before encoding. Validation and test inputs were excluded. ZeroLatency uses the [fixed 60 Hz comparison](../motion/README.md) separately.

## Quality

The [raw rows](quality.csv) contain 168 x264 runs and 165 successful wmedia runs. Every successful candidate matched independent FFmpeg decoding. The three missing Live runs exhausted VBV credit. EXVS failed at 2 Mbps and Zero AD failed at 2 and 4 Mbps. Both curves count as failures. Clock fields collected during reconstruction are excluded from throughput comparisons.

| Track | Reference | Complete curves | All three BD-rates ≤ +10% |
|---|---|---:|---:|
| Live | x264 veryfast | 19/21 | 7/21 |
| Recording | x264 medium | 21/21 | 1/21 |

The [per-input results](curves.csv) show the largest SSIM excess on Ananta in both modes (+103.263% Live, +113.412% Recording). Shaka Driving also exceeds +100% in Recording. Probably Stolen clears the three quality limits in both modes. This split measures progress during iteration. A pass requires the separate checks in the [protocol](../tracks_protocol.md).

## Throughput

The [paired measurements](paired.csv) contain three alternating pairs per operating point (reference first, candidate first, reference first). All 495 successful wmedia timing runs reproduced their verified quality hashes. The same three Live VBV failures recurred in every pair. Their [nine unpaired controls](unpaired.csv) remain separate and all three points count as failures. Measurements were paused between operating points for experiments in separate processes. Each set of three pairs ran uninterrupted by those experiments.

The [point report](summary.csv) uses process medians including startup and drain. The 60 fps floor applies even to lower-rate input. The relative gate compares against x264 veryfast for Live and medium for Recording. Each point must satisfy both gates. A source must pass at all four points and satisfy all three BD-rate limits.

| Track | ≥60 fps | ≥95% of reference | Both speed checks | Four speed passes | All speed and quality checks |
|---|---:|---:|---:|---:|---:|
| Live | 76/84 | 46/84 | 46/84 | 3/21 | 2/21 |
| Recording | 73/84 | 82/84 | 72/84 | 14/21 | 1/21 |

Kindred Zia and Ohka Art meet both sets of checks in Live. Probably Stolen does so in Recording. The slowest Live median is 46.917 fps on Ikiru at 16 Mbps. The lowest Live ratio is 50.272% on CDEF Dance at 16 Mbps. Ananta at CRF 22 has both Recording minima, 32.705 fps and 89.332% of the reference. These measurements cover the development split only. They leave the fixed comparison and held-out evaluation open.

To regenerate the point report after building the BD-rate helper, run the following command from the repository root.

```sh
B=crates/wmedia_bench
D=$B/results/development
uv run python "$B/tools/report.py" "$D/quality.csv" "$D/paired.csv"
```

## Reproduction

Build the encoder from the indicated revision and use the current driver. Set `E` to the absolute path of that binary and use the [corpus workflow](../../datasets/README.md) to populate the cache. Use the same `WMEDIA_CORPUS_DIR` for preparation and measurement. Run each command from the repository root.

```sh
B=crates/wmedia_bench
cargo build --offline --locked --release -p wmedia_bench --features rayon --example track_bd
uv run python "$B/tools/tracks.py" live quality --split dev --encoder "$E" --tools aq-tree-b-rdo-angles --keep-going > live.csv 2> live.log
uv run python "$B/tools/tracks.py" recording quality --split dev --encoder "$E" --tools aq-tree-b-rdo-angles --keep-going > recording.csv 2> recording.log
target/release/examples/track_bd live.csv recording.csv
```

For timing, substitute `confirm` for `quality` in the two track commands and use different output files. Keep all three pairs together for each point. Check missing candidates against the failure log before separating unpaired controls. The report rejects incomplete pairs.

The Live command is expected to exit nonzero on the baseline. Inspect every `FAILED_POINT` entry in the logs. The driver continues after an individual encode or decode error only when `--keep-going` is set. A bad input hash always stops the run. The original measurements used a local wrapper to continue after errors and reran the interrupted EXVS curve in full. Threaded x264 ABR output can vary across runs. Use the archived reference rows for comparisons against this baseline.

## Picture accounting

[Re-encoded picture counts and costs](pictures.csv) cover nine diagnostic Recording points at CRF 27. Each stream hash matched the archived encode. These examples include a 600-frame window, a 25 Hz input and a 30000/1001 Hz input. Slice QP is measured before macroblock AQ. A blank mean indicates that no picture of that type was emitted.

The scheduler chose one B picture on EXVS and three on Ananta, out of 120 each. In the pinned x264 logs the corresponding counts were 65 and 87. Freedoom reverses the pattern with 45 B pictures for wmedia and 20 for x264. These counts identify different scheduling decisions. They cannot predict the rate savings from reordering a particular group.

Use the [native picture-cost driver](../native_inputs.md#picture-costs-at-native-rates) with the same baseline encoder.

```sh
awk -F, 'NR==1 || ($1=="recording" && $3==27 && $2~/^(exvs|ananta|freedoom|pac-man-256|zero-ad|cdef-dance|ikiru|omuomu|shaka-driving)$/)' "$B/results/development/quality.csv" > q27.csv
uv run python "$B/tools/picture_cost.py" q27.csv --split dev --details --encoder "$E" --b-frames --rdo --angles --mb-tree > pictures.csv
```

## Non-reference P pictures for intermittent motion

Set `WMEDIA_BENCH_DISPOSABLE_REPEAT=4,9` on the Recording baseline. A mean preview change below one luma unit can occur during a slow pan. Before changing the reference schedule, require two more transitions from motion to near-stillness within the current control interval. The encoder still codes the picture, raises its slice QP by nine and leaves the previous anchor available for later prediction. The normal local residual and chroma checks still apply. This experiment uses the existing queue and is disabled by default.

All eight candidate streams in the [paired sweep](repeat.csv) matched independent decoding. The original x264 rows were reused.

| Input | PSNR BD-rate % | SSIM BD-rate % | VMAF BD-rate % |
|---|---:|---:|---:|
| EXVS | +56.429 → +44.412 | +79.621 → +65.426 | +48.791 → +38.905 |
| Pac-Man 256 | +28.102 → +22.369 | +69.837 → +59.767 | +24.610 → +19.702 |

Both curves still miss all three limits. These quality measurements do not establish throughput.

## Recording schedule with a lower motion floor

Use `dde0e75` with `aq-tree-b-rdo-angles` and one configuration across six 120-frame development clips. Allow a B picture when the mean preview change on each side reaches one luma unit. Limit reordering on long translations, seed motion from temporal analysis and enable B partitions. Keep the default B picture QP offsets. The repeat policy above remains active.

```sh
export WMEDIA_BENCH_DISPOSABLE_REPEAT=4,9 WMEDIA_BENCH_MOTION_FLOOR=0
export WMEDIA_BENCH_TEMPORAL_SEED=1 WMEDIA_BENCH_B_PARTITION=8
export WMEDIA_BENCH_OVERLAP=1 WMEDIA_BENCH_B_PAN=6
```

All 24 candidates in the [four-point sweep](reorder.csv) matched independent FFmpeg decoding. The x264 medium rows are identical to the frozen quality control. The table compares BD-rate percentages against x264 before and after the combined change. It cannot isolate the contribution of any single setting.

| Input | PSNR % | SSIM % | VMAF % |
|---|---:|---:|---:|
| ananta | +70.244 → +37.934 | +113.412 → +65.685 | +58.716 → +30.266 |
| cdef-dance | +35.628 → +31.172 | +59.319 → +47.934 | +44.996 → +38.895 |
| exvs | +56.429 → +44.103 | +79.621 → +64.624 | +48.791 → +38.516 |
| freedoom | +85.622 → +47.688 | +107.588 → +61.420 | +62.770 → +35.537 |
| ikiru | +42.657 → +38.350 | +80.080 → +71.435 | +35.637 → +32.133 |
| pac-man-256 | +28.102 → +28.561 | +69.837 → +71.751 | +24.610 → +25.919 |

All three metrics improved on five inputs. Pac-Man 256 regressed on all three, even against the unmodified baseline. None of these six curves meets the quality gate. The combined settings remain experimental.

## Net displacement between anchors

Change only `WMEDIA_BENCH_B_PAN` from `6` to `6,24` in the preceding Recording experiment. Follow each block from a proposed future anchor back to the previous anchor, rounding the accumulated motion for the next lookup. Shorten the group when more than 6% of all blocks travel over 24 luma pixels on either axis. A trajectory with a missing or unreliable link contributes no evidence. Opposing displacements can cancel.

All 16 candidate streams in the [paired sweep](anchor_path.csv) matched independent decoding. Each row below compares BD-rate percentages against the same x264 medium runs for the per-step and net displacement policies.

| Input | PSNR % | SSIM % | VMAF % |
|---|---:|---:|---:|
| ananta | +37.934 → +37.704 | +65.685 → +65.291 | +30.266 → +30.293 |
| exvs | +44.103 → +43.360 | +64.624 → +64.028 | +38.516 → +37.936 |
| freedoom | +47.688 → +49.868 | +61.420 → +63.349 | +35.537 → +37.400 |
| pac-man-256 | +28.561 → +22.684 | +71.751 → +60.086 | +25.919 → +20.404 |

The four Pac-Man streams match a separate run with the pan limit disabled. Freedoom retains most of the gain over the original baseline but loses ground against the per-step limit. Neither policy passes these quality checks.

## Live with temporal seeds and anchor paths

Build `1c4fca7`. Use the same Live settings as the [combined VBV experiment](../motion/README.md#live-packet-budgets) and add the following overrides.

```sh
export WMEDIA_BENCH_TEMPORAL_SEED=1 WMEDIA_BENCH_B_PAN=6,24 WMEDIA_BENCH_MOTION_FLOOR=0
```

The [quality sweep](live_path.csv) completed 28 points with independent pixel verification, including the three VBV failures on the original baseline. EXVS is close to the quality limit with +3.657% PSNR, +11.245% SSIM and +1.083% VMAF BD-rate. Zero AD still has a +55.401% SSIM gap. Ananta regresses from +103.263% to +109.654% on SSIM. No input in this seven-source diagnostic passes all three quality checks.

## Motion starting inside a Live GOP

Keep the preceding settings and enable `WMEDIA_BENCH_LIVE_MOTION_RUN=1`. If the next preview change exceeds the floor inside the same scene and control interval, reconsider the B-picture motion and QP thresholds even when the GOP began with a quiet pair. A B picture still needs motion on both sides, a valid anchor path and enough VBV credit. The decision is local to this group.

The [four-point curves](live_run.csv) reuse the same external reference streams. All 28 wmedia candidates matched independent FFmpeg decoding and the integrated encoder reproduced each stream hash. Percentages compare BD-rate against x264 veryfast before and after enabling the local decision.

| Input | PSNR % | SSIM % | VMAF % |
|---|---:|---:|---:|
| ananta | +74.212 → +55.292 | +109.654 → +81.785 | +41.446 → +27.645 |
| cdef-dance | +6.133 → +0.799 | +30.084 → +18.485 | +8.470 → +0.821 |
| exvs | +3.657 → +3.657 | +11.245 → +11.245 | +1.083 → +1.083 |
| freedoom | +18.453 → +19.987 | +28.963 → +30.374 | +8.201 → +9.092 |
| ikiru | +39.201 → +29.077 | +100.394 → +64.809 | +18.079 → +11.205 |
| pac-man-256 | +6.219 → +4.964 | +39.908 → +31.413 | +11.602 → +8.781 |
| zero-ad | +68.437 → +70.168 | +55.401 → +55.530 | +29.521 → +29.314 |

All three metrics improve on Ananta, CDEF Dance, Ikiru and Pac-Man 256. Freedoom regresses on all three. EXVS is unchanged and Zero AD changes little. No curve clears all three limits. Keep the option disabled by default.

## Preparing B pictures during anchor coding

Compare `WMEDIA_BENCH_PARALLEL_B` unset and set to `1` on the same four-worker pool. Both sides keep temporal lookahead overlap enabled. Use the settings from [the local motion decision](live_run.csv) at 8 Mbps for Live and [the net displacement experiment](anchor_path.csv) at CRF 27 for Recording. Both use at most one B picture. The paired B-picture encoder for larger groups stays idle. The new work prepares spatial AQ and past-anchor motion hints while coding the future anchor.

Each session runs off/on, on/off and off/on. Session 1 used the prototype. Session 2 followed a refactor of the job arguments and additional test coverage. The table gives median process fps with preparation off and on. All [108 timed encodes](parallel.csv) matched their respective verified candidate hashes, including control runs.

| Mode | Input | Session 1 fps | Session 2 fps |
|---|---|---:|---:|
| live | ananta | 83.753 → 93.369 | 91.219 → 91.067 |
| live | cdef-dance | 100.369 → 102.669 | 98.133 → 103.657 |
| live | freedoom | 107.435 → 97.890 | 88.361 → 90.186 |
| live | ikiru | 75.587 → 72.516 | 74.122 → 67.444 |
| live | pac-man-256 | 121.530 → 121.666 | 115.004 → 122.872 |
| recording | ananta | 59.624 → 63.545 | 61.750 → 63.891 |
| recording | exvs | 53.153 → 54.774 | 56.695 → 55.777 |
| recording | freedoom | 87.463 → 89.301 | 85.108 → 87.584 |
| recording | pac-man-256 | 109.163 → 112.353 | 98.869 → 115.159 |

Ananta, Freedoom and Pac-Man 256 in Recording improved in both sessions. Live Ikiru slowed down in both. Load balance depends on how much work the four anchor slices leave for the pool. This opt-in comparison only measures scheduling at one point on each clip. It cannot certify a speed pass against the external reference.

## Comparing P_Skip against a coded candidate

Build `cee94fb`. Use the [Recording anchor path](anchor_path.csv) settings with both `WMEDIA_BENCH_SKIP_RDO=8,256` and `WMEDIA_BENCH_STRUCTURAL_RDO=16`. The encoder screens the decoder's inferred P_Skip vector on all three planes when motion search has produced an inter candidate. Compare the reconstruction against the coded winner at half the usual price per bit. The one-bin skip cost uses the current CABAC range before any bytes can be flushed.

The [four-point curves](skip_rdo.csv) reuse the reference rows. Independent decoding matched all 16 candidate reconstructions and a second run reproduced all 16 hashes. The last two columns show [three paired runs](skip_rdo_timing.csv) at CRF 27 in the same build, with both options off and on. All 24 timed streams matched the respective quality hashes. CPU is median CPU seconds per second of video.

| Input | PSNR % | SSIM % | VMAF % | Median fps | CPU |
|---|---:|---:|---:|---:|---:|
| ananta | 37.704 → 35.229 | 65.291 → 63.150 | 30.293 → 27.570 | 81.098 → 79.008 | 2.138 → 2.258 |
| exvs | 43.360 → 42.780 | 64.028 → 63.245 | 37.936 → 37.089 | 76.200 → 75.469 | 2.534 → 2.641 |
| freedoom | 49.868 → 45.020 | 63.349 → 56.955 | 37.400 → 31.885 | 114.580 → 102.355 | 1.562 → 1.879 |
| pac-man-256 | 22.684 → 14.618 | 60.086 → 49.206 | 20.404 → 11.486 | 132.304 → 134.730 | 1.345 → 1.386 |

All twelve metric gaps shrink, with the largest SSIM change on Pac-Man 256. None of these four curves clears the quality limits. Extra prediction and distortion checks increase CPU cost on some sources. These results measure the combined options on development clips. They do not establish a throughput pass against x264.

## Fractional refinement of P partitions

Build `79a4dc0`. Use the Recording P_Skip comparison settings above, including structural RDO. Set `WMEDIA_BENCH_SEARCH=4,5,72` and `WMEDIA_BENCH_INTER_PRICES=0,12,21` for **both** sides. The [control](flow_control.csv) uses integer quadrant searches. The [candidate](flow.csv) adds `WMEDIA_BENCH_PARTITION_FLOW=10,4,0`. Both keep the whole-block fractional search. BD-rate compares each curve to the same x264 medium anchor. Each cell shows control → candidate.

| Input | PSNR % | SSIM % | VMAF % | Median fps | CPU |
|---|---:|---:|---:|---:|---:|
| ananta | 33.388 → 28.491 | 55.968 → 49.850 | 27.299 → 24.467 | 85.213 → 76.440 | 2.178 → 2.414 |
| exvs | 43.630 → 40.669 | 63.219 → 60.460 | 37.903 → 36.969 | 74.370 → 68.459 | 2.648 → 2.895 |
| freedoom | 43.572 → 43.152 | 54.365 → 53.864 | 31.797 → 31.584 | 97.329 → 85.393 | 1.973 → 2.196 |
| pac-man-256 | 14.927 → 12.335 | 45.990 → 42.828 | 12.313 → 10.787 | 135.580 → 113.303 | 1.404 → 1.570 |

All 32 streams matched independent decoding. The 16 flow streams also reproduced their hashes on replay. The [paired measurements](flow_timing.csv) at CRF 27 use the same build in AB, BA, AB order. All 24 timed outputs matched the corresponding hashes. CPU is median CPU seconds per second of video. Fractional refinement improved all twelve quality comparisons but increased CPU by 9–12%. It remains optional. None of the four curves meets all three quality limits.

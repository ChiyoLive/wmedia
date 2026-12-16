# Fixed buffered comparison on Apple M1

Use the [six regression clips and reference settings](../tracks_protocol.md). These results are separate from the [native development baseline](../development/README.md). Each comparison uses four workers, 120 frames at 60 Hz, and the same tuning across all clips in its mode. No validation or test sources were used.

Live quality used the local motion decision at `9b9fe98`. Recording quality and both timing series used `12fb79f` with parallel B preparation disabled. The decoded wmedia streams matched the encoder reconstruction. All three timed runs per point reproduced the verified candidate hash. Peak outstanding inputs were 11 in Live and 41 in Recording.

## Results

Positive BD-rate means wmedia needed more bits at equal quality. Each metric must be at most +10%. The two minima are over the four point medians and may come from different points. A speed pass requires at least 60 fps and 95% of the reference at the same point.

| Mode | Clip | PSNR % | SSIM % | VMAF % | Min fps | Min relative % | Speed passes | All gates |
|---|---|---:|---:|---:|---:|---:|---:|---|
| live | camera1080 | 12.156 | 36.225 | -5.117 | 56.482 | 81.577 | 3/4 | no |
| live | camera720 | 15.749 | 33.679 | 3.472 | 118.999 | 70.834 | 2/4 | no |
| live | game1080 | 2.786 | 12.272 | -2.135 | 73.987 | 84.204 | 2/4 | no |
| live | game720 | 2.932 | 3.810 | 4.023 | 161.486 | 67.797 | 3/4 | no |
| live | screen1080 | -49.046 | -40.473 | -45.137 | 322.116 | 133.175 | 4/4 | yes |
| live | screen720 | -49.379 | -41.935 | -45.597 | 562.445 | 99.796 | 4/4 | yes |
| recording | camera1080 | 24.597 | 39.454 | 1.107 | 36.988 | 121.346 | 2/4 | no |
| recording | camera720 | 29.084 | 36.994 | 12.499 | 79.739 | 112.082 | 4/4 | no |
| recording | game1080 | 33.582 | 53.413 | 26.185 | 56.796 | 116.047 | 3/4 | no |
| recording | game720 | 34.037 | 44.231 | 39.787 | 121.433 | 107.056 | 4/4 | no |
| recording | screen1080 | 3.424 | 14.668 | 12.753 | 216.930 | 132.735 | 4/4 | no |
| recording | screen720 | 6.584 | 17.030 | 21.397 | 385.680 | 127.661 | 4/4 | no |

Live passed 3/6 [quality curves](live.csv) and 18/24 [speed points](live-timing.csv). See the [point report](live-summary.csv) for the 2/6 inputs meeting all gates.

Recording passed 0/6 [quality curves](recording.csv) and 21/24 [speed points](recording-timing.csv). See the [point report](recording-summary.csv) for the 0/6 inputs meeting all gates.

## Reproduction

Run the protocol's `quality` and `confirm` commands with `--tools aq-tree-b-rdo-angles`. Use a clean shell for each mode. Apply these common settings first.

```sh
export WMEDIA_BENCH_OVERLAP=1 WMEDIA_BENCH_TEMPORAL_SEED=1
export WMEDIA_BENCH_B_PARTITION=8 WMEDIA_BENCH_B_PAN=6,24 WMEDIA_BENCH_MOTION_FLOOR=0
```

For Live, also set

```sh
export WMEDIA_BENCH_VBV_SKIP=25,46,96 WMEDIA_BENCH_SCROLL=256
export WMEDIA_BENCH_INTRA_PROBE=12,250,6 WMEDIA_BENCH_LIVE_STARTUP=12,16,200
export WMEDIA_BENCH_REPEAT_FEEDBACK=6,6,60 WMEDIA_BENCH_LIVE_MOTION_RUN=1
```

For Recording, add only

```sh
export WMEDIA_BENCH_DISPOSABLE_REPEAT=4,9
```

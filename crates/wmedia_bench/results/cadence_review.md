# Live cadence and startup on Apple M1

Build `f3d7a65` extends the [P-picture probe experiment](intra_probe_review.md). The [comparison rules](tracks_protocol.md) are unchanged. All 12 inputs share one candidate configuration. Use the commands in that experiment with these overrides.

```sh
export WMEDIA_BENCH_INTRA_PROBE=12,250,6
export WMEDIA_BENCH_LIVE_STARTUP=12,16,200
export WMEDIA_BENCH_REPEAT_FEEDBACK=6,6,60
```

## What changed

The fast stream alternates large changes and near-repeats. At the 8 Mbps target, the 59 even display positions after the first IDR accounted for 56 kB and 223 ms of encoding time in one diagnostic run. The 60 odd positions used 1,642 kB and 909 ms. This parity split describes one excerpt. The encoder detects changes from the source previews without assuming a frame rate conversion or parity.

Two changes of at least six luma levels each followed by a mean difference below one allow the fast intra comparison. A repeat is evidence of reuse. It does not permit dropping an input, duplicating a reconstruction or ignoring a small moving region.

The initial nominal QP can also reflect upcoming demand. Count changes of at least 12 levels that reach twice the local detail or precede a near-repeat. Discard the first qualifying change and scale the remaining count against nine possible transitions. Apply up to 16 extra QP steps before the temporary moving-IDR offset. A high initial QP can reduce detail in the first picture. Measure longer sequences to separate that cost from subsequent savings.

Counting large changes alone regressed game1080 on the original set from +16.51% to +36.53% SSIM BD-rate and game720 from +5.55% to +12.09%. Requiring evidence from local detail or immediate reuse preserved all 24 original streams. The `detail_percent` parameter allows this check to be tuned independently of the intra probe.

After a costly P followed by a near-repeat, two independent QP updates can react too strongly to the first frame and then immediately reverse direction. Pool the feedback for that pair, paying down the debt over 60 frames and raising the repeat QP by six. Maintain the exact VBV ledger per packet. An over-budget trial cannot commit a change in the feedback state. Only two all-skip packets together suppress a downward step on a low-cost pair. The repeat may qualify for stationary-band analysis in a moving GOP. All three planes still need to pass the skip test.

Pooling alone was insufficient. On an early 2 Mbps fast-stream trial without the new startup and intra policies, SSIM dropped from 0.8986 to 0.8931. The table separates the later combined result from the effect of each preceding stage.

## Short excerpts

Each row compares four actual Annex B rates with the same pinned x264 veryfast reference. The target ladder is 2, 4, 8 and 16 Mbps at 1080p60. Lower BD-rate is better.

| Supplemental input | Prior SSIM % | Add cadence SSIM % | Add startup SSIM % | All three PSNR % | All three SSIM % | All three VMAF % |
|---|---:|---:|---:|---:|---:|---:|
| Fast game | +22.05 | +22.05 | +16.16 | +4.80 | +16.16 | +2.96 |
| Fast stream | +44.81 | +26.47 | +19.74 | −3.94 | +16.17 | −4.11 |
| Slow stream | +21.81 | +15.17 | +15.17 | −15.11 | +10.89 | −16.05 |

All three still miss the +10% SSIM limit. For the fast game, a 2 Mbps request produced 2.807 Mbps over two seconds. The fast stream produced 2.499 Mbps. These short sequences can spend initial credit. The other three supplemental inputs retained their previous stream hashes at all four points. The 48-point replay checked each packet against the one-second bucket and matched independently decoded stream hashes. The original set and supplemental set each contain a different game at 1080p. Keep their results separate.

The fast stream illustrates a trade-off at the lowest target. Relative to startup and cadence alone, pooling reduced actual rate from 2.537 to 2.499 Mbps and SSIM from 0.9084 to 0.9041. At 8 Mbps it raised rate from 7.096 to 8.381 Mbps and SSIM from 0.9691 to 0.9752. Compare curves at actual rates before drawing conclusions about compression efficiency.

## Process timing

Four workers, GOP 60, paired AB, BA, AB runs. Medians include startup and drain. All timed candidate hashes matched the verified encodes. The relative target is at least 95% at every rate in addition to 60 fps.

| Content | Target Mbps | Actual Mbps | fps | x264 fps | Relative % | CPU s/video s | p95 / p99 ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| Fast game | 2 | 2.807 | 100.09 | 80.30 | 124.64 | 1.66 | 143.0 / 146.8 |
| Fast game | 4 | 3.873 | 81.70 | 77.28 | 105.73 | 2.17 | 148.2 / 152.1 |
| Fast game | 8 | 7.629 | 73.53 | 75.96 | 96.80 | 2.40 | 171.0 / 175.5 |
| Fast game | 16 | 15.159 | 59.16 | 71.64 | 82.57 | 3.09 | 213.5 / 217.7 |
| Fast stream | 2 | 2.499 | 105.00 | 106.83 | 98.28 | 1.71 | 124.5 / 133.7 |
| Fast stream | 4 | 4.290 | 112.65 | 105.73 | 106.55 | 1.50 | 116.1 / 124.4 |
| Fast stream | 8 | 8.381 | 107.38 | 101.30 | 105.99 | 1.62 | 133.2 / 147.5 |
| Fast stream | 16 | 16.061 | 86.08 | 99.25 | 86.72 | 2.11 | 172.6 / 190.0 |
| Slow stream | 2 | 1.952 | 168.03 | 130.61 | 128.65 | 0.87 | 84.2 / 87.9 |
| Slow stream | 4 | 3.642 | 177.73 | 127.30 | 139.62 | 0.92 | 86.4 / 90.2 |
| Slow stream | 8 | 7.297 | 126.82 | 123.80 | 102.44 | 1.26 | 128.8 / 135.0 |
| Slow stream | 16 | 13.714 | 102.56 | 115.95 | 88.45 | 1.77 | 139.0 / 152.2 |

All nine lower-rate points passed the speed test. All three 16 Mbps points failed it. The fast game also missed 60 fps at that point. The four-thread comparison includes x264 frame threading. A fast midpoint alone is insufficient.

## Longer excerpts

Separate ten-second excerpts from the same recordings do not overlap the 120-frame ladder segments. The measurements below compare the previous configuration in `25a84da` with all three policies in `f3d7a65` at a fixed target. They do not measure BD-rate against x264. Each run checked all 600 display timestamps, the 11-input limit, per-packet VBV and byte equality of FFmpeg output with encoder reconstruction. No frames were resampled or dropped.

| Content | Target Mbps | Prior Mbps | New Mbps | Prior PSNR | New PSNR | Prior SSIM | New SSIM |
|---|---:|---:|---:|---:|---:|---:|---:|
| Fast stream | 2 | 2.020 | 2.060 | 26.74 | 26.93 | 0.872035 | 0.881767 |
| Fast stream | 8 | 6.931 | 8.036 | 36.21 | 37.57 | 0.968789 | 0.975348 |
| Slow stream | 2 | 1.839 | 1.989 | 33.26 | 33.92 | 0.948816 | 0.954903 |
| Slow stream | 8 | 7.030 | 7.706 | 41.85 | 42.45 | 0.985846 | 0.987281 |
| Game opening | 2 | 0.704 | 0.704 | 38.82 | 38.82 | 0.964411 | 0.964411 |
| Game opening | 8 | 2.215 | 2.215 | 45.19 | 45.19 | 0.987369 | 0.987369 |
| Game motion | 2 | 2.042 | 2.042 | 26.32 | 26.36 | 0.845696 | 0.846040 |
| Game motion | 8 | 7.546 | 7.471 | 37.56 | 37.54 | 0.963037 | 0.962925 |

The stream excerpts used more of the budget. Their higher SSIM at a fixed target includes the effect of spending more bits. The game opening reproduced its prior bitstreams. A second game excerpt with sustained motion showed little change over ten seconds. At 8 Mbps both rate and SSIM decreased slightly. Startup adjustments alone cannot establish a sustained game improvement.

## Search trade-off

An experimental early exit compared the spatial estimate with the SATD of the whole-block motion winner before gathering partition candidates. It could miss an excellent split even when both halves were individually smooth. In the same order as the short-excerpt table, SSIM BD-rate rose to +16.22%, +16.46% and +11.48%. Separate paired 16 Mbps runs reached 84.11%, 90.07% and 85.29% of x264. The reference also slowed down in those runs. None met the speed requirement. The early exit was discarded.

Replaying the previous 120 ZeroLatency, Live and Recording encodes with the new settings off reproduced their bitstream hashes and packet accounting.

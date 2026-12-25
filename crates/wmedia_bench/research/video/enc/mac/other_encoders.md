# Comparison with other encoders

Diagnostic comparisons on an Apple M1. OpenH264 is the acceptance control for ZeroLatency Baseline. The other tracks use x264. The rusty_h264 comparison is diagnostic. The numbers belong to mac-dev3 and are older than the current preset.

## rusty_h264 0.17.4

All 1,518 points of the Fast, Balanced and Quality presets were compared, on 35 clips and seven long windows. The rusty_h264 build used its own release profile with assembly enabled.

| Mode | Clips where wmedia needs fewer bits on all metrics, against Quality | Median speed ratio |
|---|---:|---:|
| ZeroLatency | 16 of 26 valid | 20× |
| Recording | 28 of 35 | wmedia faster at every point |

- wmedia ran with eight workers and eight slices in the speed test, and used about 4.4 cores. rusty_h264 used one core in streaming and in Recording with B pictures. Most of the speed ratio is therefore parallelism.
- Its streaming API returns packets at once and has no lookahead. Live in wmedia looks ten pictures ahead, so that comparison is not equal.
- About 14% of its bitrate-controlled streams went over a one-second buffer. OpenH264 also repeats streams at high targets on some clips.

## One thread, one slice, I and P pictures only

This isolates coding tools from threads and lookahead. Median BD-rate against x264 veryfast with matching tools, at fixed QP:

| Baseline profile | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| OpenH264 | +13.2% | +13.0% | +15.4% |
| rusty_h264 Fast | +40.9% | +42.7% | +32.1% |

wmedia needed 18% more bits than OpenH264 in Baseline at that time, on all ten clips. It matched rusty_h264 Fast there and needed 17% to 21% fewer bits in High. The single-slice path has since taken over the multi-slice search. See [mode decision](../common/mode_decision.md#fast-paths).

## Comparing fairly

- Set x264 to automatic threads.
- rusty_h264 takes a fixed QP where wmedia and x264 take a CRF. Equal numbers do not mean equal quality.
- Changing the thread count of x264 changes its streams too, by up to 18% on one clip. Measure its quality again whenever threads change.

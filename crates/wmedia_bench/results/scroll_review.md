# High profile vertical motion search

Run `e354e75` on Apple M1 follows the [Live protocol](tracks_protocol.md) with four workers, `aq-tree-b-rdo-angles`, B partition cost 8, parallel lookahead and `WMEDIA_BENCH_SCROLL=256`. The new policy is optional. The encoder default keeps the existing 48-pixel strip search. The reference is x264 veryfast. Gates remain per clip and per point.

## Six regression inputs

The [quality sweep](scroll_quality.csv) reuses the [paired partition study](partition_review.md) reference points. All 16 game and camera streams reproduced their previous SHA-256 values. The eight changed screen points were decoded independently and compared byte for byte with the encoder reconstruction. The [three paired runs](scroll_screen.csv) at the third bitrate include startup and drain. The [summary](scroll_summary.csv) checks stream hashes.

| Clip | PSNR BD-rate % | SSIM BD-rate % | VMAF BD-rate % | fps | Relative speed % |
|---|---:|---:|---:|---:|---:|
| screen720 | −48.75 | −41.30 | −44.82 | 762.7 | 121.7 |
| screen1080 | −48.87 | −40.26 | −44.75 | 376.6 | 145.2 |
| camera720 | +15.39 | +36.76 | +4.68 | 157.9 | 71.2 |
| camera1080 | +10.78 | +34.38 | −4.45 | 86.3 | 96.9 |
| game720 | +7.37 | +5.55 | +8.94 | 226.9 | 83.7 |
| game1080 | +12.45 | +16.51 | +5.81 | 104.8 | 92.6 |

Both screen recordings clear the quality and midpoint speed checks. Game and camera still miss at least one requirement each. No full-track pass is claimed. In particular the screen720 SSIM delta moved from −41.52% to −41.30%.

## Supplemental 1080p60 captures

All six [supplemental](native_inputs.md) Live inputs also use the same optional ABR skip policy, `WMEDIA_BENCH_VBV_SKIP=25,46,96`. Only desktop and portrait changed. All changed streams matched independent decoding. The portrait SSIM gap moved from −26.28% to −25.94%. Private sources and paths are excluded.

On the 120-frame desktop excerpt, sparse samples of moving regions identified scrolling in both directions, with step sizes of 57, 114, 171 and 228 pixels. Repeating the old search near the origin cannot recover such displacements. The previous encode spent about 625 kB on intra luma residuals in 29 changing frames at an 8 Mbps target. Wider strip candidates and reduced work for stationary or consistently translating bands brought desktop PSNR, SSIM and VMAF BD-rate from +114.58%, +118.29%, +102.66% to −31.04%, −21.56%, −33.30%.

| Target Mbps | Actual Mbps | PSNR dB | SSIM | VMAF | fps | x264 fps | Ratio % |
|---|---:|---:|---:|---:|---:|---:|---:|
| 2 | 1.776 | 37.17 | 0.979852 | 83.18 | 290.1 | 282.8 | 102.6 |
| 4 | 2.447 | 42.03 | 0.989858 | 91.96 | 288.5 | 274.7 | 105.0 |
| 8 | 3.389 | 46.54 | 0.994982 | 95.35 | 263.5 | 252.4 | 104.4 |
| 16 | 4.801 | 50.24 | 0.997286 | 96.65 | 223.8 | 224.8 | 99.6 |

The desktop excerpt cleared all four paired speed points. At 8 Mbps median process RSS rose from 47.3 to 56.9 MiB. Live retained at most 11 inputs. Actual bitrate falls well short of the higher targets. At the same 8 Mbps target x264 spent 7.15 Mbps and reached 50.37 dB. BD-rate compares only overlapping quality ranges.

A separate 600-frame segment immediately following the excerpt used 2.360 Mbps before and 1.997 Mbps after at the 8 Mbps target. PSNR rose from 46.46 to 46.71 dB, SSIM from 0.995290 to 0.995359 and VMAF from 95.08 to 95.22. This single point checks longer runs on the same recording. It cannot establish generalization to other sources.

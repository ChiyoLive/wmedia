# P2.7 temporal allocation on Apple M1

The experimental `aq-tree` setting at `321b126` improved 30 of 36 BD-rate comparisons against the [previous spatial AQ path](anchor_review.md). PSNR improved on 12 of 12 curves, SSIM on 10 and VMAF on 8. The largest regression was 0.78 percentage points of VMAF BD-rate on game720 Recording. Only the two Live desktop curves met the requirement of at most +10% on **each** metric. MB-tree remains off by default.

## Test conditions

The [Mac inputs](mac_protocol.md) are six resampled two-second, 120-frame I420 sequences. The [protocol](tracks_protocol.md) uses four workers, High profile, GOP limit 60 and four operating points. The [quality data](tree_quality.csv) reuse the same x264 veryfast VBV and medium CRF reference rows as [the control](anchor_quality.csv). Both wmedia configurations use IDR/P. Rust 1.98.1, FFmpeg 7.1.1 with libvmaf and x264 0.164.3108 31e19f9 ran on macOS arm64. Native 60 Hz input, Windows throughput and energy remain unmeasured.

Each of the 48 candidate encodes matched external FFmpeg reconstruction byte for byte in display order. The final build skips the remaining search steps after a perfect displaced match. It reproduced the candidate hashes, the 48 buffered control hashes and the 24 ZeroLatency hashes. Outstanding inputs peaked at 11 in Live and 41 in Recording. The ZeroLatency check covers stream identity only. No new OpenH264 timings are claimed.

## Quality and throughput

Values under PSNR, SSIM and VMAF are BD-rate percentages relative to x264, lower is better. Parentheses show the change in percentage points from spatial AQ alone. Speeds are process medians at 4 Mbps for 720p Live, 8 Mbps for 1080p Live and CRF 27 for Recording. See [timed pairs](tree_screen.csv) and [summary](tree_summary.csv) for CPU, memory and unpaced queue residence including p95 and p99.

| Mode | Clip | PSNR | SSIM | VMAF | fps | x264 fps | Ratio |
|---|---|---:|---:|---:|---:|---:|---:|
| Live | camera1080 | +19.64 (-0.32) | +46.30 (-0.21) | +0.52 (+0.11) | 108.8 | 84.8 | 128.4% |
| Live | camera720 | +25.38 (-0.16) | +51.63 (+0.54) | +11.34 (+0.31) | 212.5 | 206.7 | 102.8% |
| Live | game1080 | +21.62 (-4.13) | +41.26 (-4.46) | +9.28 (-4.49) | 113.1 | 98.5 | 114.8% |
| Live | game720 | +22.25 (-2.76) | +32.57 (-2.94) | +18.43 (-2.03) | 229.6 | 228.8 | 100.3% |
| Live | screen1080 | -43.53 (-3.04) | -35.02 (-2.49) | -37.85 (-2.34) | 295.6 | 249.5 | 118.5% |
| Live | screen720 | -46.29 (-3.08) | -38.21 (-2.50) | -40.95 (-0.87) | 723.9 | 583.5 | 124.1% |
| Recording | camera1080 | +39.14 (-0.69) | +61.41 (-0.03) | +8.04 (-0.25) | 71.1 | 49.6 | 143.3% |
| Recording | camera720 | +46.08 (-0.92) | +64.12 (+0.18) | +21.32 (+0.41) | 136.0 | 115.6 | 117.6% |
| Recording | game1080 | +70.20 (-2.30) | +105.40 (-2.20) | +44.43 (-1.03) | 84.2 | 70.2 | 120.0% |
| Recording | game720 | +76.58 (-1.70) | +104.46 (-1.05) | +69.24 (+0.78) | 185.3 | 158.0 | 117.3% |
| Recording | screen1080 | +17.08 (-5.83) | +29.00 (-2.64) | +29.81 (-5.86) | 421.3 | 186.8 | 225.5% |
| Recording | screen720 | +14.31 (-3.09) | +27.58 (-2.33) | +31.53 (-1.28) | 873.6 | 378.2 | 231.0% |

All twelve midpoints reached both 60 fps and 95% of x264. The [Live desktop confirmation](tree_confirm.csv) met the speed target at seven of eight points. The miss was screen720 at 8 Mbps with 581.1 versus 623.3 fps (93.2%). Its three throughputs ranged from 429.3 to 640.4 fps. The minimum 1080p ratio was 109.8%. Camera, game and Recording curves missed the quality target, so they did not proceed to full speed confirmation.

A separate [same-build comparison](tree_overhead.csv) alternated spatial AQ and temporal AQ in AB, BA, AB order and checked both sets of hashes. Ten of twelve midpoint medians slowed, including Live game720 from 243.6 to 208.8 fps (−14.3%). The two screen720 midpoints improved. Scheduling noise is substantial on these short sequences. The comparison includes changes in coding work as well as analysis.

Two subsequent bit-exact speed probes moved right-edge handling outside the downsampling loop. One also added early returns on flat and identical blocks. Neither showed consistent gains. The edge-only change moved Live screen720 at 8 Mbps from 638.6 to 659.8 fps but Recording camera720 at CRF 27 from 129.6 to 123.3 fps. Both probes were discarded. Their timings do not replace the confirmation runs.

At Live game1080 8 Mbps the [IDR cost](tree_cost.csv) rose from 292,816 to 305,631 bytes while inter bytes fell from 1,701,607 to 1,697,467. Bitrate went from 7.978 to 8.012 Mbps and PSNR from 40.76 to 40.95 dB. At Recording screen1080 CRF 27 the rate rose from 1.158 to 1.313 Mbps and PSNR from 48.49 to 49.88 dB. The four-point curves account for changes in quality at the same requested setting.

## Dependency estimate

Two rolling luma images store a 4×4 grid per macroblock. Each sample averages the central 2×2 pixels of a 4×4 cell with visible-edge extension. The DC prediction error estimates intra cost. A bounded diamond search with left and top seeds estimates adjacent-frame inter cost. Each queued block stores two signed motion components and one unsigned weight. The fraction saved by prediction is scaled by 224/256 to decay distant evidence. Flat blocks contribute no links.

One dependent block counts as 256 units. Add propagated descendants, scale by the link and distribute by overlap to up to four earlier blocks. Give priority to detail not already predicted from the preceding frame. The temporal reduction is 0 to 3 QP steps, with no per-picture recentering. Combine it with spatial AQ, limit the combined reduction to five steps and preserve the QP 51 retry. B pictures and disposable flashes receive no temporal reduction. Optional B decisions still use a display-adjacent dependency estimate. Two-list propagation is open.

The reverse pass plans the front quarter of the available span, rounded up. A full Live pass normally plans three pictures with 10, 9 and 8 future inputs. Recording plans ten with 40 down to 31. A control boundary or drain can shorten either span. Successfully emitted inputs supply reusable storage. Failed trials retain the map. A separate fix stops the existing frame-level IDR reuse count at bitrate changes even with the experiment disabled.

## Selection

The [720p trials](tree_trials.csv) are exploratory. Trial 0 is spatial AQ alone. Thresholds below are in propagated units. Except in trial 1 the temporal adjustment starts at zero. Each threshold reduces QP by one more step.

| Trial | Schedule and scoring | Thresholds |
|---|---|---|
| 1 | Per picture, raw importance, +1 QP below 64 | 256, 512, 1024 |
| 2 | Per picture, raw importance | 384, 768, 1408 |
| 3 | Per picture, centre weight four and four axial neighbours of weight one | 256, 640, 1280 |
| 4 | Per picture, discount inherited detail wherever a previous link exists | 192, 448, 896 |
| 5 | Batched, raw importance, reinforce the sign of spatial AQ by one step on protected blocks | 256, 640, 1280 |
| 6 | Batched, discount inherited detail on P pictures, reinforce spatial AQ as in trial 5 | 192, 448, 896 |
| 7 | Batched, discount inherited detail on P pictures, retain original spatial AQ | 352, 704, 1408 |

Trial 1 raised Live camera720 SSIM BD-rate from +51.09% to +56.55%. Trial 6 helped screen and game SSIM but worsened all six camera metrics. Trial 7 kept the screen and Live game improvements with smaller camera regressions. Only trial 7 advanced to 1080p. The experiment gives no estimate of generalization beyond these short inputs.

## Reproduction

Use the inputs and binaries specified in the [protocol](tracks_protocol.md). Run the following from the workspace with `D` set to the directory of the six I420 inputs. The checked-in quality CSV uses the original reference rows because threaded ABR can vary.

```sh
B=crates/wmedia_bench
O=$B/results
cargo build --locked --release -p wmedia_bench --features rayon
cargo build --locked --release -p wmedia_bench --example track_bd
for mode in live recording; do
  python3 "$B/tools/tracks.py" "$mode" quality "$D"/{camera,game,screen}{720,1080}.yuv --tools aq-tree --side candidate > "$mode-quality.csv"
  python3 "$B/tools/tracks.py" "$mode" screen "$D"/{camera,game,screen}{720,1080}.yuv --tools aq-tree > "$mode-screen.csv"
done
awk -F, 'NR==1 || $4=="reference"' "$O/anchor_quality.csv" > refs.csv
target/release/examples/track_bd refs.csv live-quality.csv recording-quality.csv
awk 'NR==1 || FNR>1' live-screen.csv recording-screen.csv > screen.csv
python3 "$B/tools/report.py" "$O/tree_quality.csv" screen.csv
python3 "$B/tools/tracks.py" live confirm "$D"/screen{720,1080}.yuv --tools aq-tree > confirm.csv
python3 "$B/tools/report.py" "$O/tree_quality.csv" confirm.csv
python3 "$B/tools/picture_cost.py" "$O/tree_quality.csv" "$D" --mb-tree
python3 "$B/tools/tool_cost.py" "$D" "$O/anchor_quality.csv" "$O/tree_quality.csv" --tools aq-tree
```

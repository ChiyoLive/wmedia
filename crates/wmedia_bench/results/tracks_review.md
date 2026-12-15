# P2.6 Apple Silicon review

**All three modes remain open.** Live and ZeroLatency clear the four-point speed and quality checks for the two screen clips. Games and camera footage miss one or both checks. Recording clears the midpoint speed screen on all six clips and misses the quality limit on all six.

## Measurements

Apple M1, macOS arm64, Rust 1.98.1 release with Rayon. See the [protocol, inputs, versions and commands](tracks_protocol.md). Use [measured rates and quality](tracks_quality.csv), [three timing pairs per midpoint](tracks_screen.csv) and the [joined results](tracks_summary.csv) to reproduce this table. The initial comparison uses [4864ce7 for ZeroLatency and ecc00e4 for the buffered paths](tracks_initial.csv). Final ZeroLatency uses 8666e7c. Buffered measurements use e9ad0c1, with all 48 buffered candidate hashes reproduced after the flash change in 04e346a. The final quiet-band change affects only non-High profiles.

Ratios use the medians of full process throughput for wmedia and the named reference. Each BD-rate is a percent change in bitrate at equal quality over the common quality interval. A negative value means a bitrate saving. The three metrics use separate intervals.

| Mode | Input | fps | Ref fps | Relative | PSNR | SSIM | VMAF |
|---|---|---:|---:|---:|---:|---:|---:|
| Live | camera1080 | 118.2 | 89.1 | 132.8% | +27.7% | +55.8% | +8.9% |
| Live | camera720 | 231.5 | 223.6 | 103.5% | +39.1% | +68.2% | +23.7% |
| Live | game1080 | 114.1 | 115.4 | 98.9% | +61.3% | +78.5% | +50.0% |
| Live | game720 | 220.1 | 276.2 | 79.7% | +47.8% | +56.2% | +42.3% |
| Live | screen1080 | 423.2 | 310.4 | 136.4% | -40.0% | -32.0% | -35.0% |
| Live | screen720 | 706.2 | 627.3 | 112.6% | -42.1% | -34.7% | -38.7% |
| Recording | camera1080 | 74.4 | 48.8 | 152.3% | +49.1% | +71.7% | +17.1% |
| Recording | camera720 | 128.3 | 116.6 | 110.1% | +61.1% | +79.6% | +33.7% |
| Recording | game1080 | 88.3 | 77.8 | 113.6% | +92.9% | +130.6% | +65.9% |
| Recording | game720 | 171.9 | 166.7 | 103.1% | +98.6% | +128.1% | +87.0% |
| Recording | screen1080 | 414.7 | 182.0 | 227.9% | +23.7% | +32.6% | +36.7% |
| Recording | screen720 | 880.9 | 394.2 | 223.5% | +20.8% | +33.5% | +36.6% |
| ZeroLatency | camera1080 | 169.5 | 194.6 | 87.1% | +31.4% | +41.8% | +16.5% |
| ZeroLatency | camera720 | 268.5 | 449.4 | 59.8% | +27.7% | +32.9% | +19.7% |
| ZeroLatency | game1080 | 146.9 | 241.8 | 60.8% | +23.1% | +19.6% | +19.7% |
| ZeroLatency | game720 | 262.1 | 523.2 | 50.1% | -19.4% | -22.8% | -17.2% |
| ZeroLatency | screen1080 | 765.6 | 420.1 | 182.3% | -24.8% | -26.6% | -29.0% |
| ZeroLatency | screen720 | 1444.6 | 1070.3 | 135.0% | -24.4% | -25.9% | -23.9% |

Only rows meeting the initial speed and curve thresholds proceeded to the [full timing ladder](tracks_confirm.csv). Across four operating points, the minimum process speed ratios were 108.4% and 129.4% for ZeroLatency screen720 and screen1080, and 96.9% and 116.6% for Live. The smallest margin was Live screen720 at 8 Mbps (642.9 vs 663.3 fps). The inputs are short resampled sequences. Native 60 Hz and Windows validation remain open.

All 72 wmedia quality runs matched FFmpeg decoding byte for byte (8,640 frames). Each reference run decoded to 120 frames. Timed wmedia and OpenH264 streams matched the corresponding verified hashes. Multithreaded x264 ABR bytes varied between launches. Quality-run timing fields are intentionally blank. Metric computation and diagnostic reconstruction I/O overlapped other work. The paired speed runs were isolated from that work.

## Findings

- **Live.** Game1080 SSIM BD-rate fell from +101.2% to +78.5% and game720 from +82.1% to +56.2%. At 8 Mbps game1080, wmedia used 1.29 CPU seconds per second of input and 44 MiB peak RSS, versus 1.44 and 223 MiB for x264. The measured rates were 8.02 and 8.12 Mbps and PSNR was 39.78 and 42.02 dB. The speed margin in this cell is small. More search at every macroblock would risk losing it.
- **Recording.** At CRF 27 game1080, wmedia exceeded reference speed. The largest remaining quality miss is +130.6% SSIM BD-rate. CRF numbers are encoder-specific. Inspect the measured rate ladder before interpreting speed at a given factor.
- **ZeroLatency.** The screen720 low-rate timing improved from 78.6% to 157.4% of OpenH264 after accounting for the reference quantizer in quiet-region detection. Camera720 PSNR BD-rate rose by 0.76 percentage points in that change. Game720 still needs roughly twice the throughput. A 2 Mbps game1080 request produced 2.38 Mbps here and 2.92 Mbps in OpenH264. The curve excludes the low-quality tail outside their shared interval. The 24.2 dB wmedia point still needs work.
- **Queueing.** Peak outstanding inputs were 1, 11 and 41. At 60 Hz the buffered modes wait for up to 167 and 667 ms of future material before processing. The unpaced submission-to-packet p95 and p99 in the CSV depend on throughput and differ from paced capture delay. CPU time and RSS include the process and its workers. Energy was unavailable.
- **Controls.** The separate 640×360 immediate-mode diagnostic with four High slices decoded all four sequences exactly. Forcing an IDR at input 12 used 60,757 bytes at the old target and 35,624 bytes with the simultaneous 2 to 1 Mbps step. Buffered tests cover full-queue control changes, tail draining, failed encodes, flash handling, frame number wrap and reset. Long-running buffered convergence and shared-pool contention remain unmeasured.

## Experiments and limits

The retained search nominates co-located motion early, caps coarse-QP motion prices and limits how much visible change may be skipped. The Non-High path relaxes these limits at very coarse QPs. Tighter limits exhausted credit on game1080 at 2 Mbps. Early zero-motion probes now check cropped visible pixels and retain the reference padding. Isolated flashes can be sent as non-reference P pictures, leaving the previous predictor intact. A decode test exercises this across frame number wrap.

Exploratory runs rejected a uniformly looser skip threshold, a bilinear shortlist for fractional search and sparse backward propagation on a block grid. The first gave up too much motion detail. The second lowered game720 PSNR by about 0.6 dB near 4 Mbps without a stable speed win. The third raised Live game720 PSNR from 36.59 to 36.92 dB near 4 Mbps but lowered it from 32.15 to 31.58 dB near 2 Mbps. Those probes used reconstruction metrics to screen candidates. They were excluded from acceptance.

The current predictor has one past reference. The lookahead can select cuts and influence QP but cannot predict a moving region from a later anchor. Bidirectional prediction needs decode-order scheduling, separate PTS and DTS, reference management and independent validation at forced boundaries. The measured gaps do not establish the gain from B pictures alone. Keep the immediate path independent of this work.

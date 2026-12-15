# P2.6 Apple Silicon review

This review measures the default IDR/P paths. See the [adaptive B-picture experiments](b_review.md) for the later opt-in comparison.

**All three modes remain open.** Live and ZeroLatency clear the four-point speed and quality checks for the two screen clips. Games and camera footage miss one or both checks. Recording clears the midpoint speed screen on all six clips and misses the quality limit on all six.

## Measurements

Apple M1, macOS arm64, Rust 1.98.1 release with Rayon. See the [protocol, inputs, versions and commands](tracks_protocol.md). Use [measured rates and quality](tracks_quality.csv), [three timing pairs per midpoint](tracks_screen.csv) and the [joined results](tracks_summary.csv) to reproduce this table. The initial comparison uses [4864ce7 for ZeroLatency and ecc00e4 for the buffered paths](tracks_initial.csv). The intermediate results at Git revision `5ff523c` use the same reference quality curves. The current results include cross-slice motion in `ec90506` and NEON border interpolation in `0120235`. The final binary reproduced all 72 independently decoded candidate hashes after preallocating reference rows and enabling SIMD at the edges. All timing pairs below were rerun with that binary.

Ratios use the medians of full process throughput for wmedia and the named reference. Each BD-rate is a percent change in bitrate at equal quality over the common quality interval. A negative value means a bitrate saving. The three metrics use separate intervals.

| Mode | Input | fps | Ref fps | Relative | PSNR | SSIM | VMAF |
|---|---|---:|---:|---:|---:|---:|---:|
| Live | camera1080 | 117.6 | 87.1 | 135.1% | +23.5% | +50.9% | +4.6% |
| Live | camera720 | 251.0 | 217.5 | 115.4% | +29.5% | +55.9% | +15.8% |
| Live | game1080 | 119.6 | 114.5 | 104.4% | +46.7% | +65.6% | +36.7% |
| Live | game720 | 232.4 | 250.5 | 92.8% | +36.6% | +47.1% | +33.1% |
| Live | screen1080 | 408.6 | 262.0 | 155.9% | -40.0% | -32.0% | -35.0% |
| Live | screen720 | 812.6 | 685.6 | 118.5% | -42.1% | -34.7% | -38.7% |
| Recording | camera1080 | 78.6 | 46.6 | 168.6% | +44.0% | +66.5% | +12.0% |
| Recording | camera720 | 148.7 | 114.7 | 129.6% | +51.4% | +68.8% | +25.5% |
| Recording | game1080 | 94.8 | 73.1 | 129.7% | +85.8% | +123.0% | +59.9% |
| Recording | game720 | 197.0 | 171.9 | 114.6% | +89.4% | +118.3% | +78.1% |
| Recording | screen1080 | 384.6 | 167.1 | 230.2% | +23.7% | +32.6% | +36.7% |
| Recording | screen720 | 800.0 | 325.3 | 245.9% | +20.7% | +33.4% | +36.6% |
| ZeroLatency | camera1080 | 155.3 | 186.4 | 83.3% | +23.9% | +34.1% | +9.6% |
| ZeroLatency | camera720 | 304.0 | 451.9 | 67.3% | +18.1% | +22.2% | +10.8% |
| ZeroLatency | game1080 | 158.2 | 236.4 | 66.9% | +13.2% | +11.0% | +12.3% |
| ZeroLatency | game720 | 331.5 | 501.1 | 66.2% | -29.1% | -31.2% | -25.5% |
| ZeroLatency | screen1080 | 805.3 | 459.5 | 175.3% | -24.9% | -26.6% | -29.0% |
| ZeroLatency | screen720 | 1427.3 | 1110.5 | 128.5% | -24.4% | -25.8% | -24.1% |

Only rows meeting the initial speed and curve thresholds proceeded to the [full timing ladder](tracks_confirm.csv). Across four operating points, the minimum process speed ratios were 119.8% and 103.0% for ZeroLatency screen720 and screen1080, and 96.95% and 126.0% for Live. The smallest margin was Live screen720 at 8 Mbps (597.3 vs 616.1 fps). The inputs are short resampled sequences. Native 60 Hz and Windows validation remain open.

All 72 wmedia quality runs matched FFmpeg decoding byte for byte (8,640 frames). Each reference run decoded to 120 frames. Timed wmedia and OpenH264 streams matched the corresponding verified hashes. Multithreaded x264 ABR bytes varied between launches. Quality-run timing fields are intentionally blank. Metric computation and diagnostic reconstruction I/O overlapped other work. The paired speed runs were isolated from that work.

## Findings

- **Live.** Game1080 SSIM BD-rate fell from +101.2% to +78.5% and then +65.6%. Game720 fell from +82.1% to +56.2% and then +47.1%. At 8 Mbps game1080, wmedia used 1.20 CPU seconds per second of input and 46 MiB peak RSS, versus 1.46 and 223 MiB for x264. The measured rates were 8.02 and 8.12 Mbps and PSNR was 40.07 and 42.02 dB. Game720 at 4 Mbps misses the speed threshold by 2.2 percentage points.
- **Recording.** At CRF 27 game1080, wmedia exceeded reference speed. The largest remaining quality miss is +123.0% SSIM BD-rate. CRF numbers are encoder-specific. Inspect the measured rate ladder before interpreting speed at a given factor.
- **ZeroLatency.** Game720 improved from 262 to 331 fps across the last two changes. Its median is still only 66.2% of the reference. The 2 Mbps game1080 request produced 2.36 Mbps here and 2.92 Mbps in OpenH264. The common quality interval excludes the low-quality tail. At that point the candidate scored 24.2 dB and the reference 32.6 dB. Interpret the curve together with the individual points.
- **Queueing.** Peak outstanding inputs were 1, 11 and 41. At 60 Hz the buffered modes wait for up to 167 and 667 ms of future material before processing. The unpaced submission-to-packet p95 and p99 in the CSV depend on throughput and differ from paced capture delay. CPU time and RSS include the process and its workers. Energy was unavailable.
- **Controls.** The separate 640×360 immediate-mode diagnostic with four High slices decoded all four sequences exactly. Forcing an IDR at input 12 used 60,757 bytes at the old target and 35,624 bytes with the simultaneous 2 to 1 Mbps step. Buffered tests cover full-queue control changes, tail draining, failed encodes, flash handling, frame number wrap and reset. Long-running buffered convergence and shared-pool contention remain unmeasured.

## Experiments and limits

The retained search nominates co-located motion early, caps coarse-QP motion prices and limits how much visible change may be skipped. The Non-High path relaxes these limits at very coarse QPs. Tighter limits exhausted credit on game1080 at 2 Mbps. Early zero-motion probes now check cropped visible pixels and retain the reference padding. Isolated flashes can be sent as non-reference P pictures, leaving the previous predictor intact. A decode test exercises this across frame number wrap.

Exploratory runs rejected a uniformly looser skip threshold, a bilinear shortlist for fractional search and sparse backward propagation on a block grid. The first gave up too much motion detail. The second lowered game720 PSNR by about 0.6 dB near 4 Mbps without a stable speed win. The third raised Live game720 PSNR from 36.59 to 36.92 dB near 4 Mbps but lowered it from 32.15 to 31.58 dB near 2 Mbps. Those probes used reconstruction metrics to screen candidates. They were excluded from acceptance.

Independent slices now retain up to 52 filtered luma and 26 chroma rows from each immediately adjacent slice. Only accepted references exchange rows. A retry or disposable flash cannot replace them. The extra row storage raised the measured game1080 Live peak from 44 to 46 MiB. Against `5ff523c`, this changed camera720 SSIM BD-rate from +68.2% to +55.9% in Live and +32.9% to +22.2% in ZeroLatency.

On the M1, the `motion/detected/quarter_edge` benchmark went from 2.306 µs to 435 ns (30 samples, one second warmup and two seconds measurement). The NEON kernel replicates a border into a stack buffer only when required by the filter. This is a kernel measurement. Process comparisons include both the new reference layout and the SIMD change.

Three more coarse-QP trials varied the skip error cap and vector price. A gradual cap improved camera720 near 1 Mbps from 28.67 to 29.77 dB but reduced game1080 at 8 Mbps from 37.97 to 37.86 dB. A tighter vector price increased game720 bitrate at the lowest point from 1.22 to 1.30 Mbps. None entered the accepted settings.

The default predictor has one past reference. The lookahead can select cuts and influence QP but cannot predict a moving region from a later anchor. Bidirectional prediction needs decode-order scheduling, separate PTS and DTS, reference management and independent validation at forced boundaries. The measured gaps do not establish the gain from B pictures alone. Keep the immediate path independent of this work.

## How much of the gap could B pictures explain?

The [720p x264 diagnostic](tracks_bframes.csv) changes only the CLI option `--bframes 0` from each fixed reference. Positive numbers mean that disabling B pictures costs more bits at the same quality. These are separate x264 runs, including changes in dependent encoder decisions. They cannot predict the gain in wmedia or be subtracted from its BD-rate.

| x264 configuration | Input | PSNR | SSIM | VMAF |
|---|---|---:|---:|---:|
| veryfast VBV | camera720 | +17.2% | +24.0% | +11.1% |
| veryfast VBV | game720 | +15.2% | +20.2% | +7.6% |
| veryfast VBV | screen720 | +8.3% | +11.8% | −1.8% |
| medium CRF | camera720 | +12.9% | +16.5% | +9.6% |
| medium CRF | game720 | +19.4% | +25.8% | +15.3% |
| medium CRF | screen720 | −1.4% | +1.4% | −1.5% |

Motion content warrants testing a future reference. Recording screen720 has a +33.4% SSIM gap while x264 medium changes by just +1.4% here. Inspect intra refresh cost and the rate spent on changes between near-static pictures separately. At the time of this baseline, the muxers rejected distinct PTS and DTS. The later experiments include composition timing in MP4, fragmented MP4 and FLV.

## Which pictures account for the remaining bytes?

[Packet counts by type](tracks_cost.csv) use the verified wmedia bitstreams above. At CRF 27 the two IDRs account for 66.78% of screen720, 63.96% of screen1080, 12.83% of game720, 10.45% of game1080 and less than 5% of both camera sequences. Parameter sets count toward the IDR that carries them.

As a diagnostic, retain the decoded quality of each point and count only its inter bytes. Use `inter_bytes × 0.004` as candidate kbps for these two-second clips, leave the reference untouched and repeat the same integration. Even with **zero IDR bytes**, game1080 SSIM BD-rate would be +39.25% for Live and +95.73% for Recording. This accounting exercise isolates direct byte savings. It ignores the effect of a better IDR on subsequent prediction and cannot count toward acceptance.

Exploratory reconstruction probes on Recording screen720, CRF 27, used these alternatives to the existing adaptive 4×4 and 8×8 intra selection. No alternative changed the published settings.

| Trial | kbps | PSNR (dB) | SSIM |
|---|---:|---:|---:|
| Current | 666.8 | 46.54 | 0.997055 |
| Always Intra8×8 for intra blocks | 815 | 46.29 | 0.996608 |
| Always Intra4×4 for intra blocks | 667 | 46.39 | 0.997133 |
| Intra4×4 Hadamard cost and higher mode price | 668 | 46.52 | 0.997044 |
| Three additional Intra4×4 directions | 657 | 46.54 | 0.997051 |

Extra directions saved about 1.5% here. They increased game720 at CRF 37 from 2,385 to 2,426 kbps at almost unchanged PSNR. Varying the reference QP advantage also moved both bitrate and quality. At CRF 27, removing the advantage on a long stable run gave 604 kbps at 44.55 dB. Doubling it gave 789 kbps at 48.23 dB. Neither observation on its own establishes a coding gain.

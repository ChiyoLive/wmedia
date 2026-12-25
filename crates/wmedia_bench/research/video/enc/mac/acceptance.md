# Acceptance on Apple M1

The latest full results of the Mac presets, then the history that led here.

## Current preset: mac-dev4

These development results compare the [mac-dev4 preset](../../../../presets/video/enc/h264/mac-dev4.json) with x264 r3222 on an eight-core Apple M1. The encoder uses four workers and four slices. x264 chooses its own thread count and kept 5.4 to 7.1 cores busy on the seven clips checked, against 3.0 to 3.8 here. The gates and controls follow [the protocol](../protocols/tracks_protocol.md): x264 medium CRF for Recording and veryfast ABR for Live. A clip passes quality when the PSNR, SSIM (dB) and VMAF BD-rates are all at most +10%. Speed must reach 0.90 of the control.

"Before" is the encoder just before this preset existed, with the same frame scheduling and the experimental options that preceded `mac-dev4`. [acceptance.csv](acceptance.csv) lists every operating point of both versions and x264.

### Tuning clips

Eleven clips guided the changes: Camera 720, Game 1080, Dream 590, CDEF Dance, Ikiru, both Shaka windows, EXVS, Shields, Crowd Run and Ducks.

| Mode | Quality before | Quality | Speed points at 0.90 | Slowest point |
|---|---:|---:|---:|---:|
| Live | 8/11 | 11/11 | 44/44 | 0.92 |
| Recording | 8/11 | 9/11 | 7/7 | 0.96 |

Recording speed covers one CRF on each of the seven clips in the speed gate.

Both Shaka windows still miss the Recording gate on SSIM, Driving by 1.6 points (+11.6%) and Apex by 8.5 (+18.5%).

### Clips not used for tuning

The other 23 regression and development inputs, Blue Sky and [the four camera sources](../../../../datasets/README.md) were first measured after the preset was frozen.

| Mode | Quality before | Quality | Median BD-rate change (PSNR, SSIM, VMAF) | Largest loss |
|---|---:|---:|---:|---:|
| Live, all 39 clips | 33/39 | 37/39 | −1.35%, −1.68%, −1.48% | +1.50% |
| Recording, 28 clips | 27/28 | 27/28 | −0.24%, −0.15%, −0.74% | +1.14% |

The first Live run lost 2.1% to 3.9% on Screen 720, Screen 1080, RWBY and We Are Football. All four windows repeat almost exactly. Live now uses logarithmic allocation while the mean compensated error of the lookahead window stays below 0.3. **The Live row was measured after that change, so these clips are no longer an independent check for it.** A limit of 0.5 also kept the affected clips within 1.6%. A limit of 0.2 was too low for RWBY, which still lost 3.0%. Its mean error is about 0.27, close to the chosen limit.

* Pac-Man 256 and Zero AD fail Live. Omuomu fails Recording on SSIM. All three also failed before.
* Motorcycle misses the Recording speed gate at all four CRFs, with 0.64 to 0.74 of x264 (0.47 to 0.60 before), and reaches 0.79 to 0.84 at 16 Mbps in Live (0.81 before). Zero AD reaches 0.83 to 0.86 at 2 Mbps in Live (0.78 before) and 0.84 at 4 Mbps. Every other clip passes at the measured points: CRF 27 and the lowest and highest Live rates.
* The median Live bit rate is 0.996 of the previous one at the same target. The median PSNR at the same target rises by 0.04 dB. Ducks at 8 Mbps has the largest drop with −0.36 dB at 0.89 of the previous rate.
* A Live packet follows its input by at most 12 frames. x264 needs 27 or 28 on the six clips probed.

The original ZeroLatency Baseline streams were bit-identical to the previous version with the same options. These measurements predate the High default.

### Slice balance on Motorcycle and Zero AD

Part of the Motorcycle gap comes from the operating point: at CRF 27 it produces 62% more bits than x264. At equal bit rate, Recording reaches 0.77, 0.83 and 0.88 of x264 at CRF 27, 32 and 37. Equal VMAF gives almost the same ratios.

Both clips consist mostly of consecutive P pictures. Each slice then waits for the same area of the previous picture, so the most expensive slice sets the pace. Motorcycle keeps only 2.95 of four workers busy in Recording. Slice heights set by hand from the measured cost of each band give an upper bound for a better partition:

| Clip and point | Speedup | PSNR change |
|---|---:|---:|
| Motorcycle, Recording CRF 27 | 1.24 | −0.01 dB |
| Motorcycle, Live 16 Mbps | 1.16 | −0.01 dB |
| Zero AD, Recording CRF 27 | 1.04 | 0.00 dB |
| Zero AD, Live 2 Mbps | 1.03 | −0.07 dB |
| Crowd Run, both modes | 1.00 | +0.01 dB |

Motorcycle would pass in Live but stay near 0.83 in Recording. Zero AD would stay near 0.86. The preset does not include this. A real version has to predict the costs from the lookahead at each IDR and give the frame pipeline new buffers.

### What changed

* Expensive B blocks compare several complete reconstructions, now including Intra16×16. One alternative used to block the others.
* In Live, P blocks near existing intra blocks receive the additional trials of the Thorough search. Trials that rarely win are thinned out.
* SATD estimates reject Intra16×16, older-reference and Intra4×4 trials that almost never win.
* CABAC residual bins keep the interval in registers.
* Release builds use thin LTO and one codegen unit. This gave about 4% in Live. Applications need the same profile in their own workspace.

### Other platforms

The CLI keeps the shared policy outside Apple Silicon. Measured on this M1 with that policy, Recording runs 10% to 23% faster on five clips and Live 2% to 3%, with thin LTO and one codegen unit in both builds. BD-rate changes by +0.15%, +0.12% and +0.05% in the median and at most +0.63%. The tests also pass for `x86_64-apple-darwin` under Rosetta and Clippy passes for `x86_64-pc-windows-gnu`. **Windows hardware has not been measured.**

How to check it on Windows is described in [Windows Recording](../windows/recording.md#验收-mac-dev4-之后的版本).

## History

Every row used the protocol of its time. Historical ZeroLatency pass counts use OpenH264 and cannot establish a pass against x264 zerolatency. "Main" is the set of 31 regression and development clips. The table counts clips whose three BD-rates are all at most +10%, without the speed gate.

| Version | ZeroLatency | Live | Recording | What was new |
|---|---:|---:|---:|---|
| mac-v1 | 21/31 | 19/31 | 1/31 | First frozen settings, one B picture, thresholds for temporal allocation |
| mac-dev2 | 29/31 | 20/31 | 2/31 | Intra probe and more directions in ZeroLatency, spatial candidates in P pictures |
| mac-dev3 | 29/31 | 22/31 | 10/31 | Longer search, logarithmic allocation, IDR budget, inter trellis |
| mac-dev3, automatic x264 threads | 29/31 | 24/31 | 9/31 | Same settings, fairer control |
| mac-dev4, all 39 clips | unchanged | 37/39 | 36/39 | Frame pipeline, B pyramid, contrast weighting, several B candidates |

With automatic OpenH264 threads, two-second GOPs and the [pointwise rule](../protocols/tracks_protocol.md#quality-decisions), ZeroLatency passed both speed and quality on 31 of 35 clips and on all seven continuous windows with four workers and four slices. With eight of each it passed 32 and seven. Five of those windows passed point by point, because the OpenH264 curve repeats or reverses there.

Median BD-rates of Recording against x264 medium show the same trend:

| Version | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| mac-v1 | +21.4% | +47.6% | +25.9% |
| mac-dev2 | +12.1% | +26.8% | +15.1% |
| mac-dev3, automatic threads, 35 clips | +7.8% | +13.3% | +10.3% |

### What the held-out set showed

The frozen mac-v1 settings were run once on eight validation clips. ZeroLatency passed 2 of 8 and Live 1 of 8, although both had passed all six fixed regression clips. Five ZeroLatency encodes ran out of buffer credit. In Live, TreesAndGrass needed 2.8 times the bitrate of x264 for equal SSIM.

**Six fixed clips are not enough to show that a policy generalizes.** This is why development moved to 31 clips, four motion clips and seven long windows. The six final test clips are still sealed. Validation has been used once and is no longer independent for mac-v1.

### Removing options

Removing each mac-v1 option alone showed that many had no clear effect. A lean Live preset without three of them kept all passes. The lean ZeroLatency preset lost one speed point and was dropped. Options that seem useless in a standard run can still matter: `VBV_SKIP` changed no standard stream, but without it four clips failed at half the bitrate.

### Speed gate

The gate started at 95% of the reference and at least 60 fps. It is now 90% without an absolute limit, because the absolute limit measured the clip more than the encoder.

### Before the presets

The first versions show how much each group of tools mattered. The numbers are PSNR BD-rate against x264 veryfast, with zero latency and one thread.

| Stage | Bitrate for equal PSNR |
|---|---:|
| Intra pictures only | +18% |
| Simple P pictures | +140% to +184% |
| With CABAC, fractional motion, mode decision and adaptive quantization | +17% to +25% |

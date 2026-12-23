# mac-dev4 on Apple M1

These development results compare the [mac-dev4 preset](../../presets/mac-dev4.json) with x264 r3222 on an eight-core Apple M1. The encoder uses four workers and four slices. x264 chooses its own thread count and kept 5.4 to 7.1 cores busy on the seven clips checked, against 3.0 to 3.8 here. The gates and controls follow [the protocol](../tracks_protocol.md): x264 medium CRF for Recording and veryfast ABR for Live. A clip passes quality when the PSNR, SSIM (dB) and VMAF BD-rates are all at most +10%. Speed must reach 0.90 of the control.

"Before" is revision `64bb31d` with the same schedule and the overrides in [parallel-gop.md](parallel-gop.md#reproduction). [dev4.csv](dev4.csv) lists every operating point. The archived x264 points for the eleven tuning clips in Recording stay in the earlier tables.

## Tuning clips

Eleven clips guided the changes: Camera 720, Game 1080, Dream 590, CDEF Dance, Ikiru, both Shaka windows, EXVS, Shields, Crowd Run and Ducks.

| Mode | Quality before | Quality | Speed points at 0.90 | Slowest point |
|---|---:|---:|---:|---:|
| Live | 8/11 | 11/11 | 44/44 | 0.92 |
| Recording | 8/11 | 9/11 | 7/7 | 0.96 |

Recording speed covers one CRF on each of the seven clips in the speed gate.

Both Shaka windows still miss the Recording gate on SSIM, Driving by 1.6 points (+11.6%) and Apex by 8.5 (+18.5%).

## Clips not used for tuning

The other 23 regression and development inputs, Blue Sky and [the four camera sources](../../datasets/README.md) were first measured after the preset was frozen.

| Mode | Quality before | Quality | Median BD-rate change (PSNR, SSIM, VMAF) | Largest loss |
|---|---:|---:|---:|---:|
| Live, all 39 clips | 33/39 | 37/39 | −1.35%, −1.68%, −1.48% | +1.50% |
| Recording, 28 clips | 27/28 | 27/28 | −0.24%, −0.15%, −0.74% | +1.14% |

The first Live run lost 2.1% to 3.9% on Screen 720, Screen 1080, RWBY and We Are Football. All four windows repeat almost exactly. Live now uses logarithmic allocation while the mean compensated error of the lookahead window stays below 0.3. **The Live row was measured after that change, so these clips are no longer an independent check for it.** A limit of 0.5 also kept the affected clips within 1.6%. A limit of 0.2 was too low for RWBY, which still lost 3.0%. Its mean error is about 0.27, close to the chosen limit.

* Pac-Man 256 and Zero AD fail Live. Omuomu fails Recording on SSIM. All three also failed before.
* Motorcycle misses the Recording speed gate at all four CRFs, with 0.64 to 0.74 of x264 (0.47 to 0.60 before), and reaches 0.79 to 0.84 at 16 Mbps in Live (0.81 before). Zero AD reaches 0.83 to 0.86 at 2 Mbps in Live (0.78 before) and 0.84 at 4 Mbps. Every other clip passes at the measured points: CRF 27 and the lowest and highest Live rates.
* The median Live bit rate is 0.996 of the previous one at the same target. The median PSNR at the same target rises by 0.04 dB. Ducks at 8 Mbps has the largest drop with −0.36 dB at 0.89 of the previous rate.
* A Live packet follows its input by at most 12 frames. x264 needs 27 or 28 on the six clips probed.

ZeroLatency streams are bit-identical to the previous revision with the same options.

## Slice balance on Motorcycle and Zero AD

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

## What changed

* Expensive B blocks compare several complete reconstructions, now including Intra16×16. One alternative used to block the others.
* In Live, P blocks near existing intra blocks receive the additional trials of the Thorough search. Trials that rarely win are thinned out.
* SATD estimates reject Intra16×16, older-reference and Intra4×4 trials that almost never win.
* CABAC residual bins keep the interval in registers.
* Release builds use thin LTO and one codegen unit. This gave about 4% in Live. Applications need the same profile in their own workspace.

## Other platforms

The CLI keeps the shared policy outside Apple Silicon. Measured on this M1 with that policy, Recording runs 10% to 23% faster on five clips and Live 2% to 3%, with thin LTO and one codegen unit in both builds. BD-rate changes by +0.15%, +0.12% and +0.05% in the median and at most +0.63%. The tests also pass for `x86_64-apple-darwin` under Rosetta and Clippy passes for `x86_64-pc-windows-gnu`. **Windows hardware has not been measured.**

To check it, build `64bb31d` and this revision on the same machine with the settings of the [previous comparison](../../../wmedia_cli/windows_recording.md#测量口径), including PGO trained separately for each build. Then repeat its 22 clips with the default Recording settings:

```powershell
wmedia input.mp4 --mode recording --crf 27 --slices 4 -o recording.mp4
```

Measure CRF 22, 27, 32 and 37 for both builds and x264 medium. It is a regression if one of these holds:

* The median BD-rate against `64bb31d` rises by more than 0.5% in PSNR, SSIM or VMAF, or any clip loses more than 2%.
* A clip that `64bb31d` encodes at least 10% faster than x264 medium at equal VMAF no longer reaches that margin.
* A clip where `64bb31d` needs less bit rate than x264 medium at equal VMAF now needs more.

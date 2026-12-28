# Opus decoder next to libopus

## Portable pitch correlation recheck

Working snapshot based on `7be16dc`. Each host passed all 24 checks on the 12 official vectors with mono and stereo output. We timed stereo only, using three rounds with the dual controls and session settings below. Ratios are geometric means. The pass counts apply the 90% target to each vector separately.

| CPU | vs libopus | vs FFmpeg | Pass both |
|---|---:|---:|---:|
| EPYC | 88.10% | 136.70% | 4/12 |
| Axion | 83.52% | 139.61% | 0/12 |
| M1 | 78.71% | 113.04% | 0/12 |

All 36 points reached the FFmpeg threshold. Direct libopus remains the limiting control on all three hosts. The pass counts match the earlier stereo baseline. These session measurements alone cannot isolate the cost of pitch correlation.

## Dual speed baseline

The [baseline](../../README.md#dual-speed-baseline) checks the 12 official vectors with mono and stereo output before timing either layout. Each trial decodes at least 300 seconds at 48 kHz on one thread. The [timers](../../../README.md#follow-the-opus-codec) cover wmedia session calls including copies, direct calls to `opus_decode_float` in libopus 1.6.1, and the named codec thread in FFmpeg. The two direct paths reset between copies. FFmpeg reads the same sequence of packets from a continuous Ogg stream with the requested channel count.

**All 72 points reached 90% of the FFmpeg thread. Only 18 reached 90% of direct libopus.** The ratio columns give geometric means and individual pass counts. Stereo accounts for 32 of the 54 misses. Keep both controls and both output layouts. Different library builds and timers prevent treating the change from the [earlier measurements](#official-vectors-on-three-cpus) as a regression in wmedia.

| Host | Output | vs libopus | vs FFmpeg | Pass both | Lowest ratio to libopus |
|---|---:|---:|---:|---:|---:|
| EPYC | mono | 91.9% (10/12) | 141.1% (12/12) | 10/12 | opus-11 (87.8%) |
| EPYC | stereo | 87.9% (4/12) | 137.7% (12/12) | 4/12 | opus-11 (82.7%) |
| Axion | mono | 86.6% (3/12) | 151.2% (12/12) | 3/12 | opus-04 (78.0%) |
| Axion | stereo | 83.5% (0/12) | 140.1% (12/12) | 0/12 | opus-04 (78.4%) |
| M1 | mono | 82.8% (1/12) | 114.3% (12/12) | 1/12 | opus-04 (76.4%) |
| M1 | stereo | 78.7% (0/12) | 112.9% (12/12) | 0/12 | opus-04 (72.2%) |

**Twelve independent six-round checks.** Six on EPYC, four on Axion and two on M1 met the 89–91% criterion for a repeat. Only Axion mono `opus-02` changed verdict, from 90.066% to 89.978% of libopus. EPYC mono `opus-02` reached 90.002% in its repeat. On M1, mono `opus-09` reached 89.02% then 89.39% and `opus-10` reached 90.37% then 90.53%. Retain the original counts and treat the narrow margins as uncertain.

The first profiling inputs should depend on the host. On both Arm CPUs, `opus-04` had the lowest ratio to libopus with each output layout. All 1,265 packets use SILK. On EPYC, `opus-11` was lowest for both layouts. All 553 packets use stereo CELT. Keep `opus-12` for SILK and Hybrid with stereo output from mono packets. These packet counts describe the workload. A profile is still needed to locate hot functions.

<details>
<summary>Ratios by vector, direct libopus first and FFmpeg second. Bold marks a miss.</summary>

**Mono output**

| Vector | EPYC | Axion | M1 |
|---|---:|---:|---:|
| opus-01 | 91.3% / 139.3% | 90.2% / 138.5% | **83.5%** / 115.9% |
| opus-02 | 90.2% / 145.3% | 90.1% / 195.1% | **81.2%** / 117.0% |
| opus-03 | 91.9% / 139.3% | **87.5%** / 182.9% | **81.6%** / 114.4% |
| opus-04 | 94.3% / 145.3% | **78.0%** / 158.2% | **76.4%** / 107.5% |
| opus-05 | 96.8% / 155.0% | **83.4%** / 145.2% | **82.3%** / 109.2% |
| opus-06 | 95.3% / 136.1% | **84.2%** / 142.7% | **80.5%** / 108.7% |
| opus-07 | 90.6% / 193.6% | **88.7%** / 245.0% | **87.5%** / 149.8% |
| opus-08 | 90.8% / 132.3% | **89.5%** / 139.2% | **87.5%** / 117.6% |
| opus-09 | 91.5% / 119.0% | **88.7%** / 115.1% | **89.0%** / 110.6% |
| opus-10 | 93.5% / 126.2% | 90.6% / 127.0% | 90.4% / 111.1% |
| opus-11 | **87.8%** / 121.0% | **87.6%** / 106.9% | **79.0%** / 106.7% |
| opus-12 | **89.9%** / 154.6% | **81.6%** / 165.4% | **76.7%** / 109.0% |

**Stereo output**

| Vector | EPYC | Axion | M1 |
|---|---:|---:|---:|
| opus-01 | **87.0%** / 128.2% | **85.2%** / 123.6% | **80.1%** / 111.3% |
| opus-02 | **85.8%** / 137.7% | **88.2%** / 188.3% | **73.9%** / 125.7% |
| opus-03 | **87.5%** / 134.8% | **86.3%** / 169.8% | **74.9%** / 120.1% |
| opus-04 | 90.5% / 147.1% | **78.4%** / 154.8% | **72.2%** / 113.3% |
| opus-05 | 96.0% / 136.2% | **85.6%** / 135.2% | **82.8%** / 106.4% |
| opus-06 | 94.5% / 128.7% | **85.9%** / 138.7% | **80.9%** / 105.5% |
| opus-07 | **83.9%** / 183.2% | **80.9%** / 220.8% | **80.6%** / 135.4% |
| opus-08 | **83.8%** / 134.1% | **80.4%** / 114.8% | **79.4%** / 108.6% |
| opus-09 | **87.0%** / 128.1% | **83.6%** / 105.4% | **85.7%** / 107.2% |
| opus-10 | 90.2% / 120.0% | **86.8%** / 116.6% | **86.3%** / 106.5% |
| opus-11 | **82.7%** / 121.6% | **82.6%** / 96.5% | **76.3%** / 103.2% |
| opus-12 | **86.8%** / 164.5% | **79.1%** / 165.5% | **72.8%** / 115.6% |

</details>

## Official vectors on three CPUs

On 2026-12-27 (UTC) the in-tree decoder passed all 24 checks on each host. We checked the final range of every packet and the samples of all 12 [official vectors](../../../datasets/README.md#encoded-streams) with mono and stereo output. For speed we compared the wmedia session directly with `opus_decode_float` at 48 kHz on one thread. The table gives geometric means and counts of individual vectors that reached 90% of libopus.

| Host | libopus | Mono | Stereo | Lowest mono | Lowest stereo |
|---|---|---:|---:|---:|---:|
| AMD EPYC 7B13, Linux | 1.4 | 100.0% (12/12) | 98.7% (12/12) | 95.5% | 93.1% |
| Google Axion, Linux | 1.4 | 92.2% (8/12) | 92.1% (8/12) | 81.1% | 85.4% |
| Apple M1, macOS | 1.5.2 | 92.1% (6/12) | 86.5% (3/12) | 83.1% | 80.2% |

Four vectors fell below 90% on both Arm CPUs with both output layouts. The packet modes suggest profiling SILK and Hybrid first. The timings alone cannot identify the expensive functions.

| Vector | Packet modes | Axion mono / stereo | M1 mono / stereo |
|---|---|---:|---:|
| opus-04 | SILK | 81.1% / 85.4% | 85.9% / 85.4% |
| opus-05 | Hybrid | 86.2% / 88.6% | 88.8% / 83.0% |
| opus-06 | Hybrid | 87.2% / 89.2% | 89.5% / 84.0% |
| opus-12 | SILK and Hybrid | 85.6% / 85.4% | 83.1% / 80.2% |

On M1, `opus-02` and `opus-03` also missed in both layouts. Only stereo missed on `opus-07`, `opus-08` and `opus-10`. Keep these in the comparison to catch regressions outside the four common cases.

We used rustc 1.100.1 in release mode and repeated each vector to at least 300 seconds, resetting between copies. We timed wmedia's send and receive calls, including their copies, and the library's decode calls. File access and resets were outside both timers. We alternated the order and took medians over five rounds for mono. Stereo used seven rounds on M1 and three on Linux, with seven-round rechecks on EPYC for 07 and 09 and on Axion for 04, 05, 06 and 12. The table uses the rechecks where available.

**Why the reference matters.** The [FFmpeg comparison](../../../README.md#follow-the-opus-codec) measures FFmpeg's decoder thread, which also handles packets and output blocks. Over three alternating stereo rounds, wmedia reached 172.9% on EPYC and 159.3% on Axion against the system FFmpeg 6.1.1 with libopus 1.4. The [experimental macOS timer](aac.md#audio-timing-on-macos) gave 113.0% on M1 against FFmpeg 7.1.1 with libopus 1.5.2. All 12 vectors cleared 90% on each host by that measure.

We used a standalone C timer for the direct measurements above. The harness now uses a Rust timer for libopus alongside the FFmpeg thread timer. The dual measurements start a new series.

## Pitch correlation on SER6 Pro

In the [paired encoder runs](../enc/opus.md#pitch-correlation-on-ser6-pro) on 2026-12-28, only CELT loss concealment showed a repeatable decoding gain. With 10% simulated loss on `triangle-roll`, 96 kbit/s, median paired throughput rose 1.63% in the 12-pair run and 1.77% in the six-pair repeat (666.8 to 679.1 times real time). All six repeat pairs improved. Clean packet decoding ranged from −0.31% to +0.31% across both runs. Mono VoIP at 24 kbit/s with FEC and 10% loss changed by −0.31% and +0.11%.

Each run used the same loss positions for both builds (seed 6716). We compared the packet records, clean 16-bit output and delay-aligned float playout byte for byte, including playout after loss. All six cases agreed on 15,001 packets each in the first run and 5,001 each in the repeat. The final build also passed all 12 RFC 8251 vectors in mono and stereo, including the final range check for each packet.

## Independent checks for the in-tree codec

The [decoder](../../../../wmedia_opus/README.md#rtp-and-loss) handles SILK, Hybrid and CELT. Compare the final entropy range of every packet before comparing samples. The [official suite](../../../datasets/README.md#encoded-streams) supplies both values. Run [the checks](../../../README.md#follow-the-opus-codec) separately for mono and stereo. The official range field is significant even when zero. A hand-made stream can have a placeholder in that field.

On 2026-12-27, generated signals and synthetic speech were decoded both ways using libopus 1.6.1. The scalar reference build with floating-point approximations enabled and SIMD intrinsics disabled (`OPUS_FLOAT_APPROX=ON`, `OPUS_DISABLE_INTRINSICS=ON`) and wmedia agreed on 20,976 packets, 4,643 concealment blocks and 773 FEC attempts, including partial copies. There were no entropy-range or float sample differences. On 17 separate synthetic comparisons with an optimized Windows build, the Xiph `opus_compare` scores were 99.8–100 and the maximum difference was one signed 16-bit step. Other builds can differ more around transitions that synthesize missing audio. In particular, two additional synthetic CELT-to-SILK transitions without redundancy showed peak differences of 13 and 25 steps relative to that optimized build. The scalar build agreed exactly. The official suite was unavailable for this Windows run. Its historical results below apply only to the old decoder.

### Speech and loss

On the [60-second speech input](../enc/opus.md#speech-and-low-delay-in-the-in-tree-codec) at 24 kbit/s, 20 ms, loss estimate 10%, observed payload was 19.227 kbit/s with FEC. Compare immediate PLC to waiting for the successor using **the same encoded packets and losses**. Means cover seeds 6716, 8251, 7587, 3550 and 7845. The sender signalled redundancy on 2,241 of 3,001 packets.

| Loss pattern | FEC attempts per run | SNR in dB, PLC / wait | STOI, PLC / wait |
|---|---:|---:|---:|
| 10% individual packet selection | 202.2 | 4.38 / 6.09 | 0.9347 / 0.9779 |
| 10% in groups of three | 73.0 | 4.90 / 5.15 | 0.9129 / 0.9395 |

A future packet may protect only the final missing frame or part of it. When it has no usable redundancy, conceal the entire gap with the previous mode and gain. The receiver can wait up to one additional packet interval. The simulated schedule excludes jitter, late arrivals and reordering. At 16 kbit/s this particular input with 10% estimated loss carried no copies.

On the same machine as the encoder experiment, a single thread decoded the 24 kbit/s clean stream at 933 times real time, direct libopus at 944 and the old decoder at 1,019. For stereo low delay at 96 kbit/s the corresponding medians were 633, 652 and 579. Each run repeated the same libopus stream five times with resets, for 300.1 seconds including padding. These are normal packet timings without simulated losses.

## Historical baseline at 9c62a95

The following sections concern the old decoder with its two fixes and the libopus control in FFmpeg 9.1. They preserve the earlier measurements on the official vectors.

2026-12-26, Ryzen 7 3700X, Windows 11, one thread, stereo output, median of three rounds. Each stream repeats to at least 300 seconds. Measured before the change was committed, so there is no record in a history file yet.

| Stream | Times real time, wmedia / libopus | Ratio |
|---|---:|---:|
| opus-01 | 308 / 247 | 125% |
| opus-02 | 1064 / 575 | 185% |
| opus-03 | 886 / 535 | 166% |
| opus-04 | 838 / 491 | 171% |
| opus-05 | 458 / 290 | 158% |
| opus-06 | 437 / 271 | 161% |
| opus-07 | 452 / 240 | 189% |
| opus-08 | 571 / 424 | 134% |
| opus-09 | 323 / 287 | 112% |
| opus-10 | 321 / 262 | 123% |
| opus-11 | 437 / 420 | 104% |
| opus-12 | 939 / 581 | 162% |

- **Speed.** 147% of libopus on average and never slower. Before the two fixes it was 149%, which is within the noise between two runs. The goal is 90%.
- **Short frames flatter us.** The thread of FFmpeg also passes on each packet and each block of samples, which counts more when there are many. `opus-07` has 190 packets per second. `opus-11`, with 18, shows the codec best.
- **Mono output** takes less time than stereo. It is 33% faster on average over the vectors, from 16% (`opus-09`) to 49% (`opus-12`), median of 15 runs of our own decoder. `speed` measures stereo only.
- **Memory.** 9 to 10 MiB for the whole process, FFmpeg 24 to 25.

### Correctness

All 12 vectors decode to the right samples. For stereo no sample is more than half a step of 16 bits away, and three of the vectors contain only SILK and match exactly. For mono the largest difference is 1.99 steps, and at most half a step in four vectors. SILK mixes both sides in whole numbers before it changes the sample rate, while the right output is the average of two rounded sides. `check` allows two steps.

**Mono is not the average of the stereo output.** Some streams invert the phase of one side, which cancels out in an average. A mono decoder ignores the inversion, like libopus. Up to 4508 steps lie between the two in `opus-07`. The suite has separate right outputs for mono, and `check` compares with them. The mono decoder of the released 1.2.2 fails 6 of the 12 vectors in the official comparison (02, 04 and 07 to 10), so we decoded to stereo and averaged the sides until the fix.

### Lost packets and damage

- **After one lost packet** of music at 96 kbit/s, the signal-to-noise ratio against the undisturbed output is -1 dB in the gap, then 6, 11, 17 and 22 dB in the next four packets.
- **With a copy in the next packet**, lost packets of speech from a film come back 3.5 dB closer to the original at 16 kbit/s and 5.5 dB closer at 32 kbit/s than without. These are mono packets of 20 ms.
- **All speech packets have a usable copy now**, also stereo, 40 and 60 ms, and several frames in a packet. The copy covers one frame. With a synthetic voice and every fifth packet lost, that frame comes back 8 to 11 dB closer to the original than with concealment alone for one frame of 20 to 60 ms, 3 dB for 10 ms, and 4 to 5 dB for packets of two frames. Behind three lost packets the gain is 0.5 to 3.4 dB.
- **A long loss** fades to a soft noise and stays there.
- **Damage.** 4.95 million lost, cut, flipped and random packets caused no panic, no value that is not a number and no rejection of an undamaged packet. The slowest call took 3.2 ms. About 10,000 blocks after damage were louder than +18 dBFS.

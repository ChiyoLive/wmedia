# Opus decoder next to libopus

## Independent checks for the in-tree codec

The [decoder](../../../../wmedia_opus/README.md#rtp-and-loss) handles SILK, Hybrid and CELT. Compare the final entropy range of every packet before comparing samples. The [official suite](../../../datasets/README.md#encoded-streams) supplies both values. Run [the checks](../../../README.md#follow-the-opus-codec) separately for mono and stereo. The official range field is significant even when zero. A hand-made stream can have a placeholder in that field.

On 2026-12-27, generated signals and synthetic speech were decoded both ways using libopus 1.6.1. The scalar reference build with floating-point approximations enabled and SIMD intrinsics disabled (`OPUS_FLOAT_APPROX=ON`, `OPUS_DISABLE_INTRINSICS=ON`) and wmedia agreed on 20,976 packets, 4,643 concealment blocks and 773 FEC attempts, including partial copies. There were no entropy-range or float sample differences. On 17 separate synthetic comparisons with an optimized Windows build, the Xiph `opus_compare` scores were 99.8–100 and the maximum difference was one signed 16-bit step. Other builds can differ more around transitions that synthesize missing audio. In particular, two additional synthetic CELT-to-SILK transitions without redundancy showed peak differences of 13 and 25 steps relative to that optimized build. The scalar build agreed exactly. The official 12-vector suite was unavailable for this run. Its historical results below apply only to the old decoder.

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

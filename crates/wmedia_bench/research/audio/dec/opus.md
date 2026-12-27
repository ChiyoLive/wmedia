# Opus decoder next to libopus

The decoder of [`wmedia_opus`](../../../../wmedia_opus/README.md), which is [rusty-opus 1.2.3](../../../../wmedia_opus/README.md#the-library-behind-it). The control is libopus in FFmpeg 9.1. Repeat this with [`bench.py audio dec opus`](../../../README.md#follow-the-opus-codec) on the [test vectors](../../../datasets/README.md#encoded-streams).

## Latest measurement

2026-12-27, Ryzen 7 3700X, Windows 11, one thread, stereo output, median of three rounds. Each stream repeats to at least 300 seconds. Measured before the change was committed, so there is no record in a history file yet.

| Stream | Times real time, wmedia / libopus | Ratio |
|---|---:|---:|
| opus-01 | 339 / 266 | 127% |
| opus-02 | 1168 / 619 | 189% |
| opus-03 | 941 / 566 | 166% |
| opus-04 | 890 / 533 | 167% |
| opus-05 | 489 / 308 | 159% |
| opus-06 | 450 / 290 | 155% |
| opus-07 | 487 / 252 | 194% |
| opus-08 | 603 / 465 | 130% |
| opus-09 | 350 / 312 | 112% |
| opus-10 | 345 / 278 | 124% |
| opus-11 | 468 / 450 | 104% |
| opus-12 | 985 / 615 | 160% |

- **Speed.** 146% of libopus on average and never slower. It was 149% with version 1.2.2 and 147% with the two fixes that became 1.2.3, which is within the noise between runs. The goal is 90%.
- **Short frames flatter us.** The thread of FFmpeg also passes on each packet and each block of samples, which counts more when there are many. `opus-07` has 190 packets per second. `opus-11`, with 18, shows the codec best.
- **Mono output** takes less time than stereo. It is 33% faster on average over the vectors, from 16% (`opus-09`) to 49% (`opus-12`), median of 15 runs of our own decoder. `speed` measures stereo only.
- **Memory.** 9 to 10 MiB for the whole process, FFmpeg 24 to 25.

## Correctness

All 12 vectors decode to the right samples. For stereo no sample is more than half a step of 16 bits away, and three of the vectors contain only SILK and match exactly. For mono the largest difference is 1.99 steps, and at most half a step in four vectors. SILK mixes both sides in whole numbers before it changes the sample rate, while the right output is the average of two rounded sides. `check` allows two steps.

**Mono is not the average of the stereo output.** Some streams invert the phase of one side, which cancels out in an average. A mono decoder ignores the inversion, like libopus. Up to 4508 steps lie between the two in `opus-07`. The suite has separate right outputs for mono, and `check` compares with them. The mono decoder of version 1.2.2 fails 6 of the 12 vectors in the official comparison (02, 04 and 07 to 10), so we decoded to stereo and averaged the sides until the fix.

## Lost packets and damage

- **After one lost packet** of music at 96 kbit/s, the signal-to-noise ratio against the undisturbed output is -1 dB in the gap, then 6, 11, 17 and 22 dB in the next four packets.
- **With a copy in the next packet**, lost packets of speech from a film come back 3.5 dB closer to the original at 16 kbit/s and 5.5 dB closer at 32 kbit/s than without. These are mono packets of 20 ms.
- **All speech packets have a usable copy now**, also stereo, 40 and 60 ms, and several frames in a packet. The copy covers one frame. With a synthetic voice and every fifth packet lost, that frame comes back 8 to 11 dB closer to the original than with concealment alone for one frame of 20 to 60 ms, 3 dB for 10 ms, and 4 to 5 dB for packets of two frames. Behind three lost packets the gain is 0.5 to 3.4 dB.
- **A long loss** fades to a soft noise and stays there.
- **Damage.** 4.95 million lost, cut, flipped and random packets caused no panic, no value that is not a number and no rejection of an undamaged packet. The slowest call took 3.2 ms. About 10,000 blocks after damage were louder than +18 dBFS.

# Opus decoder next to libopus

The decoder of [`wmedia_opus`](../../../../wmedia_opus/README.md), which is rusty-opus 1.2.2. The control is libopus in FFmpeg 9.1. Repeat this with [`bench.py audio dec opus`](../../../README.md#follow-the-opus-codec) on the [test vectors](../../../datasets/README.md#encoded-streams).

## Latest measurement

2026-12-26, Ryzen 7 3700X, Windows 11, one thread, stereo output, median of three rounds. Each stream repeats to at least 300 seconds. Measured before the first commit, so there is no record in a history file yet.

| Stream | Times real time, wmedia / libopus | Ratio |
|---|---:|---:|
| opus-01 | 335 / 262 | 128% |
| opus-02 | 1163 / 612 | 190% |
| opus-03 | 963 / 562 | 171% |
| opus-04 | 897 / 523 | 172% |
| opus-05 | 486 / 296 | 164% |
| opus-06 | 453 / 291 | 156% |
| opus-07 | 483 / 247 | 196% |
| opus-08 | 605 / 442 | 137% |
| opus-09 | 338 / 301 | 112% |
| opus-10 | 341 / 275 | 124% |
| opus-11 | 461 / 438 | 105% |
| opus-12 | 987 / 599 | 165% |

- **Speed.** 149% of libopus on average and never slower. The goal is 90%.
- **Short frames flatter us.** The thread of FFmpeg also passes on each packet and each block of samples, which counts more when there are many. `opus-07` has 190 packets per second. `opus-11`, with 18, shows the codec best.
- **Memory.** 9 to 10 MiB for the whole process, FFmpeg 24 to 25.

## Correctness

All 12 vectors decode to the right samples, for stereo and for mono. After rounding, no sample is more than half a step of 16 bits away. Three of the vectors contain only SILK and match exactly.

**Mono needs a detour.** The library's own mono decoder fails 6 of the 12 vectors in the official comparison (02, 04 and 07 to 10), because it hands stereo packets to a second decoder and both miss what the other one decoded. libopus passes all of them. So we always decode to stereo and average the sides. That costs time for mono streams, which is not measured separately.

## Lost packets and damage

- **After one lost packet** of music at 96 kbit/s, the signal-to-noise ratio against the undisturbed output is -1 dB in the gap, then 6, 11, 17 and 22 dB in the next four packets.
- **With a copy in the next packet**, lost packets of speech from a film come back 3.5 dB closer to the original at 16 kbit/s and 5.5 dB closer at 32 kbit/s than without. The library reads the copy only from mono packets of up to 20 ms. The concealment and the copy were not compared with libopus.
- **A long loss** fades to a soft noise and stays there.
- **Damage.** 4.95 million lost, cut, flipped and random packets caused no panic, no value that is not a number and no rejection of an undamaged packet. The slowest call took 3.2 ms. About 10,000 blocks after damage were louder than +18 dBFS.

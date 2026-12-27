# AAC decoder next to FFmpeg

The decoder of [`wmedia_audio`](../../../../wmedia_audio/README.md#decode-aac) for AAC-LC and HE-AAC. The control is FFmpeg 9.1's own `aac`. Repeat this with [`bench.py audio dec aac`](../../../README.md#follow-the-aac-decoder) on the [ISO streams](../../../datasets/README.md#encoded-streams).

## Latest measurement

2026-12-27, Ryzen 7 3700X, Windows 11, one thread, median of three rounds. Each stream repeats to at least 300 seconds. Measured before the change was committed, so there is no record in a history file yet.

| Stream | Contents | Times real time, wmedia / FFmpeg | Ratio |
|---|---|---:|---:|
| openarena-aac-48k | AAC-LC stereo, game recording | 1391 / 1288 | 108% |
| minetest-aac-44k | AAC-LC stereo, 44.1 kHz, game recording | 1618 / 1489 | 109% |
| al07_48 | AAC-LC 5.1 | 509 / 690 | 74% |
| al_sbr_cm_48_2 | HE-AAC stereo | 774 / 931 | 83% |
| al_sbr_cm_48_5.1 | HE-AAC 5.1 | 270 / 357 | 76% |
| al_sbr_ps_06 | HE-AAC v2 | 1534 / 926 | 166% |

- **Speed.** 98% of FFmpeg on average. Recordings in stereo and HE-AAC v2 are faster. AAC-LC 5.1, HE-AAC stereo and HE-AAC 5.1 miss the goal of 90% and are still 270 to 774 times faster than real time.
- **Memory.** 9 to 10 MiB for the whole process, FFmpeg 24 to 27.

### Where the time goes

Measured with timers inside the decoder on `al_sbr_cm_48_2`. The bandwidth extension takes about 70% of the time. Almost half of that is the synthesis filter bank, a quarter the analysis filter bank, and most of the rest copying the high bands and adjusting their level.

- **What helped.** Eight time slots go through the transforms side by side, and the windows run over whole time slots in one go, so the compiler uses SSE2 for both. HE-AAC became about 2.5 times as fast. The transform (radix 4 instead of 2) helps AAC-LC as well, by about a quarter.
- **What did not help.** Turning slots into rows of bands in blocks of 4×4 was slightly slower than the plain loops.
- **What is left.** The crate has no `unsafe` code and is compiled for SSE2, with four samples per instruction. Kernels in `wmedia_dsp` for AVX2 and FMA would have eight. The filter banks and the transform are the places to start.

## Correctness

`check` compares 232 ISO streams with the waves of the suite, and all pass. The limits follow the standard: the noise at most 2^-15/√12 of full scale and no sample further away than 2^-14, which is two steps of 16 bits.

- **Accuracy.** The noise is at most 0.024 steps of 16 bits, a twelfth of the limit. Apart from one stream no sample is more than 0.8 steps away.
- **One exception.** One sample of `al_sbr_cm_96_5` is 2.09 steps away. The stream has its own limit of 2.5.
- **Noise substitution.** For some bands the stream has only the level, and each decoder makes up its own noise. In `al18`, `al19` and `minetest-aac-44k` samples cannot be compared. `check` compares the energy in each octave instead and allows 0.1 dB. We are within 0.03 dB. For `minetest-aac-44k`, FFmpeg and libxaac differ from each other as much as from us, and only in frames with such noise or directly after one.
- **Not covered.** The suite's streams with 960 samples per frame, with 48 channels (`al08`) and with height speakers (`al22`) are not in the list. We refuse all of them.
- **Three streams without a right output.** `al_sbr_i_32_1_new`, `al_sbr_i_44_1_new` and `al_sbr_i_48_1_new` have no waves of their own, and those of the streams without `_new` belong to other encodes. FFmpeg reports errors from frame 200 on. libxaac decodes them, with the same result as ours, so they are not in the list.

## Damage

8.5 million packets, most of them with one to three flipped bits, caused no panic and no value that is not a number. 2.7 million were refused as damaged. AAC has no checksum by itself, so the others decode to something wrong and can be loud.

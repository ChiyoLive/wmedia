# AAC decoder next to FFmpeg

The decoder of [`wmedia_audio`](../../../../wmedia_audio/README.md#decode-aac) for AAC-LC and optional HE-AAC. The control is FFmpeg's own `aac`. Repeat this with [`bench.py audio dec aac`](../../../README.md#follow-the-aac-decoder) on the [ISO streams](../../../datasets/README.md#encoded-streams).

## AAC-LC on three CPUs

After the surround changes, all **12 of 12** points reached 90% of FFmpeg 7.1.1's native `aac` decoder. We tested the release build with HE-AAC off on 2026-12-27 (UTC), with one thread and rustc 1.100.1. Each cell gives wmedia / FFmpeg in multiples of real time and the relative speed. We took the median of three alternating rounds of at least 300 seconds after checking the output.

| Locked input | Layout | AMD EPYC 7B13, Linux | Google Axion, Linux | Apple M1, macOS (experimental) |
|---|---|---:|---:|---:|
| openarena-aac-48k | Stereo, 48 kHz | 1815 / 1345 (135.0%) | 1886 / 1228 (153.5%) | 1749 / 1517 (115.3%) |
| minetest-aac-44k | Stereo, 44.1 kHz | 2130 / 1612 (132.1%) | 2187 / 1386 (157.8%) | 1937 / 1887 (102.6%) |
| al07_48 | 5.1, 48 kHz | 728 / 611 (119.0%) | 771 / 611 (126.2%) | 758 / 713 (106.3%) |
| al21_48 | 7.1, 48 kHz | 621 / 625 (99.4%) | 642 / 535 (119.9%) | 648 / 673 (96.4%) |

The speed set supplies the first three streams. We added the short 7.1 conformance stream because repeated resets exposed a bottleneck in the original decoder. It still has the smallest margin on all three CPUs. Keep it in future comparisons and repeat the Windows measurement before drawing conclusions there.

### Audio timing on macOS

Linux used the standard harness. On M1 a separate experiment sampled the user and system CPU time of FFmpeg's named decoder thread every millisecond with `proc_pidinfo`. We used the last sample before the thread exited, which can miss its last fraction of work. The wmedia driver timed its session calls as usual. A rolling one-second load check kept the 0.8-core start and 1.0-core trial limits. The same method applies to the [Opus comparison through FFmpeg](opus.md#official-vectors-on-three-cpus). The [thread timer](../../../tools/common/threads.py) now includes this method. The figures above remain the original experiment.

## The decoder of Windows

`mf::AacDecoder` calls the decoder that comes with Windows 11 (build 26300). `bench audio dec aac check --set conformance --backend mf` gave these results on 2026-12-29.

- Windows refuses 155 of the 228 streams, nearly all because a program config element describes their channels. The rest have more than six channels.
- 67 streams match within the limits of the standard. The six streams `al_sbr_sr_*_fsaac*` have an SNR of 32 to 42 dB. The spectrum in octaves agrees with the right output within 0.01 dB there. Our decoder meets the limits on all of them.
- In `openarena-aac-48k`, which begins in the middle of a recording, only the first unit differs.
- Mono HE-AAC comes out with two equal channels if the core has 24 kHz or less. The bench compares one of them.
- Windows hides damage. Packets with random bytes or a missing end still gave sound. An empty packet was the only one that failed, and afterwards the decoder refused everything until a flush.
- Each block comes one packet late.
- One saved run on `openarena-aac-48k` decoded at 691 times real time, next to 856 for FFmpeg's own decoder. It took 1.6 ms of CPU time per second of sound, FFmpeg 3.0 ms. The memory was 20 and 24 MiB.

## AAC-LC surround on x86-64

The 39-packet `al21_48` reached only 74% of FFmpeg after the portable changes below. On a fresh GCP run the same build reached 76%. Sampling that build on the AMD EPYC 7B13 attributed 42% of the 5.1 time and 47% of the 7.1 time to the transform.

We kept two changes. First, a decoder reuses windows, FFT tables and scratch space across resets. The stream owns the overlap, window shapes and other history, so a seek still starts cleanly. This raised 7.1 from 495 to 536 times real time, but 5.1 only went from 639 to 643. Frequent resets amplify the cost of preparing the filter bank.

Second, [DCT-IV rotations](../../../../wmedia_dsp/README.md#dct-iv-rotations) process eight complex samples at a time with AVX2. The first version raised 7.1 from 535 to 622 and 5.1 from 643 to 726 in alternating runs. Processing both ends together cut the long block's final rotation from 211 ns to 166 ns and added about 1% to decoder speed. Randomized tests compare both rotations bit for bit against the scalar formulas, including unaligned inputs and signed zeros.

### Seven rounds on x86

Linux, AMD EPYC 7B13, single thread, release build with default features, FFmpeg 7.1.1. The table gives multiples of real time. We checked the ISO outputs first, then alternated seven rounds of at least 300 seconds. Only `al07_48` belongs to the speed set. The other three are extra checks from the conformance set.

| Stream | Layout | wmedia | FFmpeg | Ratio |
|---|---|---:|---:|---:|
| al05_48 | Stereo | 2155 | 1565 | 138% |
| al07_44 | 5.1 | 763 | 680 | 112% |
| al07_48 | 5.1 | 732 | 705 | 104% |
| al21_48 | 7.1 | 626 | 652 | 96% |

The Windows Ryzen measurement below still needs a fresh run. On Apple M1 the portable path initially lost 1.2–1.6% on the two 5.1 streams after moving the rotations across crates. We kept inline hints on non-x86-64 targets. In seven alternating runs against the previous portable build, stereo gained 1.0%, 5.1 lost 0.5% at 44.1 kHz and 0.6% at 48 kHz, and 7.1 gained 3.6%. These are small differences. The Mac comparison used the wmedia driver on both sides.

### Continuous decoding

To separate startup cost from steady decoding, we also generated 60 seconds of swept test tones with independent envelopes, a 55 Hz LFE channel and no perceptual noise substitution. FFmpeg encoded 48 kHz AAC-LC at 64 kbit/s per channel. Five alternating rounds used five copies of each stream. These synthetic checks are outside the locked sets.

| Layout | Before this round | After | FFmpeg with `-strict 1` | Ratio |
|---|---:|---:|---:|---:|
| 5.1 | 689 | 821 | 831 | 99% |
| 7.1 | 514 | 611 | 657 | 93% |

The generated eight-channel stream uses channel configuration 7. FFmpeg defaults to a compatibility mapping for this stream. Both wmedia builds follow the wide layout and agree with FFmpeg using `-strict 1`. Swapping the front and side pairs of the default FFmpeg output confirmed the cause. The largest sample errors against the strict output were 0.0061 (5.1) and 0.0059 (7.1) in steps of 16 bits. We kept the channel mapping and the benchmark rules unchanged.

## Earlier portable AAC-LC changes with HE-AAC off by default

The Windows measurement below put 5.1 at 74% of FFmpeg. On the original decoder, sampling `al07_48` on Linux placed 39% of the x86 samples and 43% of the Arm samples in the shared transform. Bit reading and Huffman decoding accounted for another 15–16%.

We kept the following changes in safe Rust.

- Process four rotations together and arrange the first FFT factors in the order the transform reads them. Fixed row widths allow vector loads and stores. Skip transforms of silent blocks while still emitting the previous window.
- Give each TNS filter order its own loop and scale gains by adjusting the exponent. Specializing TNS alone helped Arm much more than x86. The tests check both filter directions against the recurrence.
- Include sign counts in the Huffman lookup so the decoder can advance before it loads a tuple. This took 5.1 from about 623 to 642 times real time on x86.

### Before and after

Median times real time in alternating runs of the release driver. On GCP we ran seven rounds of 60 copies of `al07_48` and five rounds of 500 copies of `al21_48`. On the Mac we ran five rounds of at least 150 seconds each.

| Host | 5.1 before → after | Change | 7.1 before → after | Change |
|---|---:|---:|---:|---:|
| Linux, AMD EPYC 7B13 | 511 → 642 | +26% | 406 → 495 | +22% |
| Linux, Google Axion | 557 → 751 | +35% | 420 → 578 | +37% |
| macOS, Apple M1 | 539 → 818 | +52% | 430 → 664 | +54% |

Turning off HE-AAC and scaling only active channels reached 502 and 562 on the two Linux machines for 5.1. Most of the gain comes from changes to the LC decoder. The M1 stereo check on `al05_48` rose from 1645 to 2359.

### Against FFmpeg 7.1.1 on GCP

One thread, at least 300 seconds per round, after checking the reference audio. The speed set contributes `al07_48` (11 rounds). Three extra conformance streams ran for five rounds each. Each cell gives wmedia / FFmpeg in multiples of real time and the relative speed.

| Stream | Layout | EPYC | Axion |
|---|---|---:|---:|
| al07_48 | 5.1 | 642 / 686 (94%) | 754 / 626 (120%) |
| al05_48 | stereo | 1804 / 1425 (127%) | 2113 / 1385 (153%) |
| al07_44 | 5.1 | 671 / 741 (90%) | 787 / 664 (119%) |
| al21_48 | 7.1 | 494 / 669 (74%) | 574 / 547 (105%) |

At this stage the x86 5.1 margin was small. FFmpeg on `al07_48` varied from 606 to 713 across experiments, so the paired results above are better for tracking improvements. The 39-packet 7.1 stream missed 90% on x86, prompting the [surround tests](#aac-lc-surround-on-x86-64). The harness supports the FFmpeg timing comparison only on Linux and Windows.

On M1 the default build passed nine LC checks (`al00_48`, `al01_48`, `al02_48`, `al04_48`, `al05_48`, `al07_44`, `al07_48`, `al18_48`, `al21_48`). With `he_aac_dec` it also passed `al_sbr_cm_48_2` and `al_sbr_ps_06`. The full ISO results below predate this change.

## Previous Windows measurement with FFmpeg 9.1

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

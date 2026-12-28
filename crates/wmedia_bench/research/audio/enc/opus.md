# Opus encoder next to libopus

## Portable pitch correlation recheck

Working snapshot based on `7be16dc`, after removing the separate scalar implementation. The kernel still accumulates one to three remaining lags directly. The [DSP tests](../../../../wmedia_dsp/tests/opus.rs) check sample order, rounding and short buffers. The codec tests passed on all three hosts.

Three rounds per input with the stereo settings below. The two columns for each instrument compare wmedia throughput with direct libopus and the FFmpeg codec thread. All six points reached 90% of both. The game clips were outside this recheck, so keep the four-input baseline separate.

| CPU | Triangle vs libopus | Triangle vs FFmpeg | Harpsichord vs libopus | Harpsichord vs FFmpeg |
|---|---:|---:|---:|---:|
| EPYC | 97.05% | 105.29% | 98.02% | 108.00% |
| Axion | 121.44% | 131.90% | 123.25% | 130.57% |
| M1 | 107.60% | 117.95% | 104.05% | 114.15% |

## Dual speed baseline

The [baseline](../../README.md#dual-speed-baseline) separates the two instruments and the two game clips used in the [earlier study](#low-delay-stereo-on-three-cpus). A fast clip can otherwise hide a slow one. The locked inputs are `triangle-roll` and `harpsichord`. The two local WAV files are the same first 30 seconds of `openarena-aac-48k` and `minetest-aac-44k` decoded for the [AAC-LC measurements](aac.md#stereo-speed-on-three-cpus). The game audio had already been compressed, so we use it only for speed.

All three programs used one thread, 48 kHz stereo, restricted low delay, 20 ms packets, constrained VBR at 96 kbit/s and complexity 10. Each round repeats the input to at least 300 seconds. We [time](../../../README.md#follow-the-opus-codec) wmedia session calls, direct `opus_encode_float` calls to libopus 1.6.1 and the named libopus encoder thread in FFmpeg. The packet count includes the drain.

**Freeze the PCM before comparing hosts.** Decoding the same AAC excerpts separately gave different floating-point samples. The largest difference between the original Mac and EPYC files was 0.00000036. We distributed the float WAV files prepared on EPYC, repeated both Axion game measurements and excluded the locally decoded copies from the comparison. These are the SHA-256 values of the 30 seconds of interleaved little-endian f32 samples after conversion by `--file`.

| Input | PCM SHA-256 |
|---|---|
| `openarena` | `7c7c822fa262640259cf40746d5d4ac753c7c6b5db0a227accc9255457363081` |
| `minetest` | `f371f2c7fd388718150ca2cc008c7bf5734b6681bf29dc649ff7c6698b4fd4ad` |

**Eleven of twelve points reached both targets.** All three programs produced 96.41 kbit/s to two decimal places on every input. Each speed is a multiple of real time. Bold marks a ratio below 90%.

| Host | Input | × real time, wmedia / libopus / FFmpeg | vs libopus / vs FFmpeg |
|---|---|---:|---:|
| EPYC | `triangle-roll` | 160.6 / 169.0 / 154.3 | 95.0% / 104.1% |
| EPYC | `harpsichord` | 167.2 / 175.3 / 158.3 | 95.4% / 105.6% |
| EPYC | `openarena` | 141.9 / 154.3 / 139.6 | 92.0% / 101.6% |
| EPYC | `minetest` | 131.4 / 147.3 / 133.8 | **89.2%** / 98.2% |
| Axion | `triangle-roll` | 179.2 / 162.5 / 149.1 | 110.3% / 120.2% |
| Axion | `harpsichord` | 185.3 / 165.2 / 152.3 | 112.1% / 121.7% |
| Axion | `openarena` | 161.0 / 153.4 / 141.8 | 104.9% / 113.5% |
| Axion | `minetest` | 150.3 / 142.1 / 132.1 | 105.7% / 113.7% |
| M1 | `triangle-roll` | 180.2 / 179.4 / 163.0 | 100.5% / 110.6% |
| M1 | `harpsichord` | 176.7 / 183.2 / 166.2 | 96.5% / 106.3% |
| M1 | `openarena` | 157.0 / 164.9 / 149.2 | 95.2% / 105.2% |
| M1 | `minetest` | 142.8 / 153.8 / 135.8 | 92.9% / 105.2% |

Minetest on EPYC was close to the line. The earlier three-round run reached 90.01% of direct libopus. Its independent six-round check reached 89.43%. The baseline reached 89.21% and the six-round repeat 89.40%. Keep it as a miss and compare the clips separately in future work. Voice, the audio preset and encoder quality require other measurements.

## Low-delay stereo on three CPUs

On 2026-12-27 (UTC) we timed the in-tree encoder against direct calls to `opus_encode_float` on the [same two combined inputs as AAC-LC](aac.md#stereo-speed-on-three-cpus). Both encoders used 48 kHz stereo, restricted low delay, 20 ms packets, constrained VBR at 96 kbit/s and complexity 10. Both produced 96.41 kbit/s including the drain on each input.

| Host and libopus version | Instruments | Games |
|---|---:|---:|
| AMD EPYC 7B13, Linux, 1.4 | 161.2 / 161.1 (100.0%) | 135.4 / 140.0 (96.7%) |
| Google Axion, Linux, 1.4 | 180.3 / 161.4 (111.8%) | 155.4 / 144.4 (107.6%) |
| Apple M1, macOS, 1.5.2 | 176.8 / 169.0 (104.6%) | 147.2 / 146.7 (100.3%) |

Each cell gives wmedia / libopus in multiples of real time and the ratio. We used one thread, rustc 1.100.1 in release mode and the median of three alternating rounds with at least 300 seconds of PCM per round. We timed session calls and library calls with input already in memory. All six points reached 90%. Prioritize the [decoder gaps on Arm](../dec/opus.md#official-vectors-on-three-cpus) before further low-delay encoder work. Voice and audio presets need separate measurements.

The measurements above used a standalone C timer. The [harness](../../../README.md#follow-the-opus-codec) now times the same library calls in a separate Rust program alongside FFmpeg. The dual measurements start a new series.

## Pitch correlation on SER6 Pro

On 2026-12-28 we compared the previous 16/8/4/1 lag loop with [the new kernel](../../../../wmedia_dsp/README.md#opus-pitch-correlation) on a Ryzen 7 6800H running Windows. Both builds used rustc 1.100.1, release, thin LTO and one codegen unit. AVX2 was detected. The [session timer](../../../README.md#measure-a-call) ran on one logical processor with 48 kHz input, 20 ms packets, constrained VBR and complexity 10. We repeated the locked stereo clips and a local recording of synthesized Mandarin and English speech. File I/O and scoring were outside the timer.

We alternated build order within each input and rotated inputs across rounds. The first run used 12 pairs of 300 seconds each. After restoring grouped sums on targets without SIMD and adjusting the short-input path, we repeated six pairs of 100 seconds each. Both runs used the same original build. Speeds are medians in multiples of real time for the repeat. Changes are medians of the paired throughput ratios.

| Input and target in kbit/s | Before | After | Repeat | First run |
|---|---:|---:|---:|---:|
| Mono VoIP, SILK 12 | 151.7 | 152.2 | +0.42% | +0.70% |
| Mono VoIP, Hybrid 24 | 133.5 | 134.0 | +0.31% | +0.63% |
| Mono VoIP, 24 with FEC and 10% estimated loss | 113.6 | 113.8 | +0.32% | +0.79% |
| Stereo audio, `harpsichord` 128 | 191.8 | 196.3 | +2.44% | +1.98% |
| Stereo low delay, `triangle-roll` 96 | 202.8 | 207.7 | +2.33% | +1.75% |

In 18 alternating pairs with both kernels in one executable, the 240-sample, 244-lag CELT search fell from 3,157 to 1,588 ns. The 40-sample, 65-lag SILK search fell from 170 to 100 ns. This accounts for only part of frame time. All six [decode cases](../dec/opus.md#pitch-correlation-on-ser6-pro) produced byte-identical packets and final ranges across builds. These measurements compare two wmedia builds. The [dual speed baseline](#dual-speed-baseline) remains separate.

## Speech and low delay in the in-tree codec

[Choose the application](../../../../wmedia_opus/README.md#choose-an-encoder) before comparing rates. Voice and audio need 312 samples of pre-skip at 48 kHz. The original constructor uses CELT with 120 samples. Compare at equal **actual** rate as well as equal **target** rate. Include the drain when counting bytes. The [harness](../../../README.md#measure-a-call) documents the separate voice measurements.

Exploratory run on 2026-12-27, Windows, SER6 Pro (Ryzen 7 6800H), 20 ms, complexity 10, constrained VBR, no DTX or FEC. The input was 60 seconds of local synthetic speech in Mandarin and English at 22.05 kHz, resampled to 48 kHz and high-pass filtered at 30 Hz. These clips are outside the development set. SNR uses the declared delay. The short-time objective intelligibility measure ([STOI](https://sps.ewi.tudelft.nl/pubs/Taal2011_1.pdf), pystoi 0.4.1) uses the same alignment. It estimates speech intelligibility and does not measure listener preference.

| Mono target in kbit/s | Payload in kbit/s | PCM16 ratio | SNR in dB | STOI | Encode speed, wmedia / libopus |
|---:|---:|---:|---:|---:|---:|
| 16 | 15.293 | 50.22 | 6.402 | 0.98593 | 133 / 130 |
| 24 | 22.012 | 34.89 | 6.625 | 0.99264 | 131 / 128 |
| 32 | 29.033 | 26.45 | 6.709 | 0.99539 | 130 / 127 |

The direct libopus 1.6.1 round trip gives the same figures to the precision shown for payload, ratio, SNR and STOI. Speed is a multiple of real time, median of five alternating runs pinned to one logical processor, 300 seconds per run. The timing includes the wmedia session calls and their copies. The control times calls to the optimized C library with interleaved buffers. Input preparation and file I/O are outside both timers. This differs from the FFmpeg process measurement below.

At 96 kbit/s low delay on stereo speech (one language per channel), wmedia encoded at 220 times real time, direct libopus at 221 and the old encoder at 275. At matched payload near 96 kbit/s, SNR was 19.12, 19.15 and 20.28 dB respectively. The ear model gave transient noise of −12.94, −13.01 and −10.73 dB respectively. Lower noise is better. On the synthetic attacks from the harness, saving constrained-VBR bytes during digital silence and spending them on the next attack reduced transient noise to −16.82 dB against −13.70 for the old encoder at the same actual rate. Keep both tests. Quiet speech and exact digital silence require different treatment.

## Historical baseline at 9c62a95

The following sections describe the earlier dependency-based encoder at complexity 10. Its control used libopus through FFmpeg 9.1 at the same complexity. The restrictions on low bitrates below applied to that implementation.

2026-12-26, Ryzen 7 3700X, Windows 11, the six development [sound clips](../../../datasets/README.md#sound-clips), 110 seconds. Measured before the first commit, so there is no record in a history file yet.

**Speed** at 96 kbit/s, stereo, 20 ms, one thread, median of three rounds: 215 times real time next to 147, which is 147%. The whole process takes 9 MiB, FFmpeg 23.

**Noise** in decibels from the ear model, means over the clips. Lower is better. libopus decodes both.

| Target | Encoder | Actual kbit/s | Total | Typical frame | Worst 5% | Disturbed frames | Transients |
|---:|---|---:|---:|---:|---:|---:|---:|
| 64 | wmedia | 64.7 | -7.5 | -8.2 | -4.9 | 51.7% | -8.0 |
| | libopus | 70.5 | **-8.5** | **-9.0** | **-6.0** | **41.5%** | **-9.4** |
| 96 | wmedia | 96.8 | -11.0 | -11.5 | -8.5 | 23.4% | -11.1 |
| | libopus | 105.0 | **-11.9** | **-12.4** | **-9.7** | **15.1%** | **-12.6** |
| 128 | wmedia | 128.8 | -13.3 | -13.8 | -10.5 | 20.0% | -13.2 |
| | libopus | 138.2 | **-14.7** | **-15.1** | **-12.2** | **4.6%** | **-15.1** |

Typical frame of each clip, wmedia / libopus:

| Clip | 64 | 96 | 128 |
|---|---:|---:|---:|
| bunny-sound | -7.1 / -7.5 | -9.9 / -10.0 | -12.3 / -12.5 |
| flag-nebula | -7.0 / -7.3 | -9.4 / -9.7 | -11.7 / -12.0 |
| goldberg-piano | -9.6 / -11.2 | -13.6 / -15.4 | -16.7 / -18.1 |
| harpsichord | -15.3 / -13.7 | -17.5 / -16.5 | -20.0 / -19.0 |
| sintel-sound | -8.8 / -8.3 | -12.2 / -11.2 | -15.0 / -13.9 |
| triangle-roll | -1.1 / -5.8 | -6.5 / -11.4 | -7.3 / -15.0 |

- **Where the difference comes from.** Our rate is nearly constant. libopus spends between 83 and 152 kbit/s at a target of 96, depending on the clip, and is 7% to 9% above the target on average. It gives the difficult `triangle-roll` far more bits.
- **At the same actual bitrate** both are about equal. In an earlier trial, where libopus got the target that led to our bitrate for each clip, we were 0.4 to 0.6 dB better in total.
- **What this means.** Content with many high partials, such as `triangle-roll`, needs a higher target than with libopus. The old encoder left little room for redistributing bits over time.

### Delay and range of bitrates

A decoder returns the input 120 samples late, found by shifting the output until it fits the input best. libopus needs 312. This holds only for packets of CELT:

| Target | Packets | Delay in samples |
|---|---|---:|
| 6 to 8 kbit/s | SILK | 350 mono, 395 stereo |
| 16 to 40 mono, 16 to 28 stereo | Mostly CELT with some hybrid | 119 to 120 |
| From 48 mono, from 32 stereo | CELT | 120 |

The encoder changes the mode when it hears speech, so these limits depend on the content. From 64 kbit/s all tested content stays in CELT, including a synthetic voice, and lower targets are refused.

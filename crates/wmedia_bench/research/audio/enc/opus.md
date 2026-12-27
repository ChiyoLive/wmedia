# Opus encoder next to libopus

## Speech and low delay in the in-tree codec

[Choose the application](../../../../wmedia_opus/README.md#choose-an-encoder) before comparing rates. Voice and audio need 312 samples of pre-skip at 48 kHz. The original constructor uses CELT with 120 samples. Compare at equal **actual** rate as well as equal **target** rate. Include the drain when counting bytes. The [harness](../../../README.md#follow-the-opus-codec) documents both the regular FFmpeg tests and the separate voice measurements.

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

# Opus encoder next to libopus

The encoder of [`wmedia_opus`](../../../../wmedia_opus/README.md), which is rusty-opus 1.2.3 at complexity 10. The control is libopus in FFmpeg 9.1 with its defaults, also complexity 10. Repeat this with [`bench.py audio enc opus`](../../../README.md#follow-the-opus-codec).

## Latest measurement

2026-12-26, Ryzen 7 3700X, Windows 11, the six development [sound clips](../../../datasets/README.md#sound-clips), 110 seconds. Measured with version 1.2.2 before the first commit, so there is no record in a history file yet. The encoder is the same in 1.2.3, and the speed was 146% there on 2026-12-27.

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
- **What this means.** Content with many high partials, such as `triangle-roll`, needs a higher target than with libopus. A better distribution of bits over time would close the gap, and has to come from rusty-opus.

## Delay and range of bitrates

A decoder returns the input 120 samples late, found by shifting the output until it fits the input best. libopus needs 312. This holds only for packets of CELT:

| Target | Packets | Delay in samples |
|---|---|---:|
| 6 to 8 kbit/s | SILK | 350 mono, 395 stereo |
| 16 to 40 mono, 16 to 28 stereo | Mostly CELT with some hybrid | 119 to 120 |
| From 48 mono, from 32 stereo | CELT | 120 |

The encoder changes the mode when it hears speech, so these limits depend on the content. From 64 kbit/s all tested content stays in CELT, including a synthetic voice, and lower targets are refused.

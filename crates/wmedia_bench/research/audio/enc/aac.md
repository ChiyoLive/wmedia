# AAC-LC against other encoders

## Stereo speed on three CPUs

On 2026-12-27 (UTC) both inputs reached 90% of FFmpeg 7.1.1's own `aac` encoder on each CPU. The closest result was 98.2% on EPYC with the instruments. We used a single thread, rustc 1.100.1 in release mode, 48 kHz stereo and 128 kbit/s. Each cell gives wmedia / FFmpeg in multiples of real time and the ratio calculated before rounding.

| Combined input | AMD EPYC 7B13, Linux | Google Axion, Linux | Apple M1, macOS |
|---|---:|---:|---:|
| Instruments | 70.81 / 72.12 (98.2%) | 87.23 / 67.87 (128.5%) | 93.73 / 88.11 (106.4%) |
| Games | 70 / 39 (180%) | 85 / 41 (209%) | 91 / 46 (196%) |

We concatenated the two development clips `triangle-roll` and `harpsichord` and ran five alternating rounds. For the second input we decoded `openarena-aac-48k` and `minetest-aac-44k` to 48 kHz stereo, took the first 30 seconds of each and ran three alternating rounds. The [harness](../../../README.md#follow-the-aac-encoder) subtracts the median time for one copy from that for five. The local game runs retained only the rounded report values.

Keep the inputs separate. FFmpeg's speed varied considerably between them. The game audio had already been compressed, so we used it only for speed. The quality results below still refer to the earlier Windows test.

## Windows speed and quality

2026-12-26, commit 7823a549ac, Ryzen 7 3700X, Windows 11, next to FFmpeg 9.1's own `aac`. Measured with the earlier `aac.py` driver. Use [`bench.py audio enc aac`](../../../README.md#follow-the-aac-encoder). [results.csv](results.csv) preserves the measurements below. The noise values are means over all eleven [sound clips](../../../datasets/README.md#sound-clips) and the synthetic one, in decibels, and lower is better. All 36 streams decode without a warning and to the right length.

| Target | Encoder | Actual kbit/s | Total | Typical frame | Worst 5% | Disturbed frames | Transients |
|---:|---|---:|---:|---:|---:|---:|---:|
| 96 | wmedia | 96.2 | **-11.9** | **-13.2** | **-8.8** | **14.7%** | **-11.7** |
| | FFmpeg | 97.3 | -10.2 | -11.2 | -7.5 | 36.7% | -10.0 |
| 128 | wmedia | 125.8 | **-14.8** | **-16.2** | **-12.0** | **3.2%** | **-14.5** |
| | FFmpeg | 128.4 | -13.7 | -14.7 | -10.7 | 7.0% | -13.0 |
| 192 | wmedia | 182.9 | **-19.2** | **-20.6** | **-16.7** | 0.2% | **-19.1** |
| | FFmpeg | 190.4 | -18.2 | -19.5 | -15.0 | 0.2% | -17.4 |

- **Noise.** Unchanged since the first measurement below. In a typical frame FFmpeg is ahead only at 192 kbit/s, on `harpsichord` by 0.1 dB and on the synthetic clip by 1.6 dB. Both clips need fewer bits than the target. On `harpsichord` we use 134 kbit/s and FFmpeg 196.
- **Speed.** 54 times real time on one thread at 128 kbit/s, 106% of FFmpeg's 51. A second of sound takes 18.4 ms of CPU time, FFmpeg needs 20.6 ms. This leaves out the start.
- **Memory.** 9 MiB for the whole process, FFmpeg needs 23 MiB.

## The encoder of Windows through our interface

`mf::AacEncoder` calls the same encoder as FFmpeg's `aac_mf`. `bench audio enc aac check --backend mf` passes at 96, 128 and 192 kbit/s: FFmpeg decodes the streams without a warning, and to the right length with 1024 samples in front of the sound. One saved run on `triangle-roll` at 128 kbit/s was as fast as `aac_mf`, at 94 times real time. The noise of `aac_mf` is in the tables below.

The encoder takes 44.1 and 48 kHz with one, two or six channels, and only four bitrates for each number of channels. It refused 32 kHz, three channels and 224 kbit/s.

## First measurement

Measured on 2026-12-23 with `tools/audio/enc/aac.py` on a Ryzen 7 3700X under Windows 11, FFmpeg 9.1. `aac` is FFmpeg's own encoder, `aac_mf` the one in Windows Media Foundation. fdk-aac was not available in this build.

### Fresh clips from the shared corpus

Six `dev` and five `validation` [sound clips](../../../datasets/README.md#sound-clips), 10 or 20 seconds each, all from lossless sources. The encoder was finished before these clips were chosen, and nothing was changed afterwards. The numbers are means over the clips, without the synthetic one. Noise-to-mask ratios are in decibels and lower is better.

| Split | Target | Encoder | Actual kbit/s | Total | Typical frame | Worst 5% | Disturbed frames | Transients |
|---|---:|---|---:|---:|---:|---:|---:|---:|
| dev | 96 | wmedia | 95.9 | **-12.3** | **-13.1** | **-9.3** | **16.6%** | **-12.3** |
| | | aac | 99.0 | -10.2 | -11.1 | -7.3 | 38.3% | -10.9 |
| | | aac_mf | 98.8 | -10.1 | -10.6 | -7.6 | 38.7% | -10.8 |
| | 128 | wmedia | 125.1 | **-15.2** | **-16.0** | **-12.2** | **5.2%** | **-14.6** |
| | | aac | 131.0 | -13.5 | -14.4 | -10.5 | 10.1% | -13.8 |
| | | aac_mf | 130.8 | -13.2 | -13.7 | -10.4 | 12.2% | -13.3 |
| | 192 | wmedia | 180.9 | **-19.7** | **-20.4** | **-17.0** | 0.1% | **-19.6** |
| | | aac | 195.1 | -18.3 | -19.2 | -15.0 | 0.2% | -18.5 |
| | | aac_mf | 194.8 | -18.7 | -19.3 | -15.8 | **0.0%** | -18.5 |
| validation | 96 | wmedia | 99.0 | **-10.7** | **-11.1** | **-8.0** | **14.4%** | **-11.1** |
| | | aac | 99.3 | -9.4 | -9.8 | -7.1 | 38.7% | -9.9 |
| | | aac_mf | 98.9 | -9.5 | -9.8 | -7.3 | 37.0% | -10.1 |
| | 128 | wmedia | 130.9 | **-13.9** | **-14.3** | **-11.6** | **0.9%** | **-14.4** |
| | | aac | 131.2 | -12.5 | -12.9 | -10.1 | 4.6% | -12.8 |
| | | aac_mf | 130.9 | -12.3 | -12.7 | -10.0 | 11.3% | -12.8 |
| | 192 | wmedia | 193.7 | **-18.5** | **-19.0** | **-16.1** | **0.0%** | **-19.2** |
| | | aac | 195.1 | -16.9 | -17.5 | -14.4 | 0.3% | -17.2 |
| | | aac_mf | 194.9 | -17.6 | -18.2 | -14.6 | 0.3% | -17.8 |

At 128 kbit/s wmedia is ahead on every clip:

| Clip | Typical: wmedia | aac | aac_mf | Worst 5%: wmedia | aac | aac_mf |
|---|---:|---:|---:|---:|---:|---:|
| sintel-sound | -14.5 | -12.9 | -13.6 | -11.0 | -9.9 | -10.0 |
| bunny-sound | -12.1 | -10.9 | -11.0 | -10.0 | -8.5 | -8.9 |
| goldberg-piano | -17.6 | -14.9 | -14.4 | -15.9 | -12.2 | -12.2 |
| flag-nebula | -11.2 | -10.6 | -10.2 | -8.7 | -8.0 | -7.9 |
| triangle-roll | -16.4 | -14.5 | -14.6 | -13.1 | -11.4 | -11.1 |
| harpsichord | -24.0 | -22.6 | -18.3 | -14.5 | -13.1 | -12.1 |
| tears-sound | -12.7 | -11.8 | -11.6 | -9.6 | -8.3 | -8.4 |
| beethoven-quartet | -17.6 | -15.2 | -15.6 | -15.5 | -12.1 | -12.7 |
| los-polacos | -13.0 | -12.5 | -12.5 | -11.4 | -10.9 | -10.8 |
| tears-dialogue | -15.5 | -14.0 | -14.1 | -10.7 | -9.7 | -10.0 |
| tambourine-roll | -12.6 | -11.1 | -9.9 | -10.9 | -9.4 | -8.2 |

- The lead over the better of the two others in a typical frame is 1.6 dB in dev and 1.4 dB in validation at 128 kbit/s. The lead is smallest in dense, loud material: about 0.5 dB in `los-polacos` and `flag-nebula`, about 1 dB in the loud film scenes.
- At 192 kbit/s `aac_mf` has a slightly lower total on five of the eleven clips, by 0.15 to 0.35 dB. wmedia also uses its full rate on all five. The means favour wmedia because of the solo instruments and the quartet.
- At 96 kbit/s all three leave audible noise in a noticeable share of frames.
- Whole-program speed on a 20-second clip was 55 to 79 times real time for wmedia, 39 to 51 for `aac` and 78 to 82 for `aac_mf`.

Actual rates include ADTS headers. wmedia spends less than the target on solo instruments that need fewer bits.

### Clips used for tuning

Seven clips of 12 to 30 seconds, 48 kHz stereo: one song, three pieces of narration over music, one game capture, system sounds and the synthetic clip. The numbers are means over the clips.

| Target | Encoder | Actual kbit/s | Total | Typical frame | Worst 5% | Disturbed frames | Transients | × realtime |
|---:|---|---:|---:|---:|---:|---:|---:|---:|
| 96 | wmedia | 95.3 | **-14.6** | **-16.5** | **-11.0** | **2.2%** | **-13.2** | 58 |
| | aac | 95.3 | -13.0 | -14.6 | -9.8 | 6.6% | -10.3 | 54 |
| | aac_mf | 98.8 | -13.6 | -14.9 | -10.3 | 5.7% | -13.0 | **99** |
| 128 | wmedia | 124.7 | **-18.0** | **-20.2** | **-14.4** | **0.7%** | **-17.1** | 68 |
| | aac | 125.1 | -16.9 | -18.8 | -12.9 | 1.4% | -14.3 | 52 |
| | aac_mf | 130.8 | -17.2 | -18.4 | -13.6 | 1.7% | -16.3 | **100** |
| 192 | wmedia | 180.5 | -23.6 | **-26.1** | **-20.6** | 0.3% | -22.6 | 97 |
| | aac | 185.1 | -22.1 | -25.5 | -17.3 | 0.6% | -19.7 | 50 |
| | aac_mf | 194.8 | **-24.6** | -26.0 | -20.4 | **0.1%** | **-23.5** | **108** |

Actual rates differ because wmedia and `aac` do not pad quiet passages. `aac_mf` always fills its rate, which helps it at 192 kbit/s.

## What this does not show

- No listening test and no PEAQ or ViSQOL score. The ear model is our own code and only follows parts of BS.1387.
- wmedia was tuned with this model and the others were not. Fresh clips remove the bias towards the clips, but not the bias towards the model.
- The tuning clips were mostly lossy already, and the margins on them are optimistic.
- Eleven clips are few. There is no lossless game recording and no mono speech.
- The speeds of the first measurement include program start and file access.

## What helped

- **Search over scalefactors.** Every band is quantized at each useful step size once. A shortest path over the bands then weighs measured bits, noise and the cost of scalefactor differences. Trying another quality repeats only the path.
- **A lower threshold in quiet.** The model of libxaac assumed more masking above 10 kHz than the ear model does, and left audible noise there. Lowering it was the largest single gain, about 3 dB.
- **Mid/side stereo.** Choosing it by estimated bits is worth about 4 dB on these clips.
- **Block switching** gains about 2.5 dB on transients. Noise shaping (TNS) gains less than 1 dB there and costs a little on plucked strings, so it needs a clear prediction gain.
- **A little white noise in the TNS analysis.** Without it, isolated clicks produced filters with extreme coefficients and the decoder overflowed.

The largest remaining weakness is a loud click after digital silence. Such a frame reaches the size limit of the format.

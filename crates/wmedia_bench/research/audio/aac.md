# AAC-LC against other encoders

Measured on 2026-12-23 with `tools/audio/aac.py` on a Ryzen 7 3700X under Windows 11, FFmpeg 9.1. `aac` is FFmpeg's own encoder, `aac_mf` the one in Windows Media Foundation. fdk-aac was not available in this build.

Seven clips of 12 to 30 seconds, 48 kHz stereo: one song, three pieces of narration over music, one game capture, system sounds and the synthetic clip. The numbers are means over the clips. Noise-to-mask ratios are in decibels and lower is better.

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

Actual rates include ADTS headers and differ because wmedia and `aac` do not pad quiet passages. `aac_mf` always fills its rate, which helps it at 192 kbit/s.

## What this does not show

- No listening test and no PEAQ or ViSQOL score. The ear model is our own code and only follows parts of BS.1387.
- The encoder's thresholds, bandwidth and decisions were tuned with this model on these clips, so the margin over the others is optimistic. Fresh clips are needed for a fair result.
- Six of the seven clips came from files that were lossy already.
- Speed includes program start and file access.

## What helped

- **Search over scalefactors.** Every band is quantized at each useful step size once. A shortest path over the bands then weighs measured bits, noise and the cost of scalefactor differences. Trying another quality repeats only the path.
- **A lower threshold in quiet.** The model of libxaac assumed more masking above 10 kHz than the ear model does, and left audible noise there. Lowering it was the largest single gain, about 3 dB.
- **Mid/side stereo.** Choosing it by estimated bits is worth about 4 dB on these clips.
- **Block switching** gains about 2.5 dB on transients. Noise shaping (TNS) gains less than 1 dB there and costs a little on plucked strings, so it needs a clear prediction gain.
- **A little white noise in the TNS analysis.** Without it, isolated clicks produced filters with extreme coefficients and the decoder overflowed.

The largest remaining weakness is a loud click after digital silence. Such a frame reaches the size limit of the format.

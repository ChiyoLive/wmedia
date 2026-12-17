# Spatial prediction inside P pictures

On the [four-slice ZeroLatency track](refresh.md) the weakest moving inputs rarely got a spatial prediction. The table shows the percentage of P-picture macroblocks coded intra or skipped. Each cell gives **OpenH264 2.7.0 / wmedia at `30f00ee`**. The headings use nominal Mbps. Both controls use the locked input, native frame rate, GOP of 60 and immediate output.

| Clip | Intra at 4 | Skip at 4 | Intra at 16 | Skip at 16 |
|---|---:|---:|---:|---:|
| ananta | 4.9 / 0.8 | 78.8 / 69.6 | 3.9 / 1.2 | 54.3 / 42.0 |
| camera1080 | 20.4 / 0.3 | 61.7 / 65.7 | 18.9 / 4.8 | 25.0 / 22.8 |
| cdef-dance | 3.1 / 0.2 | 85.8 / 82.2 | 2.4 / 1.2 | 76.2 / 70.7 |
| dream-1080 | 56.4 / 7.3 | 38.9 / 59.0 | 58.2 / 23.0 | 24.6 / 28.0 |
| exvs | 29.2 / 1.4 | 62.3 / 76.6 | 23.6 / 9.4 | 56.8 / 52.8 |
| freedoom | 33.8 / 0.5 | 55.3 / 69.4 | 23.2 / 9.1 | 32.3 / 41.2 |
| game1080 | 8.4 / 0.9 | 79.1 / 76.0 | 9.7 / 1.8 | 55.6 / 51.5 |
| shaka-apex | 29.8 / 0.6 | 60.8 / 70.5 | 27.1 / 7.6 | 37.6 / 38.0 |
| shaka-driving | 25.2 / 0.7 | 64.1 / 71.8 | 24.8 / 9.2 | 42.4 / 42.7 |
| zero-ad | 7.8 / 1.4 | 86.3 / 90.1 | 7.3 / 4.2 | 83.9 / 76.5 |

The [decoder check](protocol.md#p-picture-modes-on-the-four-slice-track) covered 4,320 pictures per encoder at these two targets. Candidate intra and skip counts agreed on every picture. This diagnostic excludes I pictures from the percentages and uses the same complete verified streams as the quality comparison. The two long gaming sequences contribute 590 P pictures each per point, the rest contribute 118. These ten development and regression clips were selected for diagnosis.

On EXVS at 4 Mbps the reference spends more than its one-second credit. The two encoders actually emit 6.37 and 5.24 Mbps. Comparing picture quality at the requested target would conflate allocation with prediction efficiency. Use the complete measured-rate curves for decisions.

[OpenH264](https://github.com/cisco/openh264/blob/v2.7.0/codec/encoder/core/src/svc_base_layer_md.cpp#L1827-L1849) and [rusty_h264](https://github.com/Remade-With-Rust/rusty_h264/blob/bc2f54e0f22ec516864c21c0177a8d426b225a89/crates/rusty_h264-encoder/src/mb16.rs#L7664-L7678) both compare a 16×16 spatial candidate against inter prediction. In our Baseline search the threshold for the expensive directional search also removes cheap spatial candidates. A direct experiment can reuse the existing estimate of spatial activity from four local means before that threshold. Test the resulting streams, including on game1080 and Ananta where wmedia already meets the quality limits despite using little intra prediction.

The [spatial probe experiment](spatial.md) measures this change across all 31 regression and development clips.

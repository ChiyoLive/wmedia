# Recording tool sensitivity

[Recording controls](dev2.md) · [Temporal allocation and motion hints](dependencies.md) · [P-picture quantization](trellis.md) · [Measurement protocol](../tracks_protocol.md)

Which tools deserve a separate experiment in wmedia? On this ten-clip development screen, disabling macroblock-tree allocation raised the rate required to match SSIM on every clip. Simplifying motion estimation hurt all three medians. Disabling weighted prediction had a small median effect. The first two findings justify investigating reference quality and motion search together. The available gains in wmedia still have to be measured independently.

## Method

Compare x264 CLI 0.164.3108 31e19f9 against its own fixed Recording controls. Use the [locked windows](../../datasets/README.md) for `camera1080`, `game1080`, `dream-590`, `cdef-dance`, `ananta`, `exvs`, `ikiru`, `zero-ad`, `manifold-garden` and `screen720`. Repeating the unmodified command reproduced all eight control hashes on the first two clips.

For each row, insert the listed switches immediately before `--profile` in the [Recording reference command](../../tools/tracks.py). Keep medium, CRF 22/27/32/37, High profile, four threads, maximum key interval 60 and the original input geometry, frame count and frame rate. Decode each of the 400 changed bitstreams with the quality verifier. Compare four-point curves at actual stream bitrates using `track_bd --full-precision`. All 300 metric curves were evaluable.

## Median BD-rate versus unmodified medium

A positive value means higher rate at equal quality. Parentheses count how many of the ten clips needed more bits. Each clip has equal weight. These are diagnostic runs and leave the track controls unchanged.

| Additional switches | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| `--no-mbtree` | +12.91% (10) | +12.83% (10) | +10.64% (9) |
| `--no-deblock` | +5.79% (9) | +11.79% (9) | +0.07% (5) |
| `--me dia --subme 2` | +4.57% (8) | +6.70% (8) | +7.21% (7) |
| `--ref 2 --bframes 1 --b-pyramid none` | +4.98% (8) | +6.27% (8) | +3.83% (8) |
| `--partitions none` | +4.95% (10) | +5.07% (10) | +3.20% (10) |
| `--aq-mode 0` | −8.60% (0) | +2.82% (6) | −8.83% (0) |
| `--ref 1` | +2.05% (10) | +1.75% (10) | +1.29% (9) |
| `--weightp 0 --no-weightb` | +0.41% (8) | +0.33% (7) | +0.06% (7) |
| `--trellis 0` | +1.38% (9) | −0.43% (3) | +9.29% (10) |
| Combined restrictions below | +14.42% (10) | +14.57% (10) | +22.25% (10) |

The combined command adds `--ref 2 --bframes 1 --b-pyramid none --weightp 0 --no-weightb --me dia --subme 2 --trellis 0`. Switches interact and can change other coding decisions. Adding the individual medians would miss those interactions. The AQ and trellis rows also show why ranking candidates on one metric can reverse the decision on another. No timing or release claim follows from this screen.

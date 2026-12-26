# VP9 decoder on a GPU

The decoder of [`wmedia_hw`](../../../../wmedia_hw/README.md#vp9) for 4:2:0 chroma with 8 and 10 bits. There is none in software yet. Check it with [`bench.py video dec vp9`](../../../README.md#follow-the-decoders).

## Speed

Not measured yet. The [streams](../../../datasets/README.md#encoded-streams) of libvpx are small and short, so they only test correctness.

## Correctness

2026-12-26, RTX 3060 with driver 610.88. Of the 314 streams of libvpx 233 match in every sample through Direct3D 12 and Direct3D 11. The other 81 are refused:

| Streams | Reason |
|---|---|
| 71 | A side has fewer than 128 pixels. Five of them become that small only in the middle |
| 9 | 4:2:2, 4:4:0 or 4:4:4 |
| 1 | 12 bits |

The only stream with 10 bits and 4:2:0 is too small for the GPU. Two others were made with FFmpeg and libvpx from a clip with 10 bits, 150 pictures of 1280×720 and 40 of 854×480 with two columns of tiles. Both match what libvpx decodes.

Damaged copies of all streams with one seed neither crash nor hang, and the device stays alive.

## What the driver does not tell

- **The state is in the decoder.** VP9 passes probabilities, a map of segments and motion vectors from picture to picture. DXVA has no field for them. NVIDIA's driver keeps them in the decoder of Direct3D 11 and in the decoder heap of Direct3D 12. A new one after a change of the size begins with the default probabilities, and all following pictures are wrong.
- **One heap for all pictures.** For Direct3D 12 the driver does not declare that the size may change without a keyframe. A call with references of different heaps then fails. With a single heap for the largest size it works, and all streams that change the size match.
- **Memory.** A heap or decoder for 4096×4096 takes about 10 MiB more than one for 1080p, and for 8192×8192 about 42 MiB more. The library starts with the first and only takes the second if a side is longer.
- **Order of the references.** DXVA lets the reference map have any order. The driver takes the coded sizes of the three references from the first three places of the map. If they are elsewhere and have different sizes, the prediction is scaled wrongly. The library puts the references first.
- **Odd sizes.** Textures with chroma need even sizes, so a picture of 1079 rows has a texture with 1080.
- **Limits.** As for H.265, Direct3D 12 claims all sizes. The library uses what Direct3D 11 reports, 128 to 8192 pixels.

## For later

- In a stream with spatial layers the size changes with every picture. Each time the textures are created anew, although the last sizes come back at once.

# AV1 decoder on a GPU

The decoder of [`wmedia_hw`](../../../../wmedia_hw/README.md#av1) for the profile Main with 8 and 10 bits. There is none in software. Measured with [`bench.py video dec av1`](../../../README.md#follow-the-decoders) on the [speed streams](../../../datasets/README.md#encoded-streams).

## Latest record

2026-12-26, commit 105dd99 or the same decoder shortly before it, RTX 3060 with driver 610.88, Ryzen 7 3700X, Windows 11, FFmpeg 9.1 with the same interface. The values are medians of three rounds with 10 bits and Direct3D 12, nine with 10 bits and Direct3D 11, and five with 8 bits. The first value is wmedia, the second FFmpeg. Pictures stay in GPU memory. Speed and CPU time are [without the time to start](../../../README.md#follow-the-decoders).

| Stream | Backend | fps, wmedia / FFmpeg | Ratio | CPU ms per frame | Memory MiB | Delay in packets | Latency p95 / p99 ms | Live latency p50 / p95 / p99 ms | Copy to memory p50 / p95 ms | First frame ms |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| jellyfin-av1-10m-10bit | d3d12 | 1352 / 1348 | 100% | 0.15 / 0.14 | 85 / 94 | 3 | 3.2 / 3.5 | 2.2 / 3.3 / 3.7 | 3.4 / 3.6 | 42 |
| jellyfin-av1-40m-4k-10bit | d3d12 | 363 / 363 | 100% | 0.23 / 0.20 | 88 / 97 | 3 | 11.5 / 12.2 | 8.3 / 9.7 / 10.3 | 9.8 / 14.5 | 48 |
| jellyfin-av1-10m-10bit | d3d11 | 1342 / 1341 | 100% | 0.24 / 0.09 | 69 / 132 | 3 | 3.2 / 3.4 | 2.5 / 3.6 / 4.1 | 3.8 / 5.4 | 27 |
| jellyfin-av1-40m-4k-10bit | d3d11 | 360 / 360 | 100% | 0.28 / 3.0 | 109 / 282 | 3 | 11.6 / 12.2 | 6.7 / 9.6 / 10.4 | 10.0 / 27.6 | 31 |
| manuscript-4m | d3d12 | 1298 / 1285 | 101% | 0.11 / 0.15 | 114 / 116 | 4 | 5.9 / 7.9 | 1.0 / 8.5 / 16.2 | 1.7 / 1.9 | 56 |
| manuscript-4m | d3d11 | 1350 / 1349 | 100% | 0.23 / 0.30 | 87 / 133 | 4 | 5.1 / 7.4 | 0.9 / 8.4 / 16.3 | 2.2 / 4.2 | 29 |

- **Speed.** The same as FFmpeg through both interfaces. The hardware sets the pace.
- **Live latency.** Below one frame at 60 per second.
- **CPU time to start.** wmedia takes about 0.8 s of CPU time for the 480 pictures at 1080p and FFmpeg 0.3 to 0.6 s. For five times as many pictures it is only 0.1 to 0.5 s more, so most of it belongs to the start. The reason has not been looked for.
- **Three rounds are too few for Direct3D 11.** The CPU time of FFmpeg for the pictures is smaller than what its start varies by, 312 to 500 ms in five runs. Twice the difference came out negative, which stops the measurement. It worked with `--rounds 9`, but the CPU times at 1080p remain uncertain.
- `manuscript-4m` has 8 bits and 1080p, the other two 10 bits.

## Correctness

Of the 242 streams of libaom 206 match in every sample through Direct3D 12 and Direct3D 11, and so do the three speed streams. The other 36 have a side with fewer than 128 pixels and are refused. Two of the streams have film grain, one with 8 and one with 10 bits. Video without chroma comes out with neutral chroma, as the checksums of libaom expect.

Damaged copies of all streams with one seed neither crash nor hang, and the device stays alive.

## What the driver does not tell

RTX 3060 with driver 610.88.

- **Status reports end the process.** With a `StatusReportFeedbackNumber` other than zero the Direct3D 11 driver keeps a report of each picture until somebody asks for it. It has room for 24. The 25th picture then ends the process inside of `nvwgf2umx.dll`. DXVA forbids zero, but with it the driver keeps nothing. H.264, H.265 and VP9 do not have this problem. Only one of the 242 streams has more than 24 pictures, so test long streams as well.
- **Blocks that copy from their own picture.** With `allow_intrabc` the Direct3D 12 driver loses the device unless the current picture is also in the list of reference textures, at the place that `CurrPicTextureIndex` names. The specification of DXVA does not ask for it.
- **8 and 10 bits have the same profile.** A heap for the one loses the device with pictures of the other, so the library also compares the pixel format before it keeps a heap.
- **Film grain.** The Direct3D 12 driver writes two pictures, one with grain for display and one without as a reference. The second goes through the arguments for color conversion, with the same color space on both sides. For Direct3D 11 the driver keeps the clean picture itself.
- **Limits.** As for VP9, 128 to 8192 pixels.

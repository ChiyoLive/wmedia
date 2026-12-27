# VP9 decoders

The decoders of [`wmedia_hw`](../../../../wmedia_hw/README.md#vp9) on a GPU and of [`wmedia_vpx_dec`](../../../../wmedia_vpx_dec/README.md) in [software](#software), both for 4:2:0 chroma with 8 and 10 bits. Measured with [`bench.py video dec vp9`](../../../README.md#follow-the-decoders) on the [speed streams](../../../datasets/README.md#encoded-streams).

## Latest record on a GPU

2026-12-26, commit 105dd99, RTX 3060 with driver 610.88, Ryzen 7 3700X, Windows 11, FFmpeg 9.1 with the same interface, median of five rounds for Direct3D 12 and nine for Direct3D 11. The first value is wmedia, the second FFmpeg. Pictures stay in GPU memory. Speed and CPU time are [without the time to start](../../../README.md#follow-the-decoders).

| Stream | Backend | fps, wmedia / FFmpeg | Ratio | CPU ms per frame | Memory MiB | Delay in packets | Latency p95 / p99 ms | Live latency p50 / p95 / p99 ms | Copy to memory p50 / p95 ms | First frame ms |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| train-40m | d3d12 | 524 / 521 | 101% | 0.33 / 0.28 | 92 / 97 | 3 | 9.9 / 12.4 | 2.9 / 8.1 / 12.8 | 1.2 / 1.9 | 84 |
| train-40m | d3d11 | 586 / 588 | 100% | 0.45 / 1.3 | 162 / 133 | 3 | 8.8 / 11.3 | 2.9 / 6.8 / 18.3 | 1.2 / 2.4 | 34 |

- **Speed.** The same as FFmpeg through each interface. Both programs are about 12% faster with Direct3D 11.
- **Three to five rounds can be too few for Direct3D 11.** With five the CPU time per picture came out negative, as for [AV1](av1.md#latest-record), and the measurement stopped. It worked with `--rounds 9`.
- The GPU run used only `train-40m`, 263 pictures of 1080p with 8 bits at 41 Mbps. 4K and 10 bits have not been timed, because no such stream with a clear license was found.

## Correctness on a GPU

2026-12-26, RTX 3060 with driver 610.88. Of the 314 streams of libvpx 233 match in every sample through Direct3D 12 and Direct3D 11, and so does the speed stream. The other 81 are refused:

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

## Software

**Correctness.** 2026-12-28. Of the 314 streams of libvpx, 304 match in every sample with 1, 2 and 8 threads. The other ten are refused, nine for their chroma format and one for 12 bits. Copies of all streams damaged with three seeds neither crash nor hang.

### Dual speed baseline

The [dual baseline](../../README.md#dual-speed-baseline) uses the [locked 1080p streams](../../../datasets/README.md#encoded-streams) with 8-bit samples. Zero AD has 480 displayed pictures and `train-40m` has 263. The controls are libvpx 1.17.0 with row multithreading above one thread and FFmpeg's built-in VP9 decoder. We checked the visible planes from each of the three programs at every thread count.

**Ten of 18 points reached both targets.** Each ratio is wmedia throughput divided by the named control's throughput. Bold marks a miss. The [host table](../../README.md#dual-speed-baseline) gives the platform and build for each row.

| Host | Input | Threads | fps, wmedia / libvpx / FFmpeg | vs libvpx / vs FFmpeg |
|---|---|---:|---:|---:|
| EPYC | `zero-ad-vp9` | 1 | 261.0 / 331.0 / 337.1 | **78.9%** / **77.4%** |
| EPYC | `zero-ad-vp9` | 4 | 949.0 / 1055.9 / 623.0 | **89.9%** / 152.3% |
| EPYC | `zero-ad-vp9` | 8 | 1093.0 / 925.0 / 605.7 | 118.2% / 180.5% |
| EPYC | `train-40m` | 1 | 39.4 / 47.5 / 47.0 | **82.9%** / **83.9%** |
| EPYC | `train-40m` | 4 | 155.6 / 163.6 / 133.5 | 95.2% / 116.6% |
| EPYC | `train-40m` | 8 | 205.1 / 159.0 / 195.3 | 128.9% / 105.0% |
| Axion | `zero-ad-vp9` | 1 | 277.6 / 363.7 / 384.0 | **76.3%** / **72.3%** |
| Axion | `zero-ad-vp9` | 4 | 1026.1 / 1083.4 / 762.5 | 94.7% / 134.6% |
| Axion | `zero-ad-vp9` | 8 | 1872.5 / 1478.8 / 827.2 | 126.6% / 226.4% |
| Axion | `train-40m` | 1 | 43.9 / 54.9 / 53.6 | **79.9%** / **81.9%** |
| Axion | `train-40m` | 4 | 176.1 / 184.3 / 152.8 | 95.5% / 115.2% |
| Axion | `train-40m` | 8 | 350.1 / 215.9 / 264.7 | 162.2% / 132.3% |
| M1 | `zero-ad-vp9` | 1 | 309.0 / 433.6 / 432.4 | **71.3%** / **71.5%** |
| M1 | `zero-ad-vp9` | 4 | 1058.0 / 1322.3 / 721.0 | **80.0%** / 146.7% |
| M1 | `zero-ad-vp9` | 8 | 1351.2 / 1121.5 / 745.1 | 120.5% / 181.4% |
| M1 | `train-40m` | 1 | 46.9 / 57.8 / 54.7 | **81.2%** / **85.7%** |
| M1 | `train-40m` | 4 | 172.4 / 177.0 / 143.4 | 97.4% / 120.2% |
| M1 | `train-40m` | 8 | 245.4 / 182.7 / 224.8 | 134.3% / 109.2% |

The six single-thread points missed both controls. At eight threads all six passed. At four threads, Zero AD fell short of libvpx on EPYC and M1 while exceeding FFmpeg on both. EPYC reached 89.87% of libvpx, then 89.65% in six fresh rounds. On M1 the ratio was 80.0%. Prioritize the single-thread decode path, then look at how evenly the Zero AD work is shared between four workers. These timings do not isolate any one kernel.

### Earlier Windows estimate

Other programs used about a quarter of the processor, so only the ratios mean something. 2026-12-28, Ryzen 7 3700X, Windows 11, FFmpeg 9.1 with its own decoder, release build, best of three runs in turns. The game and the animation are 1080p clips encoded with libvpx at 8 Mbps.

| Stream | Threads | fps, wmedia / FFmpeg | Ratio |
|---|---:|---:|---:|
| Game | 1 | 99 / 131 | 76% |
| Animation | 1 | 145 / 189 | 77% |
| train-40m | 1 | 29 / 38 | 76% |
| Game | 8 | 469 / 521 | 90% |
| Animation | 8 | 814 / 561 | 145% |
| train-40m | 8 | 179 / 154 | 116% |

With eight threads the goal of 90% is reached, with one it is not. One picture can start before the last one is done, and within a picture the columns of tiles are read at the same time.

**Where the time goes** with one thread, from samples of the running decoder:

| Part | Share |
|---|---:|
| Reading blocks and coefficients | 15–26% |
| Prediction | about 22% |
| Loop filter | about 18% |
| Finding the motion vectors of neighbors | about 5% |

- **10 bits have no vector code of their own.** The portable kernels are compiled for AVX2 there. In the microbenchmark this makes prediction up to three times as fast, but transforms and the loop filter hardly change. The same filter with 8 bits runs in 180 to 330 ns instead of 5.5 µs. The directional intra predictors use the same approach for 8 bits.
- Fetching the reference blocks ahead of time gave nothing and was removed.

## For later

- In a stream with spatial layers the size changes with every picture. Each time the textures are created anew, although the last sizes come back at once.

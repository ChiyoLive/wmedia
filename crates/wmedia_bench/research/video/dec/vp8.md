# VP8 decoder

The software decoder of [`wmedia_vpx_dec`](../../../../wmedia_vpx_dec/README.md). No GPU backend decodes VP8. Checked with [`bench.py video dec vp8`](../../../README.md#follow-the-decoders).

## Correctness

2026-12-28. All 62 streams of the libvpx test data match in every sample with 1, 2 and 8 threads. The list of libvpx names one more, `vp80-00-comprehensive-s17661_r01-05_b6-.ivf`, but the server does not have it. Copies damaged with three seeds neither crash nor hang.

## Speed

There is no stream for `speed` in the dataset yet, so these are not records. Two 1080p clips were encoded with libvpx at 8 Mbps, a game and an animation. 2026-12-28, Ryzen 7 3700X, Windows 11, FFmpeg 9.1 with its own decoder, release build, best of three runs in turns. Other programs used about a quarter of the processor, so only the ratios mean something.

| Clip | Threads | fps, wmedia / FFmpeg | Ratio |
|---|---:|---:|---:|
| Game | 1 | 149 / 195 | 76% |
| Animation | 1 | 186 / 273 | 68% |
| Game | 8 | 801 / 1013 | 79% |
| Animation | 8 | 977 / 1221 | 80% |

The goal of 90% is missed everywhere. On this processor FFmpeg's own decoder is faster than libvpx.

## Where the time goes

Samples of the running decoder with one thread, as shares of the whole time:

| Part | Share |
|---|---:|
| Six-tap prediction | 17–25% |
| Loop filter. Vertical edges have to transpose the samples | about 20% |
| Reading the coefficients | 14–20% |
| Reconstruction around the kernels, and finishing a row | 12–14% |

- Fetching the reference blocks ahead of time gave nothing and was removed.
- The kernels alone are not the gap. With AVX2, a 16×16 prediction in both directions takes 94 ns instead of 1.76 µs with the portable code, and an edge of the loop filter about 90 ns instead of 410 ns.
- Closures over small arrays (`map`, `from_fn`) are not inlined when the crate is split into several codegen units. Measure only with one, as in the release profile.

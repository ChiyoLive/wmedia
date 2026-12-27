# VP8 decoder

The software decoder of [`wmedia_vpx_dec`](../../../../wmedia_vpx_dec/README.md). No GPU backend decodes VP8. Checked with [`bench.py video dec vp8`](../../../README.md#follow-the-decoders).

## Correctness

2026-12-28. All 62 streams of the libvpx test data match in every sample with 1, 2 and 8 threads. The list of libvpx names one more, `vp80-00-comprehensive-s17661_r01-05_b6-.ivf`, but the server does not have it. Copies damaged with three seeds neither crash nor hang.

## Speed

The [dual baseline](../../README.md#dual-speed-baseline) uses the [locked game streams](../../../datasets/README.md#encoded-streams) at their original sizes. Freedoom is 1920×1080 and Mini Metro is 1280×716. Each has 480 displayed pictures. We checked all visible output samples from wmedia, libvpx 1.17.0 and FFmpeg's built-in VP8 decoder separately at every thread count.

**Five of 18 points reached both targets.** Each ratio is wmedia throughput divided by the named control's throughput. Bold marks a miss. The [host table](../../README.md#dual-speed-baseline) gives the platform and build for each row.

| Host | Input | Threads | fps, wmedia / libvpx / FFmpeg | vs libvpx / vs FFmpeg |
|---|---|---:|---:|---:|
| EPYC | `freedoom-vp8` | 1 | 251.9 / 313.0 / 314.8 | **80.5%** / **80.0%** |
| EPYC | `freedoom-vp8` | 4 | 973.0 / 618.4 / 1129.4 | 157.3% / **86.1%** |
| EPYC | `freedoom-vp8` | 8 | 1055.9 / 611.3 / 1348.3 | 172.7% / **78.3%** |
| EPYC | `mini-metro-vp8` | 1 | 1057.6 / 1503.7 / 1500.0 | **70.3%** / **70.5%** |
| EPYC | `mini-metro-vp8` | 4 | 4121.5 / 1525.5 / 3542.4 | 270.2% / 116.3% |
| EPYC | `mini-metro-vp8` | 8 | 4272.2 / 1527.7 / 5013.1 | 279.7% / **85.2%** |
| Axion | `freedoom-vp8` | 1 | 274.4 / 333.8 / 310.7 | **82.2%** / **88.3%** |
| Axion | `freedoom-vp8` | 4 | 1071.0 / 721.0 / 1172.9 | 148.5% / 91.3% |
| Axion | `freedoom-vp8` | 8 | 1876.8 / 723.7 / 1891.6 | 259.3% / 99.2% |
| Axion | `mini-metro-vp8` | 1 | 1269.7 / 1747.0 / 1558.4 | **72.7%** / **81.5%** |
| Axion | `mini-metro-vp8` | 4 | 4848.4 / 1763.2 / 5393.3 | 275.0% / **89.9%** |
| Axion | `mini-metro-vp8` | 8 | 7991.6 / 1767.8 / 6464.6 | 452.1% / 123.6% |
| M1 | `freedoom-vp8` | 1 | 313.5 / 376.5 / 377.1 | **83.3%** / **83.1%** |
| M1 | `freedoom-vp8` | 4 | 1157.7 / 727.8 / 1278.3 | 159.1% / 90.6% |
| M1 | `freedoom-vp8` | 8 | 1315.2 / 734.7 / 1588.1 | 179.0% / **82.8%** |
| M1 | `mini-metro-vp8` | 1 | 1338.4 / 1877.1 / 2000.0 | **71.3%** / **66.9%** |
| M1 | `mini-metro-vp8` | 4 | 5105.5 / 2202.3 / 6508.5 | 231.8% / **78.4%** |
| M1 | `mini-metro-vp8` | 8 | 5274.1 / 2184.9 / 7356.3 | 241.4% / **71.7%** |

All six single-thread points missed both targets. Mini Metro on M1 was the largest gap at 66.9% of FFmpeg. With multiple threads all 12 points reached 90% of libvpx and five reached 90% of FFmpeg. For Mini Metro, going from four to eight workers increased wmedia throughput by 3.7% on EPYC and 3.3% on M1. On Axion the same increase was 64.8%. Check the single-thread prediction and filter costs first, then profile scheduling on the four-core SMT and mixed-core machines before changing thread defaults.

Mini Metro at four threads on Axion reached 90.84% of FFmpeg in the earlier run and 89.90% in this baseline. The independent six-round repeat reached 89.94%. Keep the miss and remeasure it before drawing conclusions from small changes.

Freedoom at four threads was the only M1 pass. It reached 90.57% of FFmpeg in the baseline and 87.97% in the six-round repeat. Both runs exceeded 150% of libvpx. The baseline keeps its original result, but the margin against FFmpeg is uncertain. Recheck this point on an idle desktop before relying on that pass.

### Earlier Windows estimate

Before the dataset included VP8 speed streams, two 1080p clips were encoded with libvpx at 8 Mbps, a game and an animation. 2026-12-28, Ryzen 7 3700X, Windows 11, FFmpeg 9.1 with its own decoder, release build, best of three runs in turns. Other programs used about a quarter of the processor, so only the ratios mean something.

| Clip | Threads | fps, wmedia / FFmpeg | Ratio |
|---|---:|---:|---:|
| Game | 1 | 149 / 195 | 76% |
| Animation | 1 | 186 / 273 | 68% |
| Game | 8 | 801 / 1013 | 79% |
| Animation | 8 | 977 / 1221 | 80% |

All four estimates missed the goal of 90%. On this processor FFmpeg's own decoder was faster than libvpx.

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

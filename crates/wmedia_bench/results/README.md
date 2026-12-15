# Initial intra-only comparison

One release run per resolution on Apple M1, macOS aarch64, rustc 1.98.1, x264 0.164.3108 (31e19f9), FFmpeg 7.1.1 with libvmaf. Each run sampled 60 deterministic synthetic frames at 60 fps, QP 18, 24, 30, 36 and 42. Both encoders used one thread and only IDR pictures. See the [protocol and commands](../README.md) and [all twenty measurements](p0_m1.csv).

| Size | Source FNV-1a 64 | PSNR BD-rate | SSIM BD-rate | VMAF BD-rate |
|---|---|---:|---:|---:|
| 1280×720 | `103730534b3e8f6a` | +17.801% | +17.754% | +17.614% |
| 1920×1080 | `343e955258b1f4c3` | +18.038% | +17.925% | +17.910% |

All 600 wmedia frames matched external FFmpeg reconstruction byte for byte. At QP 30 wmedia measured 127.532 fps at 720p and 55.382 fps at 1080p. At 1080p every QP 30 sample took more than the 16.67 ms frame budget. Timing percentiles use nearest rank. The CSV leaves latency fields empty for x264, which reports only aggregate throughput.

These are short synthetic runs, with saturated VMAF scores at the high-rate end. The two timers have different boundaries. The comparison does not establish equal-speed performance, production bitrate conformance or the P2 High profile target.

## External I420 input check

A separate six-frame run with FFmpeg's 320×180 test pattern exercised the file input path. Across the same five QPs, wmedia needed 39.928% more bitrate at equal PSNR, 38.016% more at equal SSIM and 39.184% more at equal VMAF. The [individual measurements](testsrc2.csv) illustrate how much the gap can vary with the input. Both resolution and content changed, so this short check cannot isolate either effect.

Run from the repository root with fresh output paths.

```sh
ffmpeg -v error -f lavfi -i testsrc2=size=320x180:rate=30 -frames:v 6 -f rawvideo target/test.yuv
cargo run --release --locked -p wmedia_bench -- target/file_sample 320 180 30 6 target/test.yuv
```

## P1 inter prediction

The [inter mode](../README.md#inter-mode) used the same M1, tool versions, QPs, input hashes and 60-frame runs as P0. Each sequence starts with one IDR followed by 59 P pictures. Each encoder used one thread, Baseline and deblocking. All 600 wmedia reconstructions matched external decoding byte for byte. [Raw measurements](p1_m1.csv) include latency and missed frame budgets.

| Size | QP 30 fps | p95 ms | Frames over 16.67 ms | PSNR BD-rate | SSIM BD-rate | VMAF BD-rate |
|---|---:|---:|---:|---:|---:|---:|
| 1280×720 | 112.030 | 9.490 | 1/60 | −0.586% | −0.039% | +6.306% |
| 1920×1080 | 48.287 | 22.055 | 60/60 | −1.457% | −0.958% | +5.748% |

Positive values mean extra bitrate relative to x264 at equal measured quality. The synthetic pattern moves by a constant integer step, favouring the simple motion search. VMAF approaches saturation at the highest rates. The timers differ and the encoders were not speed matched. These figures do not establish P2 performance or live CBR quality.

## P2.1 scalar search and skip

Local comparison against P1 commit `b86eaff` on the same M1. The first pass changed only skip and zero-coefficient handling. Concatenated Annex B bytes and reconstructed YUV matched P1 exactly across 390 frames including two CBR sequences. The second pass also changed motion decisions. FFmpeg independently reproduced all 390 frames of that pass byte for byte.

Each row uses 30 frames at 640×360, 30 fps, CQP 26, GOP 60, one thread. Each run starts at the top of the same page and advances by the indicated number of rows per frame. The IDR was 70,163 bytes in both builds. Sizes and aggregate luma PSNR cover the remaining 29 P pictures. Times are the median of three per-run median send/receive times, excluding I/O. Timing is diagnostic only.

| Scroll (px/frame) | P1 bytes/P | P2.1 bytes/P | P1 ms | P2.1 ms | P1 Y-PSNR (dB) | P2.1 Y-PSNR (dB) |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 190.4 | 190.4 | 1.597 | 1.117 | 39.540 | 39.540 |
| 3 | 3575.9 | 3574.3 | 1.814 | 1.485 | 40.587 | 40.587 |
| 8 | 3878.9 | 3878.9 | 1.780 | 1.411 | 39.084 | 39.084 |
| 12 | 8386.5 | 4462.2 | 1.898 | 1.465 | 38.925 | 39.036 |
| 13 | 14731.2 | 5552.4 | 2.405 | 1.652 | 39.534 | 40.113 |
| 14 | 40502.3 | 5596.3 | 3.296 | 1.545 | 38.282 | 39.410 |
| 15 | 45736.9 | 6255.8 | 4.797 | 1.687 | 38.369 | 39.967 |
| 16 | 49139.8 | 5134.1 | 4.931 | 1.471 | 38.116 | 38.890 |

The local page used black Menlo 14 px text, line spacing 4, on white. Its 640×900 I420 SHA-256 was `e4f8edcc9c1ae9dee76cfbdf1af70d63fe9ff874db253bed01c8264f219eb57e`. Font rendering varies across systems. The [portable regression fixture](../../wmedia_h264_enc/tests/intra.rs) generates its own high-contrast pattern with a fixed sidebar, motion along both axes and cropped edges. Run `cargo test --release --locked -p wmedia_h264_enc --test intra -- --include-ignored` with FFmpeg installed.

A separate [720p inter sweep](p21_720.csv) repeated the P1 synthetic benchmark over five QPs and 300 wmedia frames. At QP 30 the observed throughput was 131.035 fps versus 112.030 in the earlier P1 run. VMAF at QP 42 fell from 75.594 to 75.273 while average PSNR rose from 29.889 to 29.898 dB. The large savings above apply to fast text scrolling. General content and matched-speed acceptance remain open.

## P2.1 local motion and rate control

The [live example](../README.md#local-motion-and-live-control) was run on the same Apple M1 with the encoder at `62d2032` and with the second P2.1 changes. To reproduce the baseline, use the same example file with that revision. Three alternating release runs per build were ordered AB, BA, AB. Times below are medians across runs of each run's median send/receive time over the specified frames. Luma PSNR aggregates squared error over the window. The [per-frame CSV](p21_live.csv) includes all three timings and the first run's quality and frame size for each build.

| Case and frame indices | Mean bytes before → after | Time in ms before → after | Y-PSNR in dB before → after |
|---|---:|---:|---:|
| Local motion 1–29 | 40,174 → 5,360 | 2.418 → 1.158 | 41.41 → 43.81 |
| Cut 20 | 46,957 → 56,486 | 57.889 → 12.984 | 18.44 → 20.90 |
| Cut 20–29 | 12,500 → 12,500 | 1.583 → 2.045 | 19.36 → 21.66 |
| Forced IDR 12, no rate change | 133,863 → 133,863 | 5.486 → 5.443 | 34.22 → 34.22 |
| Forced IDR 12, rate halved | 133,863 → 104,715 | 5.485 → 5.464 | 34.22 → 32.79 |
| Rate cut 13–29 | 1,380 → 3,664 | 1.439 → 1.629 | 25.30 → 31.94 |

A smaller IDR came at a cost of 1.43 dB on that picture. Including the IDR, frames 12–29 used 167,006 bytes versus 157,330 before. Both fit the available VBV credit. Short-term output can exceed the new nominal rate. The cut picture got faster while the median over the ten-frame cut window increased. This short test does not measure long-term convergence.

Before changing rate decisions or motion candidates, the implementation-only pass produced identical packets, timing metadata and reconstructed planes on the 120-frame example. The final streams decoded byte-identically to the encoder reconstruction in FFmpeg. The separate 720p sweep matched the previous P2.1 streams at QP 18 through 36. QP 42 changed slightly (VMAF 75.273336 → 75.273320). The QP 30 run measured 128.667 fps versus 131.035 previously. The local-motion speedup is specific to this fixture.

## P2.1 review

See [real footage, rate convergence and allocations](p21_review.md) for the closing measurements, input fingerprints and commands.

## P2.2 coding tools

See the [cumulative tool comparison](p22_review.md) for fixed-QP probes, full-tool curves and continuous CBR validation.

## P2.3 profiling and DSP dispatch

See [stack samples, byte comparisons and scalar kernel timings](p23_review.md) for the motion kernel boundaries and SIMD priorities.

## P2.4.1 AArch64 NEON

See [NEON versus scalar](p241_review.md) for paired real footage measurements, frame budgets, motion kernel timings and the continuous bitrate test.

## P2.5 Apple Silicon diagnostics

The [Mac comparison](mac_review.md) covers speed, quality, deadline misses, shared workers and VBV controls under the [predefined protocol](mac_protocol.md). Matched-speed acceptance remains open.

See the [macroblock and 8×8 update](batch_review.md) for the latest six-clip results and live-control regressions.

## P2.6 per-mode comparisons

See the [fixed references and reproduction commands](tracks_protocol.md) and the [Apple Silicon review](tracks_review.md) for ZeroLatency, Live and Recording. Follow-ups cover [adaptive B pictures](b_review.md) and [P-picture motion search](anchor_review.md).

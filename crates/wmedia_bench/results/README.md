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

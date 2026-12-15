# P2.1 review

The scalar Baseline encoder still spends substantially more bits than x264 on these three real inputs. Keep the single-threaded CAVLC results as the control for P2.2. Compare each coding tool on the same frames, with particular attention to high-QP screen content. P2.5 will test matched speed and the target profile.

## Real footage

[Individual points](p21_real.csv) were measured on Apple M1, macOS aarch64, rustc 1.98.1, release build at `022d65b`, x264 0.164.3108 (31e19f9) and FFmpeg 7.1.1 with libvmaf. The [inter protocol](../README.md#inter-mode) uses 30 fps here, GOP 60, fixed QP, one thread and the x264 veryfast zerolatency preset. Positive values are excess bitrate for wmedia at equal quality over each metric's overlapping range. Throughput has different timing boundaries between encoders.

| Sweep | QPs | PSNR BD-rate | SSIM BD-rate | VMAF BD-rate |
|---|---|---:|---:|---:|
| camera | 18,24,30,36,42 | +139.931% | +124.595% | +95.263% |
| game | 18,24,30,36,42 | +184.049% | +166.730% | +146.816% |
| screen | 18,24,30,36,42 | n/a | n/a | n/a |
| screen_mid | 18,22,26,30,34 | +64.034% | +66.935% | +61.472% |

The default screen curve reverses direction from QP 36 to 42. PSNR falls from 36.89 to 32.13 dB as bitrate rises from 286.358 to 308.378 kbit/s. Summing the per-frame packet sizes shows that the two IDRs shrink from 62,814 to 46,145 bytes while the 118 P pictures grow from 80,365 to 108,044 bytes. The narrower grid was selected after observing this. Its result applies only to that range. The cause of the P-picture increase remains open.

FFmpeg reproduced the visible reconstruction byte for byte across all 3,300 wmedia frames, counting the supplemental sweep. These are short excerpts. Both WebM recordings were already compressed. The ten-second CIF sample covers camera motion at low resolution. None of these stand in for full-length 1080p60 application workloads.

### Reproduction

Save the source files locally under the names below. Fingerprints refer to packed I420 after conversion. The repository contains measurements only.

| Input | File and source | Frames | FNV-1a 64 |
|---|---|---:|---|
| camera | `foreman.y4m` from [Xiph Foreman CIF](https://media.xiph.org/video/derf/y4m/foreman_cif.y4m) | 300 | `d2ae99ca064ae60a` |
| game | `game.webm` from [SuperTux level 1 all coins run, Dabmasterars](https://commons.wikimedia.org/wiki/File:SuperTux_level_1_all_coins_run.webm) | 120 | `9bca0d742f3f91ec` |
| screen | `screen.webm` from [Editing a table using the visual editor, Neil Shah-Quinn (WMF)](https://commons.wikimedia.org/wiki/File:Editing_a_table_using_the_visual_editor.webm) | 120 | `ade36769ea9cd40d` |

Keep Foreman's original 30000/1001 frames intact and assign the harness's nominal 30 fps. Extract the game and screen excerpts starting at 20 and 4 seconds respectively.

```sh
ffmpeg -v error -xerror -i foreman.y4m -f rawvideo -pix_fmt yuv420p foreman.yuv
ffmpeg -v error -xerror -i game.webm -ss 20 -vf fps=30 -an -frames:v 120 -pix_fmt yuv420p -f rawvideo game.yuv
ffmpeg -v error -xerror -i screen.webm -ss 4 -vf fps=30 -an -frames:v 120 -pix_fmt yuv420p -f rawvideo screen.yuv
cargo build --release --locked -p wmedia_bench
target/release/wmedia_bench --inter target/camera 352 288 30 300 foreman.yuv
target/release/wmedia_bench --inter target/game 1280 720 30 120 game.yuv
target/release/wmedia_bench --inter target/screen 1080 708 30 120 screen.yuv
target/release/wmedia_bench --inter --qps 18,22,26,30,34 target/screen_mid 1080 708 30 120 screen.yuv
```

## Continuous CBR

Run the [soak example](../README.md#rate-convergence-and-allocation-checks) with Foreman. One session replays the sequence continuously for five minutes of media time with 75 seconds per target. Each bitrate change forces an IDR and restarts the 60-frame GOP. The independent 1,500,000-bit VBV budget starts full and carries its balance and fractional refill across switches. Minimum credit is sampled immediately after paying for each access unit, before refill.

| Target (bit/s) | Mean (bit/s) | Last 10 s (bit/s) | Minimum credit (bits) | 10 s windows within ±5% |
|---:|---:|---:|---:|---:|
| 1,500,000 | 1,514,231.9 | 1,499,014.4 | 277,880 | 66/66 |
| 750,000 | 750,504.3 | 752,021.6 | 272,352 | 66/66 |
| 500,000 | 500,017.2 | 501,641.6 | 311,536 | 66/66 |
| 1,200,000 | 1,199,597.5 | 1,200,062.4 | 260,088 | 66/66 |

[Per-second counts](p21_soak.csv) include Annex B headers. No filler was emitted for Foreman. Every complete ten-second window inside a stage was checked at one-second steps. These overlapping windows span exactly one source loop. The largest deviation was 2.82%. Individual seconds varied more, e.g. 1,046,960 to 1,321,608 bits at 1.2 Mbit/s. This measures coded output over media time. Network pacing, packet overhead and HRD conformance are outside the test.

A separate five-minute flat gray control exercised filler. Generate it with `ffmpeg -v error -f lavfi -i color=gray:size=352x288:rate=30 -frames:v 300 -pix_fmt yuv420p -f rawvideo gray.yuv` and substitute it for Foreman. All four stage means hit their targets including filler. Without filler, the means were only 7,375 to 7,399 bit/s. Both 9,000-frame streams decoded byte-identically to the encoder's reconstruction.

## Allocations

The [allocation example](../README.md#rate-convergence-and-allocation-checks) replays Foreman twice per mode, using one input slot. The [phase totals](p21_allocations.csv) cover the second 300 frames, with one frame clone and two packet clones per frame. CBR runs at 750,000 bit/s with a 1,500,000-bit buffer. Compare `022d65b` with the same example against the encoder that reserves the known packet size before writing Annex B.

| Mode | Full-loop requests before → after | Requested bytes before → after | Net bytes after drops |
|---|---:|---:|---:|
| CQP 30 | 3,499 → 603 | 4,444,744 → 1,609,788 | 0 |
| CBR | 3,298 → 604 | 2,597,448 → 1,052,569 | 0 |

Reserving space for the parameter sets, start code, header and unescaped slice avoids repeated growth. Escapes and filler can still require more space. The first packet clone now often allocates 24 bytes of sharing metadata on this machine. Clones share payload addresses. Pool acquisition, input fill and freeze, frame cloning, receive and the second packet clone made no allocation requests.

The counting allocator tracks this thread's requested bytes including buffer growth. Net bytes in the send and clone rows include objects released later in the loop. Only the full loop includes their drops. These figures do not measure process RSS or all memory traffic.

The reservation change preserved the Annex B bytes across all four real sweeps. The four [live cases](../README.md#local-motion-and-live-control) and the continuous Foreman run also retained identical bitstreams and reconstructed planes. All per-second Foreman records matched across builds.

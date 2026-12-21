# Windows H.264 prediction costs and profile-guided optimization

The AVX2 path now evaluates Intra4×4 candidates in the same order as the scalar encoder. It shares the direction tables with NEON. The last Hadamard butterfly uses `(|a+b| + |a-b|)/2 = max(|a|, |b|)` for both the 4×4 and macroblock costs. Spatial SATD broadcasts each rounded 8×8 mean directly. These changes preserve the preset and rate control.

## Held-out film excerpt

Compare the Windows build at `447d235`, the updated DSP, and that same DSP built with profile-guided optimization (PGO). Use the [719-frame film excerpt](recording_scene_cuts.md), 1920×804 at 24000/1001, [mac-dev3](../presets/mac-dev3.json), Ryzen 7 6800H, four workers, four slices, process mask `0x550`. Live uses GOP 47 and a one-second VBV. Recording uses GOP 95. All builds use Rust 1.95 MSVC, x86-64-v3, thin LTO and one codegen unit.

Warm up each executable once, then rotate the order across three timed runs per build (PGO/DSP/base, base/PGO/DSP, DSP/base/PGO). Report median whole-process fps, including input, drain and output. Both percentage columns compare with the base.

| Mode | Base fps | DSP fps | DSP change | DSP + PGO fps | Total change | kb/s | VMAF |
|---|---:|---:|---:|---:|---:|---:|---:|
| Live 4 Mb/s | 119.51 | 122.40 | +2.41% | 131.48 | +10.01% | 3756.09 | 90.089 |
| Recording CRF 27 | 101.84 | 103.16 | +1.30% | 110.18 | +8.19% | 3651.14 | 93.903 |
| Recording CRF 32 | 116.53 | 118.02 | +1.28% | 127.22 | +9.18% | 1870.05 | 86.735 |

All streams at each point matched the previously decoded stream by SHA-256, so the bitrate and VMAF apply to all three builds. The median sum of Live IDR encode times fell from 317.34 to 285.49 ms with DSP alone and to 270.63 ms with PGO. IDRs account for a small share of the clip. Both new builds also matched all 24 reference streams on the camera, game and screen inputs at 720p and 1080p across Live, ZeroLatency and both Recording points.

## Threading and the veryfast control

Separate Live runs used FFmpeg libx264 veryfast, High profile, the same raw input, GOP 47, and 4 Mb/s target, maximum and one-second buffer. The table reports median process fps over three runs after warm-up. Each bitrate and VMAF pair comes from the first timed stream. ABR can vary across runs. The four-worker and unrestricted rows use the base build. The eight-worker row uses the new DSP without PGO.

| CPU mask | Workers × slices | x264 threads | wmedia fps | x264 fps | wmedia kb/s | x264 kb/s | wmedia VMAF | x264 VMAF |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| 0x550 | 4×4 | 4 | 120.33 | 95.02 | 3756 | 3858 | 90.09 | 90.65 |
| 0x5555 | 8×8 | 8 | 180.36 | 165.04 | 3793 | 3653 | 89.96 | 89.92 |
| 0xffff | 4×4 | automatic (24) | 82.93 | 252.96 | 3756 | 3311 | 90.09 | 88.60 |

An intermediate build with Intra4×4 and PGO measured 145.61 fps at 8×8 on all logical processors and 188.21 fps with one logical processor per physical core. Both produced the same eight-slice stream. These masks reflect the tested CPU topology. Leave affinity under application control. Changing slice count can change the stream.

The [Apple M1 report](diagnostics/gop.md#throughput-and-margin) compares Live with the automatic-thread x264 CLI. Recover the throughput ratio as `0.90 × (1 + margin / 100)`. At 4×4, the median is 2.98× on seven continuous windows and 1.05× on the original 35 windows. Four of seven continuous windows passed all quality thresholds at 4×4. The host, clips, thread policy and driver differ from this Windows comparison.

## Reproduce the optional build

Use an x86-64-v3 capable Windows MSVC host. Prepare the [three 1080p inputs](mac_protocol.md#fixed-inputs-and-controls) as 120 frames of I420 each, named `game1080.yuv`, `camera1080.yuv` and `screen1080.yuv` in the `.\inputs` directory. From the repository root, run

```powershell
rustup component add llvm-tools-preview
python crates/wmedia_bench/tools/windows_pgo.py .\inputs
```

The [builder](../tools/windows_pgo.py) trains on Live and ZeroLatency at 8 Mb/s and Recording at CRF 27 and 32. It merges profiles with the active toolchain, rebuilds and checks the twelve training hashes. The resulting benchmark executable is `target/windows-pgo/x86_64-pc-windows-msvc/release/wmedia_bench.exe`. The film does not enter training. PGO results depend on the binary and workload. A consuming application should train its own executable. Regular Cargo builds retain runtime dispatch.

For the [visual CLI](../../wmedia_cli/README.md), use `python crates/wmedia_bench/tools/windows_pgo.py --cli .\inputs`. This trains `wmedia.exe` in the same output directory using the CLI's own mac-dev3 configuration. The Windows hybrid placement policy applies only to the CLI's private slice pool. The benchmark keeps its original scheduling policy.

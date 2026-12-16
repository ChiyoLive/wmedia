# Live and ZeroLatency on Windows with x264 veryfast

The previous build includes [AVX2 deblocking](windows_motion.md). The new builds share an integer SAD kernel that checks its bound every four rows, reuse source samples in quadrant searches and stop pricing a partition when its partial cost cannot win. With both outside edges available, intra screening shares the source Hadamard transform across DC, horizontal and vertical predictors. The benchmark now reads tightly packed input planes in bulk. That last change affects process throughput and has no effect on an application that already supplies frames in memory.

## Process throughput

Median fps on an i5-13400F. Each mode has three rounds on the [six regression clips](../datasets/v1.csv), 120 frames at 60 Hz, four encoding threads, affinity 0xfff. Base is the previous release executable. Release is the updated portable build. Native adds CPU-specific compilation and ThinLTO. Ratios are relative to the corresponding x264 process. The last column isolates the wmedia encoder clock for base, release and native. Process throughput includes startup, I420 input, drain and output. FFmpeg and wmedia use different front ends. These are short, single-rate screens on three source works. Small speed gaps can be noise.

| Input | Track | Base | Release | Native | x264 | Release / x264 | Native / x264 | Encode fps, B / R / N |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| camera1080 | live | 89.8 | 108.0 | 117.5 | 83.9 | 128.7% | 140.0% | 115.3 / 120.1 / 130.7 |
| camera1080 | zero | 122.9 | 156.2 | 166.8 | 175.9 | 88.8% | 94.8% | 173.7 / 179.4 / 195.6 |
| game1080 | live | 89.8 | 107.5 | 117.7 | 101.9 | 105.4% | 115.5% | 115.7 / 119.1 / 131.4 |
| game1080 | zero | 109.8 | 141.5 | 156.3 | 206.0 | 68.7% | 75.9% | 148.9 / 159.4 / 177.7 |
| screen1080 | live | 207.0 | 319.8 | 356.7 | 252.2 | 126.8% | 141.4% | 415.1 / 435.9 / 502.9 |
| screen1080 | zero | 298.6 | 605.1 | 642.8 | 323.8 | 186.9% | 198.5% | 957.5 / 1074.5 / 1196.3 |
| camera720 | live | 185.9 | 222.4 | 235.1 | 192.9 | 115.3% | 121.9% | 237.5 / 247.9 / 264.0 |
| camera720 | zero | 238.0 | 300.0 | 323.9 | 365.1 | 82.2% | 88.7% | 325.6 / 342.2 / 374.6 |
| game720 | live | 181.2 | 217.5 | 235.2 | 224.5 | 96.9% | 104.8% | 230.7 / 241.8 / 264.1 |
| game720 | zero | 229.7 | 282.3 | 315.6 | 427.2 | 66.1% | 73.9% | 309.3 / 320.5 / 362.7 |
| screen720 | live | 402.4 | 581.7 | 631.0 | 505.1 | 115.2% | 124.9% | 749.3 / 791.1 / 875.5 |
| screen720 | zero | 551.5 | 1040.5 | 1121.4 | 647.9 | 160.6% | 173.1% | 1510.3 / 1773.4 / 1966.1 |

## Quality

Each cell gives wmedia / x264. The wmedia SHA-256 matched [verified runs](windows_filter_quality.csv) for all three builds, so the measurements apply to all three. x264 metrics use the bitstream from the median-speed run. FFmpeg decoded all frames with strict error handling. Metrics compare decoded I420 with the source using PSNR average, SSIM All and mean VMAF v0.6.1. Achieved rates differ, particularly on screen captures. A throughput lead does not establish equivalent compression efficiency.

| Input | Track | Mbps | PSNR dB | SSIM | VMAF |
|---|---|---:|---:|---:|---:|
| camera1080 | live | 7.813 / 7.932 | 43.877 / 44.018 | 0.979686 / 0.982786 | 91.29 / 87.74 |
| camera1080 | zero | 7.873 / 7.655 | 41.867 / 42.288 | 0.971572 / 0.976935 | 84.55 / 82.82 |
| game1080 | live | 7.978 / 8.112 | 40.764 / 42.086 | 0.982037 / 0.987871 | 99.23 / 99.72 |
| game1080 | zero | 8.047 / 7.281 | 37.973 / 38.714 | 0.971258 / 0.975090 | 95.93 / 97.08 |
| screen1080 | live | 1.088 / 3.631 | 47.231 / 53.962 | 0.997144 / 0.999379 | 95.27 / 96.97 |
| screen1080 | zero | 1.231 / 3.695 | 45.773 / 49.143 | 0.996149 / 0.998578 | 94.99 / 96.39 |
| camera720 | live | 3.872 / 3.849 | 42.041 / 42.496 | 0.971699 / 0.976935 | 91.21 / 89.71 |
| camera720 | zero | 3.912 / 3.753 | 40.382 / 40.742 | 0.961757 / 0.968996 | 85.47 / 85.01 |
| game720 | live | 3.996 / 4.071 | 38.387 / 39.843 | 0.975787 / 0.983449 | 98.69 / 99.46 |
| game720 | zero | 4.029 / 3.755 | 36.912 / 36.324 | 0.968068 / 0.964438 | 97.20 / 95.83 |
| screen720 | live | 0.746 / 1.939 | 46.890 / 51.470 | 0.997310 / 0.999113 | 95.54 / 96.76 |
| screen720 | zero | 0.821 / 2.061 | 46.082 / 46.855 | 0.996728 / 0.998111 | 95.36 / 96.03 |

[Raw timing and hashes](windows_veryfast_final.csv) · [Quality and hashes](windows_veryfast_quality.csv)

## Reproduction

Build with Rust 1.95.0 MSVC. Use a fresh PowerShell for the native build. Keep the native executable on compatible CPUs. No changes to the workspace release profile are required.

```powershell
cargo build --locked --release -p wmedia_bench --features rayon
$env:RUSTFLAGS = '-C target-cpu=native'
$env:CARGO_PROFILE_RELEASE_LTO = 'thin'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '1'
cargo build --locked --release -p wmedia_bench --features rayon --target-dir target/native
```

Each round used the same I420 input. The orders were B R N X, X N R B and R X B N, with X denoting FFmpeg N-121656-g222127418b libx264 core 165. Clear WMEDIA_BENCH_* overrides. For 720p substitute 1280x720 and 4000000. Example commands for Live at 1080p follow.

```powershell
& $exe --track live aq 8000000 1920x1080@60 120 $src
ffmpeg -nostdin -y -hide_banner -nostats -xerror -f rawvideo -pix_fmt yuv420p -video_size 1920x1080 -framerate 60 -i $src -frames:v 120 -an -c:v libx264 -threads:v 4 -preset veryfast -profile:v high -g 60 -b:v 8000000 -maxrate 8000000 -bufsize 8000000 -fps_mode passthrough -f h264 x.264
```

For the supplemental ZeroLatency comparison use `zero modes` and replace `-profile:v high` with `-profile:v baseline -tune zerolatency -sc_threshold 0`. Both use a GOP limit of 60 and one second of VBV credit. The [formal track protocol](tracks_protocol.md) retains OpenH264 as its ZeroLatency reference.

# wmedia 目视测试

这是一个调用 `wmedia` 公开 API 的本地测试程序。包名为 `wmedia_cli`，可执行文件名为 `wmedia`。不发布，不承诺维护或参数兼容性。

在仓库根目录构建，截取第 12 秒开始的 5 秒画面。输出路径必须是新文件。

```sh
cargo build --locked --release -p wmedia_cli
./target/release/wmedia input.mov --start 12 --duration 5 -o target/preview.mp4
open target/preview.mp4  # macOS
```

如需在任意目录运行 `wmedia`，可用 `cargo install --locked --path crates/wmedia_cli` 安装本地版本。修改编码器后需重新安装或直接使用新构建的二进制。

## 对照同一段画面

```sh
wmedia input.mov --start 12 --duration 5 --crf 22 -o target/quality22.mp4
wmedia input.mov --start 12 --duration 5 --crf 27 -o target/quality27.mp4
wmedia input.mov --start 12 --duration 5 --mode live --bitrate 4M -o target/live.mp4
wmedia input.mov --start 12 --duration 5 --mode zero --bitrate 4M -o target/zero.mp4
```

默认使用 Recording 和 CRF 27。CRF 范围为 0 到 51，数值越小通常越清晰。Live 和 ZeroLatency 使用 ABR，默认 4 Mbps，可用整数 bps、`2500k` 或 `4M`。控制台显示的平均码率按 H.264 裸码流计算，不含 MP4 封装。短片实际码率可能偏离目标。

编码参数取自 [mac-dev3](../wmedia_bench/presets/mac-dev3.json)，在 [preset.rs](src/preset.rs) 中手动配置。原生命令行程序最多使用 4 个切片，线程池大小等于切片数。它复现的是四线程配置。评测工具的[整机对照](../wmedia_bench/results/tracks_protocol.md#whole-machine-comparison)单独设置线程和切片。换预设时需重新与 bench 核对。这里的模式只控制编码决策，文件转码不测实时延迟。

## Profile 和 Level

ZeroLatency 使用 Constrained Baseline，Live 和 Recording 使用 High。编码器按宏块对齐后的尺寸、精确帧率和解码缓冲需求自动选择 Level，直播还会检查目标码率和 VBV 容量。默认参数下，720p30、720p60、1080p30、1080p60 分别声明 3.1、3.2、4.0、4.2。Recording 使用 CRF，Level 声明不限制实际码率。

用以下命令查看输出。ffprobe 将 Level 3.1 显示为 `31`。

```sh
ffprobe -v error -select_streams v:0 -show_entries stream=profile,level target/preview.mp4
```

## 关键帧间隔

程序按编码时的恒定帧率计算 GOP 上限，启动时会输出 `max GOP` 和对应的帧数。场景切换可能让 Live 和 Recording 提前插入 IDR。前视仍为 0、10、40 帧，直播的 VBV 仍为 1 秒。

| 输入帧率 | ZeroLatency 和 Live，最多 2 秒 | Recording，最多 4 秒 |
|---|---:|---:|
| 25 | 50 帧 | 100 帧 |
| 30000/1001 | 59 帧 | 119 帧 |
| 30 | 60 帧 | 120 帧 |
| 50 | 100 帧 | 200 帧 |
| 60000/1001 | 119 帧 | 239 帧 |
| 60 | 120 帧 | 240 帧 |

用精确帧率乘以秒数后向下取整。例如 30000/1001 fps 下 60 帧需要 2.002 秒，所以直播最多间隔 59 帧。检查连续多个 GOP 时，建议用至少 16 秒的画面。

## 输入和输出

- 本地 MOV、MP4 等视频由 PATH 中的 `ffmpeg` 子进程读取第一条视频轨，转换为恒定帧率的 8-bit 4:2:0。H.264 编码和 MP4 封装均由 wmedia 完成。只输出视频。
- 建议使用偶数宽高、逐行、方形像素的 SDR 素材。变帧率转为恒定帧率时可能增减帧。不保留 HDR、色彩或像素宽高比元数据。
- 目视播放建议用 `.mp4`。要检查 Annex B 裸码流，输出用 `.h264` 或 `.264`，播放器可能需要手动指定帧率。
- Y4M 和紧密排列的 I420 可直接读取，无需 FFmpeg。输入为 `-` 时从标准输入读 Y4M，带 `--raw` 时读 I420。直接读取时不支持 `--start` 和 `--duration`。

```sh
wmedia clip.y4m -o target/clip.mp4
wmedia clip.yuv --raw 1920x1080@30000/1001 -o target/clip.h264
```

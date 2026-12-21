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

编码参数取自 [mac-dev3](../wmedia_bench/presets/mac-dev3.json)，在 [preset.rs](src/preset.rs) 中手动配置。评测工具的[整机对照](../wmedia_bench/results/tracks_protocol.md#whole-machine-comparison)单独设置线程和切片。换预设时需重新与 bench 核对。这里的模式只控制编码决策，文件转码不测实时延迟。

## 切片与 Windows 线程调度

原生程序默认用 4 个切片。`--slices 1` 到 `--slices 16` 可调整上限，实际切片数受图像宏块行数限制。多切片时线程池大小等于切片数。增加切片可以提高吞吐，也会改变预测边界、画质和码率。只比较线程调度时请固定切片数。

Windows x64 上，程序从 Windows CPU Sets 读取核心拓扑和进程允许使用的处理器。每个物理核选一个逻辑处理器，优先选当前未停放的线程。切片线程共享这个集合，由 Windows 在集合内调度。仅对本程序创建的切片线程设置亲和性。主线程、外部解码进程和库调用方提供的线程池保持原样。

- 同构核心上，优先把切片分到不同物理核，减少 SMT 线程争用。参见 [SER6 Pro 上的调度对照](windows_placement.md)。
- 大小核上，性能核足够时只用性能核。切片数超过性能核数量时加入能效核。

物理核不足、无需缩小进程允许的集合、多处理器组、已有进程默认 CPU Sets 或拓扑查询失败时，沿用系统调度。可用 `--system-scheduling` 主动关闭这一优化。以下命令使用相同的 8 个切片。

```powershell
.\wmedia.exe --mode live --slices 8 input.y4m automatic.264
.\wmedia.exe --mode live --slices 8 --system-scheduling input.y4m system.264
```

可选的 [PGO 构建](../wmedia_bench/results/windows_pgo.md#reproduce-the-optional-build)支持直接训练命令行程序。普通构建也包含线程调度优化。[i5-13400F 实测](windows_hybrid.md)分别列出了调度收益和增加切片对吞吐、码率及 VMAF 的影响。

原生多切片 Live 和 Recording 转码普通文件时，主线程在编码当前帧的同时读取下一帧、估计相邻帧运动并统计宏块亮度方差。编码和写出复用原有切片线程池。直接读取 I420、Y4M 和通过 FFmpeg 解码视频均支持。预读最多多占一帧 I420 内存，1920×804 时约 2.21 MiB，另需缩小的亮度图和每帧的宏块统计。编码器的前视深度不变。

ZeroLatency、单切片、标准输入和直接读取的命名管道继续同步读帧。预读与 Windows 亲和性独立，使用 `--system-scheduling` 也会预读。参见 [SER6 Pro 的分步对照](windows_input_analysis.md)。

支持 AVX2 的 x64 处理器还会批量比较局部运动和条带水平位移。SER6 Pro 的对照测试分别记录了[局部与条带搜索](windows_avx2_motion.md)和[宏块与亚像素搜索](windows_macroblock.md)的吞吐和码流校验结果。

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

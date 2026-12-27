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
wmedia input.mov --start 12 --duration 5 --mode zero --profile baseline --bitrate 4M -o target/zero-baseline.mp4
```

默认使用 Recording 和 CRF 27。CRF 范围为 0 到 51，数值越小通常越清晰。Live 和 ZeroLatency 使用 ABR，默认 4 Mbps，可用整数 bps、`2500k` 或 `4M`。控制台显示的平均码率按 H.264 裸码流计算，不含 MP4 封装。短片实际码率可能偏离目标。

三种模式在所有平台上都使用库的默认预设 [mac-dev4](../wmedia_h264_enc/README.md#default-presets)。评测工具的[整机对照](../wmedia_bench/research/video/enc/protocols/tracks_protocol.md#whole-machine-comparison)单独配置编码器和线程，复测请先核对两边的参数。文件转码无法测出直播端到端延迟。

`--color bt709|bt601|bt2020` 在码流中写入色彩信息，默认按有限范围，加 `--full-range` 表示全范围。这两个选项只写标记，不转换像素。不指定时不写，由播放器自行判断。

## 录制与游戏细节

默认 Recording 用 40 帧前视，GOP 最长 4 秒。编码器根据运动、重复帧和场景边界，决定是否插入一至三张连续的 B 帧，其中一张可以作为其他 B 帧的参考。P 帧最多使用两个短期参考。B 帧对帧间残差做网格量化搜索。

相邻帧容易预测，或者连续跟踪时运动目标突然消失，编码器会尝试缩短两张 P 帧之间的间隔。其余场景优先保留较长的 B 帧组。细密纹理有时会干扰运动跟踪，因此还会核对位移。只有一张 B 帧时，运动场景中的两张 P 帧可以交替分配码率。

相邻镜头即使保留相同背景，亮度分布也可能相近。录制模式会在两套采样位置上检查画面布局。遇到突变时，还要比较切点前后的连续画面，降低闪光、曝光变化和快速平移被当作硬切的概率。没有后继帧时无法做这项确认。

快速横移和竖向滚屏时，编码器在缩小的亮度图上分别估算两种运动。长位移还要和附近的短位移竞争，降低重复图案造成的误判。每个宏块仍独立决定使用哪个候选。

`--tune game` 会进一步保护后续画面反复使用的细节，按局部对比度和 QP 调整亮度系数权重，并提高 B 帧划分小分区的代价。它会同时改变画质和码率。可以先用默认设置，再对同一素材比较两种输出。

```sh
wmedia input.mp4 --mode recording --crf 27 --slices 4 -o target/recording.mp4
wmedia input.mp4 --mode recording --tune game --crf 27 --slices 4 -o target/game.mp4
```

旧参数 `--recording-game` 与 `--tune game` 等效，两者不能同时使用。Live 和 ZeroLatency 都不接受这些选项。参见 [Windows 同核对照和适用范围](../wmedia_bench/research/video/enc/windows/recording.md)。

## 切片与 Windows 线程调度

原生程序默认用 4 个切片。`--slices 1` 到 `--slices 16` 可调整上限，实际切片数受图像宏块行数限制。多切片时线程池大小等于切片数。增加切片可以提高吞吐，也会改变预测边界、画质和码率。只比较线程调度时请固定切片数。

原生多切片时，Recording 在同一线程池中最多同时调度 12 张图，Live 最多 5 张。参考行准备好后，后续图像的相应切片就能开始编码。正在编码的图像占用原有队列名额，会增加重建图和临时缓冲的内存用量，也可能改变分组和码流。满足预测和量化条件的相邻全跳过切片可以合并。单切片、WebAssembly 和 ZeroLatency 保持逐帧提交。

Windows x64 上，程序从 Windows CPU Sets 读取核心拓扑和进程允许使用的处理器。每个物理核选一个逻辑处理器，优先选当前未停放的线程。切片线程共享这个集合，由 Windows 在集合内调度。仅对本程序创建的切片线程设置亲和性。主线程、外部解码进程和库调用方提供的线程池保持原样。

- 同构核心上，优先把切片分到不同物理核，减少 SMT 线程争用。参见 [SER6 Pro 上的调度对照](../wmedia_bench/research/video/enc/windows/scheduling.md#避开同一个物理核)。
- 大小核上，性能核足够时只用性能核。切片数超过性能核数量时加入能效核。

物理核不足、无需缩小进程允许的集合、多处理器组、已有进程默认 CPU Sets 或拓扑查询失败时，沿用系统调度。可用 `--system-scheduling` 主动关闭这一优化。以下命令使用相同的 8 个切片。

```powershell
.\wmedia.exe --mode live --slices 8 input.y4m automatic.264
.\wmedia.exe --mode live --slices 8 --system-scheduling input.y4m system.264
```

可选的 [PGO 构建](../wmedia_bench/research/video/enc/windows/pgo.md#构建方法)支持直接训练命令行程序。普通构建也包含线程调度优化。[i5-13400F 实测](../wmedia_bench/research/video/enc/windows/scheduling.md#大小核)分别列出了调度收益和增加切片对吞吐、码率及 VMAF 的影响。

原生多切片 Live 和 Recording 转码普通文件时，主线程在编码当前帧的同时读取下一帧、估计相邻帧运动并统计宏块亮度方差。编码和写出复用原有切片线程池。直接读取 I420、Y4M、原生视频解码和外部解码均支持。预读最多多占一帧 I420 内存，1920×804 时约 2.21 MiB，另需缩小的亮度图和每帧的宏块统计。编码器的前视深度不变。

ZeroLatency、单切片、标准输入和直接读取的命名管道继续同步读帧。预读与 Windows 亲和性独立，使用 `--system-scheduling` 也会预读。参见 [SER6 Pro 的分步对照](../wmedia_bench/research/video/enc/windows/scheduling.md#读取线程顺便做分析)。

支持 AVX2 的 x64 处理器还会批量比较局部运动和条带水平位移。SER6 Pro 的对照测试分别记录了[局部与条带搜索](../wmedia_bench/research/video/enc/windows/kernels.md#运动搜索与插值)和[宏块与亚像素搜索](../wmedia_bench/research/video/enc/windows/kernels.md#运动搜索与插值)的吞吐和码流校验结果。

## Profile 和 Level

默认所有模式均使用 High：`ZeroLatency` 写入 Constrained High（`640cXX`，VUI 显式声明 `max_num_reorder_frames = 0`、无 B 帧，对标 `x264 veryfast --tune zerolatency`）；如需兼容仅支持 Constrained Baseline 的 WebRTC 对端，可加 `--profile baseline`（仅 `--mode zero` 支持，对标 OpenH264）。Live 和 Recording 使用 High 并含 B 帧。编码器按宏块对齐后的尺寸、精确帧率和解码缓冲需求自动选择 Level，直播还会检查目标码率和 VBV 容量。默认参数下，720p30、720p60、1080p30、1080p60 分别声明 3.1、3.2、4.0、4.2。Recording 使用 CRF，Level 声明不限制实际码率。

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

默认用 wmedia 打开本地视频。只取第一条能识别的视频轨，忽略音频和透明通道。编码和 MP4 封装始终由 wmedia 完成。

| `--input-backend` | 压缩视频文件的读取方式 |
|---|---|
| `auto`（默认） | 先用 wmedia 解封装和解码。开始编码前遇到不支持的封装、编码或设备，会打印原因，再调用 PATH 中的 `ffmpeg`。 |
| `wmedia` | 只用 wmedia。缺少支持时报错，无需安装 FFmpeg。 |
| `ffmpeg` | 强制用外部程序读取第一条视频轨并转换为恒定帧率的 8-bit 4:2:0，便于对照。 |

```sh
wmedia input.flv --input-backend wmedia -o target/flv-preview.mp4
wmedia input.ts --start 12 --duration 5 -o target/ts-preview.mp4
```

- 原生读取 MP4、fMP4、MOV、MKV、WebM、MPEG-TS（含 M2TS）及 FLV，也支持裸 H.264 Annex B。优先按文件内容识别封装。
- H.264 用自带的软件解码器，支持逐行 8 位 4:2:0。在 64 位 Windows 上，HEVC（含裸 Annex B）、VP9 和 AV1 可使用 wmedia 的 DXVA 解码器，具体取决于设备、尺寸和编码配置。NV12 拆成 I420，P010 取每个样本的高 8 位，不做 HDR 色调映射。
- 原生路径按显示顺序转换为恒定帧率，再在这条时间轴上截取画面。相邻画面间有空档时，保留上一帧直到下一张画面。`--start` 从视频首个可见画面算起，`--duration` 的结束时刻不包含在片段内。文件用自己的索引定位，没有索引的文件先扫描一遍帧头，TS 按时间查找。管道和裸码流从头解码并丢弃前面的画面。帧率根据码流时序和开头一段视频包的时间戳确定，缺失时提示并按 25 fps 处理。
- 读取错误、损坏的文件结构或编码开始后的失败会终止处理，清理本次新建的文件。不会改用其他后端重试，也不会覆盖已有文件。
- 建议使用偶数宽高、逐行、方形像素的 SDR 素材。变帧率转为恒定帧率时可能增减帧。不保留 HDR、色彩或像素宽高比元数据。
- 目视播放建议用 `.mp4`。要检查 Annex B 裸码流，输出用 `.h264` 或 `.264`，播放器可能需要手动指定帧率。
- 输入为 `-` 时从标准输入读取。原生支持 FLV、TS、MKV/WebM、Annex B、Y4M 和指定 `--raw` 的 I420。MP4/MOV 需要可以定位的文件。管道无法回到开头，`auto` 不会尝试外部解码。需要外部程序处理管道时，显式选择 `--input-backend ffmpeg`。
- Y4M 和紧密排列的 I420 可直接读取，无需 FFmpeg。`--raw` 指定 I420 的尺寸和帧率。直接读取这两种格式时不支持 `--start` 和 `--duration`。

```sh
wmedia - --input-backend wmedia -o target/pipe.mp4 < input.flv
wmedia clip.y4m -o target/clip.mp4
wmedia clip.yuv --raw 1920x1080@30000/1001 -o target/clip.h264
```

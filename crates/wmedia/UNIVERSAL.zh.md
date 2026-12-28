# ChiyoCast Universal 的 CPU 视频帧与文件音频联调

[English](UNIVERSAL.md) | 简体中文

P2-1 和 P1-3 的实测代码来自 `feat/universal-media-import`，版本为 `a23521da73b3a8c9778dccbd9cc55a560153ed41`。端到端验证与计时均使用此版本，之后的提交仅补充 DSP 测试、微基准及文档。压缩合并后可改锁对应的主线提交。本地可把 Cargo 依赖指向该版本的 `crates/wmedia`。改用 Git 依赖前，接入方的仓库需要能访问这个提交。

首轮可接入 CPU 视频转换和 WAV、MP3、FLAC、单逻辑流 Ogg Vorbis / Opus、M4A / MP4 中的 AAC。HE-AAC 需要单独启用。MKV 和 WebM 音轨暂缓接入，原因见[兼容性与后续验证](#兼容性与后续验证)。

## 首次联调

在仓库根目录使用 POSIX shell。以下命令只用 FFmpeg 生成两份输入。已有文件可直接替换路径，按探测结果指定轨道 ID。

```sh
demo=$(mktemp -d)
ffmpeg -v error -nostdin -f lavfi -i "anoisesrc=r=44100:seed=47,atrim=end_sample=1003" -ac 1 -c:a pcm_s16le "$demo/short.wav"
ffmpeg -v error -nostdin -f lavfi -i "anoisesrc=r=48000:seed=47,atrim=end_sample=48013" -ac 2 -c:a aac -movie_timescale 48000 "$demo/only.m4a"
cargo run --release --locked -p wmedia --features scale --example scale
cargo run --release --locked -p wmedia --features scale,h264_enc --example scale_encode
cargo run --release --locked -p wmedia --features audio_file --example audio_file -- "$demo/short.wav" 333 1
cargo run --release --locked -p wmedia --features audio_file --example audio_file -- "$demo/only.m4a" 24007 1
```

| 示例 | 预期结果 |
|---|---|
| [scale](examples/scale.rs) | 带行填充的 1080p NV12 → 640×360 紧密 RGBA8，921,600 字节，全范围，RGB 矩阵 0 |
| [scale_encode](examples/scale_encode.rs) | 帧池 → BT.709 有限范围 YUV420P → Annex B IDR。PTS 从 1/30 秒时基的 1 换算至 1/90,000 秒时基的 3,000 |
| [audio_file](examples/audio_file.rs) 读取 WAV | 44.1 kHz 单声道，顺播 1,003 帧，从第 333 帧读到结尾 670 帧，回放 1,003 帧 |
| 同一示例读取 M4A | 48 kHz 双声道，顺播 48,013 帧，从第 24,007 帧读到结尾 24,006 帧，回放 48,013 帧 |

## Cargo 特性与职责

门面默认不启用编解码器。如果同级目录的检出副本名为 `wmedia`，可使用下面的本地依赖。

```toml
wmedia = { path = "../wmedia/crates/wmedia", default-features = false, features = ["scale", "audio_file"] }
```

| 特性 | 接入边界 |
|---|---|
| `scale` | 只需 core 和 DSP。[转换计划](../wmedia_scale/README.md)可复用，只在调用期间借用输入和输出。编码示例另开 `h264_enc`。 |
| `format` | 探测或解封装，包含 Opus 和 Vorbis 头解析。无需音视频解码器。宿主提供文件大小和字节窗口。 |
| `audio_file` | 包含 `format`、新增的[文件解码器](../wmedia_audio_file/README.md)和 [Vorbis 解码器](../wmedia_vorbis/README.md)，复用 AAC-LC 和 Opus。无需视频解码器、设备、GPU 或重采样器。 |
| `audio_file,he-aac` | 显式启用 SBR 和参数立体声。关闭时，声明了 HE-AAC 的配置会报不支持，只在包内携带扩展的文件可播放 LC 核心。注意最终构建的特性合并。 |

1. **分析和编码**。两条路径独立使用。尺寸、格式或颜色变化后重建计划。满足 `Plan::passthrough` 时可复用原帧。外部平面使用正向字节跨度。`Plan::frame` 接收帧池槽，冻结后保留 PTS、时基、损坏标记，并写入输出颜色标签。裸平面的元数据由宿主填写。编码器颜色使用 `plan.output().color`。丢弃直通 Alpha 需要显式声明。Universal 负责合成、裁剪、方向、色调映射和纹理同步。
2. **播放**。在共用的 `FileSession` 中，探测可在 `Event::Info` 后停止。按稳定轨道 ID 向 `FileDecoder` 投递，包括预卷。遇到 `Full` 时保留原包，取出输出后重试。文件读完后结束输入并排空至 `End`。返回的有效采样全部消费一次。每块交给下游前检查 `pcm.media()` 和 `decoder.speakers(pcm.media())`，未知布局由应用决定。
3. **定位**。把文件起点换到目标时钟并加一次相对位置。读端 `seek` 和新解码器使用同一个绝对时间戳。遇到 `NeedsScan` 由宿主显式发起 `scan()`。跳转时清空旧解码和重采样队列。无缝循环时保留重采样器历史，按累计端点取整。短 WAV 连播 40 轮交付 40,120 帧，Universal 的 48 kHz 音频图应得到 43,668 帧。
4. **错误**。不可读轨道有原因，MP4 和 WAVE 还保留原始编码标识。同一文件仍可选择其他轨道。解码包出错后暂停该轨并重置。结构错误或扫描失败时重建读端。已输出的 PCM 属于有效前缀，损坏包不能按有效静音补齐。

## 验收记录（2026-12-27 – 2026-12-28 UTC）

P2-1 和 P1-3 的同版 Release 验收先在 GCP Linux x86-64（C2D，AMD EPYC 7B13）和 arm64（C4A，Axion），再在 Apple M1（macOS 27.2.1）上通过。三台机器使用 Rust 1.100.1。Linux 的 FFmpeg 为 `n9.1-63-g97bfcd7fe3`，macOS 为 `7.1.1`。每台机器都覆盖 HE-AAC 开关两种构建，首次联调示例均得到上表所列结果。

Mac 上使用 Node 24.22.1 运行 `wasm32-unknown-unknown` 产物。缩放示例和六种生成文件的内存测试均通过。WAVE、FLAC、MP3、Vorbis、Opus 和 AAC-LC 均为 48 kHz 双声道，顺播 48,013 帧，定位后 24,006 帧，重播 48,013 帧。此检查覆盖 Wasm 执行，未调用浏览器 API。

### P2-1 · CPU 视频

- **S1–S5** 的[公开接口测试](../wmedia_scale/tests/conversion.rs)覆盖行填充、奇数边缘、BT.601/709 颜色、16 种输入输出组合、元数据、缓冲复用和无效参数。2×2 灰阶缩到一个像素的值为 96。带行填充的 1080p NV12 与独立参考的最大、平均绝对误差分别为 1、0.0000022 个码值。
- **S7** 覆盖摄像头字节顺序、奇宽拒绝、直通 YUVA 透明边缘、BT.2020 非恒定亮度和 Catmull–Rom。YUY2 和双三次图案的最大、平均误差均为 0，BT.2020 图案分别为 1、0.0555556 个码值。未缩放的 Alpha 精确一致。
- **S6** 单线程交替测量三轮，每轮每种实现各转换 30 帧。表中为中位数，准备开销取自动选择路径。逐字节比较包含行填充，自动选择与标量结果一致。四条路径预热后均无分配、无额外整帧复制。只有缩放保留系数表，工作区不含输入与输出。AVX2 或 NEON 用于 UV 交错与拆分。两条转色路径共用可移植的计算实现。

另在每台机器运行了 2,048 组[色度行属性测试](../wmedia_dsp/README.md#cpu-pixel-conversion)，每个平面的起始偏移独立，包含长度错误时拒绝写出的检查。12 项 Criterion 微基准均通过测试模式，未据此判定速度。

所有输入均为 1920×1080，仅 NV12 → RGBA 缩至 640×360。固定配置只需准备一次。

| 平台 | 路径 | 准备 µs | 准备分配次数 | 工作区 B | 自动选择 µs/帧 | 强制标量 µs/帧 |
|---|---|---:|---:|---:|---:|---:|
| x86 | RGBA → YUV420P | 7.980 | 0 | 0 | 16575.0 | 16540.2 |
| x86 | NV12 → RGBA | 22.000 | 4 | 24000 | 5230.0 | 5229.4 |
| x86 | YUV420P → NV12 | 7.640 | 0 | 0 | 98.6 | 96.9 |
| x86 | NV12 → YUV420P | 7.550 | 0 | 0 | 96.6 | 746.7 |
| ARM | RGBA → YUV420P | 1.062 | 0 | 0 | 11581.2 | 11591.3 |
| ARM | NV12 → RGBA | 10.215 | 4 | 24000 | 3952.3 | 3951.6 |
| ARM | YUV420P → NV12 | 0.968 | 0 | 0 | 118.6 | 125.4 |
| ARM | NV12 → YUV420P | 0.821 | 0 | 0 | 90.8 | 89.8 |
| M1 | RGBA → YUV420P | 2.750 | 0 | 0 | 8983.3 | 8985.2 |
| M1 | NV12 → RGBA | 9.958 | 4 | 24000 | 3093.2 | 3089.2 |
| M1 | YUV420P → NV12 | 3.209 | 0 | 0 | 94.8 | 114.2 |
| M1 | NV12 → YUV420P | 5.458 | 0 | 0 | 102.6 | 109.2 |

### P1-3 · 文件播放

三台机器都成功探测 23/23 份原始开发集文件。其中 20 份纯音频、2 份含视频的 MP4、1 份只探测的 WebM。22 条音轨中，11 条打开后即可定位，11 条随机定位前需要显式调用 `scan()`。顺播无需先扫描。每台机器执行了 132 次定位，结果与顺播逐采样一致，覆盖最后一帧、有效末尾和越界。7 条无损音轨还通过独立的 f32 哈希核对。其余 15 条音轨使用顺播作为定位基准，另用下表的生成信号与 ISO 向量核对绝对时间与输出格式。

| 编号 | 三台机器实测 |
|---|---|
| A1.1–A1.2 | 无后缀、错误后缀均能按内容识别，封面不影响播放。WAVE 8/16/24/32 位整数、Float32 和 FLAC 16/24 位与独立换算的采样一致，覆盖左右差异、峰值和短尾块。 |
| A1.3 | MP3 CBR 和 VBR、Vorbis、两份 Opus、两种 AAC-LC 的左右声道共 42 个独立标记，每台机器的偏移全部为 0，最低相关系数 ≥ 0.8549。与 FFmpeg 共同区间的相对 RMS 误差，MP3、Vorbis 和关闭 PNS 的 LC ≤ 1.5 × 10⁻⁶，Opus ≤ 0.00367。 |
| A1.3 HE | 开启 HE 时显式与包内声明结果一致。SBR 输出 48 kHz 双声道 1,544,192 帧。PS 输出 32 kHz 434,176 帧，在第 216,126 帧从单声道切到双声道。关闭 HE 时显式声明明确报错，隐式扩展保留 24/16 kHz 的 LC 核心。 |
| A2.1 | 相同 AAC 包在纯 M4A、含不支持视频的 MP4、带封面和带 12,000 帧空编辑的文件中，对齐后均得到完全相同的 144,013 帧。`bipbop-late` 从 22,050 Hz 时钟的 25,313 开始。 |
| A2.2–A2.3 | 每台机器对生成输入和 ISO 向量另做 204 次定位，相对顺播的 RMS 误差小于 2.0 × 10⁻⁹。Opus 预跳 312 帧后有效 48,013 帧，从 24,007 读到结尾为 24,006 帧，两轮共 96,026 帧，−6 dB 增益只生效一次。每轮 1,003 帧的 WAV 连播 40 轮共 40,120 帧。 |
| A3.2 | 伪造长度、截断头、过多 ID3 标签、不支持编码均可区分。截断 MP3 报错前有 24,192 帧有效前缀，Ogg 尾页校验错误时尚未输出，FLAC 在损坏块前停止。第一轨 `alac` 不可用时，第二轨 AAC 的 PCM 仍完全一致。 |

损坏 FLAC 测试翻转了 9,893 帧文件的最后一个 CRC 位。两台 Linux 机器均返回 8,192 帧（2 × 4,096），Mac 返回 9,216 帧（2 × 4,608）。ffprobe 独立核对了包位置，确认两个版本的 FFmpeg 划分的块长不同，两边都恰好在损坏的末块前停止。

两份 MP3 主样片均精确恢复 144,113 帧。仅剩 13 帧短尾的额外样片，Linux 编码器要求跨包丢弃 1,186 帧，Mac 编码器只写入 1,152 帧。两个解码器均按各文件声明返回 144,013 或 144,047 帧，未施加固定补偿。

Mac 的 AAC-LC 启用感知噪声替代（PNS）时，此前定位后相对顺播的 RMS 误差为 0.00765。改为根据轨内采样位置生成噪声后，定位与顺播完全一致，添加 250 ms 空编辑后仍一致。PNS 输入由不同解码器合成的噪声不同。共同区间与 FFmpeg 的相对 RMS 误差为 0.2215–0.3146，最大声道能量差为 0.00435 dB。

HE-AAC 与外部解码对齐时，最佳偏移为合成延迟 962 帧。PS 向量的立体声部分抽样相对 RMS 误差约 0.05913。现有 PS 解码器未处理相位差，此项与定位精度分开记录。两份延迟出现的 SBR 样片均能切换时钟且采样无重叠。例如 16 kHz 的 108,544 帧恰好在新 32 kHz 时钟的 217,088 处结束。

### A3.1 · 范围读取与内存

两份 180 秒、48 kHz 的 CBR MP3，跳到绝对采样位置 7,200,037。表中为 Linux x86-64 按请求大小提供窗口时的**新增读取字节 / 存活堆内存峰值字节**。读取量包括重复区间。峰值包括每次独立运行时所需的前置阶段和宿主缓冲。显式扫描单列计数。复现命令输出每次请求的左闭右开区间和进程 RSS。

| MP3 | 文件字节 | 探测 | 首块 PCM | 显式扫描 | 定位后首块 PCM |
|---|---:|---:|---:|---:|---:|
| 可直接定位 | 2,880,768 | 65,539 / 80,321 | 65,536 / 104,422 | 0 / 80,322 | 65,536 / 113,089 |
| 无索引 | 2,880,384 | 65,539 / 74,367 | 65,536 / 100,324 | 2,891,648 / 343,749 | 65,536 / 343,743 |

两份文件均先读 [0,65536)，再从距末尾 128 字节处读 3 字节。定位阶段分别从字节 2,384,256 和 2,386,944 开始读，第二份需先扫描一次。带大封面的 `cover-flac` 共 16,317,700 字节，探测只读了 65,536 字节，顺播峰值堆内存为 181,801 字节。

### 整文件计时

倍速为有效播放时长除以实际经过时间。每侧从新进程启动算起，包含探测、单音轨读取、解码、丢弃输出和退出。三轮交替运行，表中汇总 22 条音轨各自的中位数。短输入常由进程启动时间主导。这组数据只跟踪整条路径，不设速度门槛。判断解码器性能请使用单独的编解码器评测。

| 平台 | wmedia 中位数 | FFmpeg 中位数 | wmedia 最低 | wmedia 最高 |
|---|---:|---:|---:|---:|
| x86 | 726.4× | 197.6× | 125.5× | 3146.8× |
| ARM | 757.7× | 266.4× | 153.3× | 4413.2× |
| M1 | 478.7× | 52.3× | 35.7× | 3247.1× |

## 复现验收

请在包含本手册的检出目录运行。若只检出实测代码版本，跳过开头两条后续新增的 DSP 测试命令。使用项目锁定的 Rust、Python 3.14、curl、FFmpeg 和 ffprobe。编码器要求见[样片生成说明](../wmedia_bench/README.md#generated-file-checks)。使用 Cargo 默认的目标目录，结果目录需为空。仅 `sync` 下载缺少的输入。媒体文件不入 Git。本次使用 [23 份原始开发集文件](../wmedia_bench/datasets/README.zh.md#完整媒体文件)，共 33,664,661 字节，未打开留出集。

```sh
PROPTEST_CASES=2048 cargo test --locked --release -p wmedia_dsp --test pixel
cargo bench --locked -p wmedia_dsp --bench pixel -- --test
cargo test --release --locked -p wmedia_scale -p wmedia_format -p wmedia_audio_file -p wmedia_vorbis
cargo test --release --locked -p wmedia_audio_file --features he-aac
cargo build --release --locked -p wmedia_bench --example scale_cpu
B=crates/wmedia_bench
bench() { python3 "$B/tools/bench.py" "$@"; }
bench video scale check --input rgba-i420 --input nv12-rgba --input i420-nv12 --input nv12-i420
python3 "$B/tools/common/files.py" sync --split dev
python3 "$B/tools/common/files.py" verify --split dev
cargo build --release --locked -p wmedia_bench --example file_audio
cp target/release/examples/file_audio target/file_audio_lc
cargo build --release --locked -p wmedia_bench --example file_audio --features he-aac
bench file check --split dev --evidence target/file-check
python3 "$B/tools/file/interop.py" --lc-bin target/file_audio_lc --evidence target/file-interop
```

按[像素转换](../wmedia_bench/README.md#cpu-pixel-conversion)和[文件播放](../wmedia_bench/README.md#file-playback)的说明在空闲机器上计时。FFmpeg、ffprobe 与测量分配的工具只用于测试。上面命令可重新生成详细的读取范围记录。

### Windows x64 交接

以下 PowerShell 命令供应用团队在 Windows 实机验收，尚未在 Windows 运行。使用全新检出目录，确保 PATH 中有 curl、FFmpeg、ffprobe 和 Python 启动器。

```powershell
cargo test --locked --release -p wmedia_dsp --test pixel
cargo bench --locked -p wmedia_dsp --bench pixel -- --test
cargo test --locked --release -p wmedia_scale -p wmedia_format -p wmedia_audio_file -p wmedia_vorbis
cargo test --locked --release -p wmedia_audio_file --features he-aac
cargo run --locked --release -p wmedia --features scale --example scale
cargo run --locked --release -p wmedia --features "scale,h264_enc" --example scale_encode
$demo = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $demo | Out-Null
ffmpeg -v error -nostdin -f lavfi -i "anoisesrc=r=44100:seed=47,atrim=end_sample=1003" -ac 1 -c:a pcm_s16le "$demo\short.wav"
ffmpeg -v error -nostdin -f lavfi -i "anoisesrc=r=48000:seed=47,atrim=end_sample=48013" -ac 2 -c:a aac -movie_timescale 48000 "$demo\only.m4a"
cargo run --release --locked -p wmedia --features audio_file --example audio_file -- "$demo\short.wav" 333 1
cargo run --release --locked -p wmedia --features audio_file --example audio_file -- "$demo\only.m4a" 24007 1
cargo build --release --locked -p wmedia_bench --example scale_cpu
py -3.14 crates/wmedia_bench/tools/bench.py video scale check --input rgba-i420 --input nv12-rgba --input i420-nv12 --input nv12-i420
py -3.14 crates/wmedia_bench/tools/common/files.py sync --split dev
py -3.14 crates/wmedia_bench/tools/common/files.py verify --split dev
cargo build --release --locked -p wmedia_bench --example file_audio
Copy-Item -LiteralPath target/release/examples/file_audio.exe -Destination target/file_audio_lc.exe
cargo build --release --locked -p wmedia_bench --example file_audio --features he-aac
py -3.14 crates/wmedia_bench/tools/bench.py file check --split dev --evidence target/file-check
py -3.14 crates/wmedia_bench/tools/file/interop.py --lc-bin target/file_audio_lc.exe --evidence target/file-interop
```

## 兼容性与后续验证

- **接口变化**。新增 `PlaneMut` 和 `FrameMut::planes_mut` 供直接写出。YUY2 使用独立的 CPU 视图，未扩展硬件输入格式。`MediaReader` 识别更多容器。`TrackInfo::codec_tag` 保留 MP4 FourCC 和 WAVE 编码标识。普通 MP4 音轨的时长取编辑区间与可用采样的交集，因此按电影时钟取整后的时长可能变短。原始 AAC 解码器只在显式排空延迟时追加尾块。原始 Opus 和 RTP 语义不变。
- **颜色与布局**。YUV420P、NV12、RGBA、BGRA 的 16 个方向均支持同尺寸和缩放。和 GPU 比较时请对齐[采样规则](../wmedia_scale/README.md#color-and-sampling)。同尺寸交换通道保留透明像素的 RGB 和 Alpha。缩放时以预乘颜色滤波，输出直通 Alpha。暂不支持预乘输入、YUV 之间改矩阵或范围、色域变换、HDR 和色调映射。RGB24、BGR24、ARGB、GBRP、GBRPA 需在外部转换。两端兼容时可直接传递 P010 帧，不能通过本模块转换。
- **音频**。[各格式的有效采样计算](../wmedia_audio_file/README.md#time-and-trimming)只针对文件。MP3 缺少可靠信息时保留完整采样，不猜测裁剪量。低采样率 MP3 的标签可能给出长于原始输入的区间。Ogg 只支持一个逻辑流，Opus 和 Vorbis 的联调范围为单声道和双声道，Vorbis 支持 floor 1。暂不支持 ALAC、AIFF、APE、RF64、Ogg 多逻辑流或串接流。多声道 AAC 按声明的扬声器顺序输出，WAVE 使用已支持的声道掩码，FLAC 保留文件顺序，超过双声道时扬声器位置标为未知。
- **混合容器**。本次联调仅覆盖 MP4 中的 AAC。其他容器可按各自的读端能力探测。额外检查发现，FFmpeg 7.1.1 生成的 MKV 可以含有 −21 ms 的 AAC 首包，WebM 的 Opus 也可以在零点前开始。读端的有效起点为 0，外部工具会报告负的包起点。在 Mac 上，主线 `ffa62c0` 和本分支的额外测试 `interop::matroska` 都因这个差异失败。将这些轨道直接交给 `FileDecoder` 还可能输出预卷，时间戳取整会造成不连续。此类音轨暂缓接入，WebM 视频探测不受影响。
- **定位成本**。MP4 需要在内存中读取电影索引，包括内嵌元数据，封面不解码。默认索引上限 1 GiB。若宿主使用 64 MiB 窗口，可在探测前设置 `MediaReader::new(size).with_mp4(|d| d.with_index_limit(64 << 20))`。启用 HE-AAC 后，声明 SBR 或核心采样率 ≤24 kHz 的 MP4 音轨会从首包重放以恢复稀疏配置。内存有界，工作量随跳转距离增长，低采样率 LC 也受影响。宿主可在包之间取消。普通 44.1/48 kHz LC 使用索引和短预卷。
- **分发**。没有新增第三方运行时 crate。请保留 [mp3dec 的 MIT 声明](../wmedia_audio_file/LICENSE-mp3dec)、[DSP 声明](../wmedia_dsp/LICENSE-libvpx)，并根据启用的容器、Opus、AAC、H.264 等组件保留[已有声明](../../README.zh.md#许可证与知识产权)。素材缓存和测试用可执行文件与应用分开管理。
- **待 Universal 验证**。Windows x64 由同事在实际机器验收。接入真实相机、透明边缘、CPU/GPU 颜色对照、每个派生尺寸一次转换和编码池复用。在 Desktop 与原生 Offscreen 核对暂停恢复、换源、循环、取消定位、48 kHz 音频图和混音时序。浏览器授权与播放另行验证。

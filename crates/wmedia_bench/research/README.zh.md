# 研究笔记

[English](README.md) | 简体中文

这里记录为了让编解码器更快、效果更好试过哪些办法，哪些有用，哪些没用。怎么运行测试见 [bench 说明](../README.md)。

以下 `results.csv` 保留原始实验数据和当时的测量口径。新工具把持续跟踪数据写到同目录的 `history.csv`。用 `bench.py` 的 `report --results 路径` 可以离线查看任一版本。H.264 正式验收保留独立的逐点证据和记分表。

## 音频文件与 CPU 转换

[文件播放评测](../README.md#file-playback)按完整进程计时，与编解码器速度基线分开记录。

[CPU 像素转换对照](video/scale/README.zh.md)记录 libyuv 基线、两个 Rust 候选库以及采样和步长差异。

## 双基准速度基线

**120 个点中有 44 个同时达标。** 只看 FFmpeg 会有 101 个达标，只看原生库会有 51 个达标。下表按配置逐点计数。每台机器的 40 个点里有 24 个是 Opus 解码，合计数不能用来给 CPU 排名。

| CPU | Opus 编码 | Opus 单声道解码 | Opus 双声道解码 | VP8 解码 | VP9 解码 | 合计 |
|---|---:|---:|---:|---:|---:|---:|
| EPYC | 3/4 | 10/12 | 4/12 | 1/6 | 3/6 | 21/40 |
| Axion | 4/4 | 3/12 | 0/12 | 3/6 | 4/6 | 14/40 |
| M1 | 4/4 | 1/12 | 0/12 | 1/6 | 3/6 | 9/40 |
| 合计 | 11/12 | 14/36 | 4/36 | 5/18 | 10/18 | 44/120 |

两侧对照揭示了不同的问题。Opus 解码的 72 个点全部达到 FFmpeg 的 90%，只有 18 个达到 libopus 的 90%。VP8 有 12/18 达到 libvpx 的 90%，只有 5/18 达到 FFmpeg 的 90%。VP9 的 6 个八线程点均达标，6 个单线程点均未达标。本轮只覆盖 Linux 和 macOS，Windows 和 Web 需要单独实测。

本轮于 2026-12-27（UTC）使用同一份工作区快照，rustc 1.100.1，release 构建，开启 `rayon`。测量时双基准工具尚未提交，[本地测量记录](../README.md#dual-speed-comparisons)与干净提交的历史分开保存。

| 主机 | CPU 配置 | 原生库编译器 | 外部 FFmpeg |
|---|---|---|---|
| EPYC | AMD EPYC 7B13，Ubuntu 24.04，4 核 8 线程 | GCC 13.3 | 9.1，Linux x86-64 |
| Axion | Google Axion Neoverse V2，Ubuntu 24.04，8 核 | GCC 13.3 | 9.1，Linux Arm64 |
| M1 | Apple M1，macOS 27.2.1，4 性能核和 4 能效核 | Apple Clang 21 | 7.1.1，链接 libopus 1.5.2 |

FFmpeg 的 Opus 线程还要处理包和采样缓冲区。它内置的 VP8、VP9 解码器与 libvpx 谁更快，取决于素材和线程数。采用[双基准](../README.md#dual-speed-comparisons)可以同时看出两边的差距。同机逐点比较，wmedia 的吞吐量必须分别达到**两个对照各自的 90%**，按舍入前的数值判定。

每台机器共 40 个点。包括 4 段 [Opus 低延迟编码输入](audio/enc/opus.md#dual-speed-baseline)、全部 12 条 [Opus 解码向量](audio/dec/opus.md#dual-speed-baseline)的单声道与双声道输出，以及 [VP8](video/dec/vp8.md#speed) 和 [VP9](video/dec/vp9.md#software) 各两段测速码流的 1、4、8 线程软解。4 段编码输入里有两段本地游戏音频，音频开发集仅覆盖一部分。没有使用留出集，也没有把 GPU 数据混进来。

wmedia、原生库和 FFmpeg 在同一台机器上串行轮换，三个程序各测三轮，分别取中位数。表中每个点只计一次。两个比值中较小的一个落在 89% 至 91% 之间时，含两个端点，再独立测六轮。复测单列，保留主结果。若两次判定不同，下一轮优化前应先复核该点的余量。

**16 个复测点里有 2 个从达标变为未达标。** EPYC 复测了 8 个点，Axion 复测了 5 个，M1 复测了 3 个。Axion 的 [Opus 单声道解码 opus-02](audio/dec/opus.md#dual-speed-baseline) 从 libopus 的 90.066% 降到 89.978%。M1 的 [VP8 四线程解码 Freedoom](video/dec/vp8.md#speed) 从 FFmpeg 的 90.57% 降到 87.97%。其余 14 个点的判定不变。测量期间 Mac 仍在使用，工具因后台负载超限丢弃并重测了主测中的 22 次计时和复测中的 6 次计时。

三台机器都在本机从源码构建 libopus 1.6.1 和 libvpx 1.17.0，启用 AVX2 或 NEON。两台 Linux 测试机均使用[同系列构建](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases)的独立 FFmpeg 程序 `n9.1-63-g97bfcd7fe3-20261227`，并分别重建两套原生库，同机的配置及产物哈希完全一致。云端每个点还单独保留一次独立测量，用于观察波动。另有一轮视频试跑在计时前整段读入 IVF，已排除。[当前方法](../README.md#follow-the-decoders)把逐包读取计入耗时。

## 2026-12-27 软件编解码测速

本轮测试的版本已合入 AAC-LC 优化，当时还没有 VP8 和 VP9 软件解码器。[M1 上的 H.264 软解结果](video/dec/h264.md#software-on-apple-m1)补充了之前的 Linux 测量。三种 CPU 都测了 [AAC-LC 编码](audio/enc/aac.md#stereo-speed-on-three-cpus)、[AAC-LC 解码](audio/dec/aac.md#aac-lc-on-three-cpus)、[Opus 低延迟编码](audio/enc/opus.md#low-delay-stereo-on-three-cpus)和 [Opus 解码](audio/dec/opus.md#official-vectors-on-three-cpus)。Mac 上通过 FFmpeg 对照音频解码速度时使用了实验性计时方法。

## 内容放在哪里

| 目录 | 内容 | 语言 |
|---|---|---|
| [audio/enc](audio/enc/) | 音频编码器，每种格式一篇笔记，以及[原始测量记录](audio/enc/results.csv) | 英文 |
| [audio/dec](audio/dec/) | 音频解码器，每种格式一篇笔记 | 英文 |
| [demux](demux/) | 全部容器的读取器 | 英文 |
| [mux](mux/) | MP4、FLV 和 MPEG-TS 封装器，以及[原始测量记录](mux/results.csv) | 英文 |
| [video/dec](video/dec/) | 视频解码器，每种格式一篇笔记，以及[原始测量记录](video/dec/results.csv) | 英文 |
| [video/enc/protocols](video/enc/protocols/) | 怎么测、怎样算通过 | 英文 |
| [video/enc/common](video/enc/common/) | 所有平台通用的编码思路 | 英文 |
| [video/enc/mac](video/enc/mac/) | NEON、线程和 Apple Silicon 上的结果 | 英文 |
| [video/enc/windows](video/enc/windows/) | AVX2、CPU 调度、PGO、NVENC、Media Foundation 和 Windows 上的结果，以及编码器的[原始测量记录](video/enc/results.csv) | 中文 |
| [video/enc/gte](video/enc/gte/) | 几何张量编码器研究线 | 英文 |

### 音频

- [AAC](audio/enc/aac.md)：和其他编码器比较噪声与速度，以及哪些做法有效
- [Opus 编码器](audio/enc/opus.md)：和 libopus 比较噪声与速度，以及码率分配的影响
- [AAC 解码器](audio/dec/aac.md)：和 FFmpeg 比较速度，以及 ISO 码流和耗时分布
- [Opus 解码器](audio/dec/opus.md)：和 libopus 比较速度，以及测试向量、丢包和损坏数据

### 封装器

- [MP4、FLV 与 MPEG-TS](mux/mux.md)：长时间录制的耗时、内存和文件大小

### 读取器

- [全部容器](demux/demux.md)：打开、跳转和通读，以及两小时、33 条音轨的文件

### 视频解码器

- [H.264](video/dec/h264.md)：与 FFmpeg 对比速度、内存和延迟，以及还要改进什么
- [H.265](video/dec/h265.md)：显卡解码与 FFmpeg 对比，以及驱动没有说明的问题
- [VP8](video/dec/vp8.md)：软件解码、速度和时间分布
- [VP9](video/dec/vp9.md)：软件解码、显卡解码、中途改变尺寸，以及驱动没有说明的问题
- [AV1](video/dec/av1.md)：显卡解码与 FFmpeg 对比，以及驱动没有说明的问题

### 视频：通用思路

- [运动搜索](video/enc/common/motion_search.md)：从哪里开始搜、怎么比较候选、搜多久
- [B 帧与参考帧](video/enc/common/b_pictures.md)：分组长度、金字塔、直接预测
- [码率分配](video/enc/common/rate_allocation.md)：哪些块和帧多给比特、缓冲区控制
- [模式选择与量化](video/enc/common/mode_decision.md)：跳过、帧内、帧间的取舍，网格量化
- [场景变化](video/enc/common/scene_changes.md)：切镜、静止画面、GOP 长度

### 视频：Mac

- [验收结果](video/enc/mac/acceptance.md)：最近一次完整结果、[全部测试点](video/enc/mac/acceptance.csv)和历史
- [内核](video/enc/mac/kernels.md)：NEON、变换、去块滤波、CABAC
- [线程](video/enc/mac/threads.md)：帧流水线、切片、延迟
- [其他编码器](video/enc/mac/other_encoders.md)：与 rusty_h264 的对比

### 视频：Windows

- [录制](video/enc/windows/recording.md)：最近一次完整结果，以及下一版怎么测
- [直播与零延迟](video/enc/windows/live_and_zero_latency.md)：在 Windows 上开发的可选预设
- [内核](video/enc/windows/kernels.md)：AVX2、去块滤波、CABAC
- [调度](video/enc/windows/scheduling.md)：选哪些核心、输入流水线、切片数
- [PGO](video/enc/windows/pgo.md)：按实际运行数据优化的构建
- [H.264 软件编码器](video/enc/windows/h264.md)：每次提交与 x264 对比的速度和画质
- [NVENC](video/enc/windows/nvenc.md)：与 FFmpeg 对比速度和延迟，以及 D3D12 为什么更慢
- [Media Foundation](video/enc/windows/media_foundation.md)：Windows 自带的编码器与 FFmpeg 对比，以及码率控制的表现

### 视频：研究线与测试方法

- [GTE 实验](video/enc/gte/experiments.md)，以及[研究计划](../../wmedia_h264_enc/RESEARCH.zh.md)
- [三条产品线的测试协议](video/enc/protocols/tracks_protocol.md)：验收规则
- [回归素材](video/enc/protocols/regression_inputs.md)、[公开素材](video/enc/protocols/public_inputs.md)和[素材候选](video/enc/protocols/source_shortlist.md)
- [四款 H.264 软件编码器横评](video/enc/protocols/encoder_comparison.md)，分开看单线程、整机单路、多路并发和预设。
- [单切片测试](video/enc/protocols/single_slice.md)：排除线程和缓冲影响的对比

## 管理规则

1. **先分音频和视频，再分 `enc` 和 `dec`，然后是平台和主题。** 改变视频编码方式的思路放进 `video/enc/common/`，不管是在哪个平台上发现的。只有依赖平台的内容才放进 `video/enc/mac/` 或 `video/enc/windows/`。音频和解码器的笔记先不细分，等某个平台需要单独记录时再分。
2. **一个主题一篇笔记。** 新实验写进已有的同主题笔记，不按轮次、日期或版本新建文件和目录。
3. **每个实验写清五件事。** 想解决什么、思路、效果、采用了没有、为什么。失败的实验也要留下，免得以后重复尝试。
4. **不依赖提交号。** PR 用压缩合并，分支上的提交以后会消失。请写成“加入帧流水线之前的版本”这样的说法，有选项名或预设名就一起写上。
5. **少留数据。** 关键数字写进正文。只有支撑当前结论的 CSV 才提交，每个平台只留最近一次验收数据。各个 `results.csv` 例外，保留全部记录来看变化趋势。原始日志和中间表格留在自己的机器上。有了新的验收结果就替换旧数字，在历史里留一行摘要。
6. **文件名用下划线**，例如 `motion_search.md`。

速度和画质数字都要写明机器和对照编码器。一个平台上的结果不能直接当作另一个平台的结论，要实测过才算。

### 模板

```md
### 思路的简短名称

- **问题：** 哪里不好，出现在哪些素材上。
- **思路：** 改了什么，一两句话说清。
- **效果：** 决定取舍的数字，写明对照。
- **状态：** 采用、可选或放弃，以及原因。写上选项名。
```

## 待办

- 分别分析 [Opus 单声道和双声道解码](audio/dec/opus.md#dual-speed-baseline)。两台 Arm 机器先看 `opus-04` 的 SILK，EPYC 先看 `opus-11` 的双声道 CELT。EPYC 还需要复核 [Minetest 编码](audio/enc/opus.md#dual-speed-baseline)。
- 用 Mini Metro 分析 [VP8](video/dec/vp8.md#speed) 单线程耗时。在 EPYC 和 M1 上检查增加线程能分摊多少工作，这两台机器的两段码流在 8 线程下均落后于 FFmpeg。
- 在 Windows 上复测优化后的 [H.264](video/dec/h264.md#software-on-apple-m1) 和 [AAC-LC](audio/dec/aac.md#aac-lc-on-three-cpus) 软件解码器。GCP 的 x86-64 测试使用的是 Linux。
- 在 Windows 上用 22 段素材完整验收加入 `mac-dev4` 之后的 Recording。四段素材的[初测](video/enc/windows/recording.md#验收-mac-dev4-之后的版本)已经完成。
- 解决 `mac-dev4` 在 Windows 桌面内容上的两个问题：Live [变慢](video/enc/windows/live_and_zero_latency.md#在-windows-上打开-mac-dev4)，Recording [多用码率](video/enc/windows/recording.md#在-windows-上打开-mac-dev4)。因为优先保证游戏直播，它已经是 Windows 的默认预设。
- 缩小 ZeroLatency 在高动态游戏上[与 x264 zerolatency 的差距](video/enc/windows/live_and_zero_latency.md#mac-dev4-的-zerolatency)。
- 根据前视预测切片高度，让以 P 帧为主的素材[不再等最慢的切片](video/enc/mac/threads.md#next-step)。
- Recording 中两段 Shaka 和 Omuomu 的 SSIM 仍未达标，Live 中 Pac-Man 256 和 Zero AD 的画质仍未达标，见[验收结果](video/enc/mac/acceptance.md#clips-not-used-for-tuning)。

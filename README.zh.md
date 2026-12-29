# wmedia

[English](README.md) | 简体中文

wmedia 是一套 Rust 原生的音视频处理生态，以 [Apache-2.0](LICENSE) 许可证发布。

部分功能已在我们的跨端云导播软件 [ChiyoCast](https://chiyocast.com) 中投入使用并得到验证，但本仓库整体仍处于早期阶段，API 随时可能发生不兼容的变化。

[H.264 解码器](crates/wmedia_h264_dec/README.md)支持逐行 Baseline、Main 和 High 码流，在此范围内与 ITU 一致性码流的结果完全相同，也可以用应用提供的线程池同时解码多帧。[VP8 和 VP9 解码器](crates/wmedia_vpx_dec/README.md)在 libvpx 的测试码流上与 libvpx 的结果完全相同，也能解码带透明通道的 WebM 视频。在 Windows 上，显卡可以通过 Direct3D 12 或 11 [解码 H.264、HEVC、VP9 和 AV1](crates/wmedia_hw/README.md#decoding)，包括 10 位视频。也可以改用 [Windows 自带的 H.264 和 AAC 编解码器](crates/wmedia_hw/README.md#media-foundation)代替我们的实现，编码和解码都支持。

[容器读取](crates/wmedia_format/README.md#read-a-container)已支持 MP4、fMP4、QuickTime MOV、MKV、带透明通道的 WebM、MPEG-TS 和 FLV。[`MediaReader`](crates/wmedia_format/README.md#open-a-file) 可打开其中任何一种文件，报告时长和轨道，并支持跳转。应用提供指定范围的字节或连续数据块，解封装器返回带时间戳和流描述的压缩包。每种容器都有单独的 feature，例如 `mp4_demux`。

[音频文件导入](crates/wmedia_audio_file/README.md)通过 `audio_file` 特性提供，需要的容器和解码器另行启用。独立音频和视频文件内的音轨共用探测、选轨、定位和解码接口，返回已裁剪的分平面 PCM。支持 WAV、FLAC、MP3、Ogg Opus 和 Vorbis、M4A/MP4 或 MKV 内的 AAC，以及 MKV 或 WebM 内的 Opus。参见[文件播放](crates/wmedia/examples/audio_file.rs)和 [CPU 视频帧转换](crates/wmedia/examples/scale.rs)示例。

wmedia 提供[细粒度的 feature](crates/wmedia/README.md#features)。默认不编译任何编解码器和容器的实现，每一项都需要显式启用。wmedia 不授予任何第三方专利许可，请自行评估后组合启用。

P1 已提供[纯 Rust H.264 直播编码器](crates/wmedia_h264_enc/README.md)、[核心类型](crates/wmedia_core/README.md)和 [fMP4、MP4、FLV 录制](crates/wmedia_format/README.md)。[测试台](crates/wmedia_bench/README.md)分别测量全帧内和帧间编码。

P2.2 增加可选的 Main Profile CABAC、四分之一像素运动估计、宏块模式决策和方差 AQ。默认仍为 CAVLC。[真实素材对照](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets)显示压缩效率已有改善，当前标量路径尚未达到 1080p60 直播目标。

P2.3 根据[摄像头、游戏和录屏素材的性能分析](crates/wmedia_bench/research/video/enc/mac/kernels.md#which-kernels-matter)，将分数像素搜索与预测移入 [DSP 内核](crates/wmedia_dsp/README.md)。P2.4.1 在支持 NEON 的小端 AArch64 上加速[亮度插值和运动搜索](crates/wmedia_bench/research/video/enc/mac/kernels.md#motion-search-and-prediction)，保留标量回退。

P2.6 支持三种编码模式。`H264Config::mode` 选择当帧输出、直播的 10 帧前视或录制的 40 帧前视。`H264Config::preset` 返回各模式的推荐设置，直播和录制含 B 帧。`H264Config::basic` 只输出 IDR/P。[Apple Silicon 分场景实测](crates/wmedia_bench/research/video/enc/mac/acceptance.md#history)显示三条主线都还没有通过全部验收。[B 帧对照实验](crates/wmedia_bench/research/video/enc/common/b_pictures.md#one-disposable-b-picture)中，游戏片段的 SSIM 码率差缩小，VMAF 结果因分辨率和模式而异。[P 帧运动搜索优化](crates/wmedia_bench/research/video/enc/common/motion_search.md#neighbours-and-the-previous-vector-field)进一步缩小了游戏和摄像头素材的码率差距。

P2.7 为 Live 和 Recording 加入实验性的[块级时域码率分配](crates/wmedia_bench/research/video/enc/common/rate_allocation.md#three-thresholds)。开启空间 AQ 并使用 ABR、CBR 或 CRF 后，可用 `Tools::temporal_aq` 启用，队列上限不变。

MB-tree 默认按三档阈值调整 QP。要试用[对数分配](crates/wmedia_bench/research/video/enc/common/rate_allocation.md#a-logarithmic-scale)，可把设置中的 `search.temporal_model` 设为 `wmedia_h264_enc::tuning::TemporalModel::Logarithmic`。[Recording](crates/wmedia_bench/research/video/enc/common/rate_allocation.md#flat-areas-and-smoothing) 还会跟踪连续重复的平坦区域，平滑相邻宏块的 QP 偏移。两种模型在相同 CRF 下的实际码率可能不同。

```sh
cargo build --workspace --locked
cargo test --workspace --all-features --release --locked
```

## 愿景

让 Rust 开发者不再需要 FFmpeg。

今天，几乎所有 Rust 音视频项目最终都要链接 FFmpeg：交叉编译和分发都很痛苦，LGPL/GPL 许可证限制了使用方式，C 代码的内存安全问题无法由 Rust 兜底，在 WebAssembly 中也几乎无法使用。wmedia 希望在 Rust 生态内**闭环**地提供 FFmpeg 级别的音视频能力：编解码、封装与解封装、像素与音频处理、平台硬件加速，并且做到：

- **纯 Rust**：`cargo build` 即可构建，不依赖系统中的 FFmpeg，交叉编译和 wasm 开箱即用。
- **不在性能上妥协**：核心组件以业界标杆为对照持续测量，而不是“能用就行”。
- **对 Rust 友好**：充分利用所有权、类型系统和零拷贝，而不是包装一层 C 风格的 API。
- **许可证友好**：Apache-2.0，可以放心用于商业和闭源产品。

## 目标

### 长期目标

- 提供一套纯 Rust 的音视频处理生态，在 Rust 生态内实现“FFmpeg 级别”音视频处理能力的闭环。
- 每个组件都是独立的 crate，可以单独使用，也可以通过 `wmedia` 门面 crate 按需组合。
- 同一套代码同时支持原生平台与 WebAssembly。
- 软件实现追求与业界标杆相当的性能；同时提供统一接口，接入各平台的硬件编解码器。

**我们如何检验这套生态是否足够开放？**

假设第三方开发者在独立的 crate 中实现了一个新的编解码器，在 wmedia 的各个 crate 中只依赖 `wmedia_core`。它能否与已有的封装器、解封装器、像素与音频处理组件、硬件后端和应用程序协作？

我们的目标是让第三方和内置编解码器使用同一套公开接口。只要双方支持相应的媒体格式，就能直接组合。新格式需要的容器映射也应允许由独立 crate 提供，无需修改 `wmedia_core`。

### 第一版目标

第一版的核心是**纯 Rust H.264 软编**。**Live 是默认设计重心**。在有限的 CPU、内存和延迟预算下，尽量用更少的码率保留画质。实时通话不决定直播的缓存上限。三种模式共用编码引擎，每种模式和 Profile 的组合固定一个对照。

| 场景 | 唯一对照 | 帧策略 | GOP 上限 |
|---|---|---|---|
| ZeroLatency（`Profile::Baseline`） | OpenH264 2.7.0，实时相机、中等复杂度、Constrained Baseline，按码率控制 | 无前视或重排，当帧返回（经 `H264Config::preset_with_profile` 选择，供 WebRTC 回退） | 2 秒 |
| ZeroLatency（`Profile::High`，默认） | x264 veryfast，`--tune zerolatency`，High，1 秒 VBV | wmedia 输出 Constrained High（`640cXX`，VUI `max_num_reorder_frames = 0`），无前视或重排，当帧返回 | 2 秒 |
| Live（`Profile::High`，默认） | x264 veryfast，High，受 VBV 约束 | 对齐 10 帧前视。包含重排的出包延迟按帧数计，不超过同工况的 x264 veryfast | 2 秒 |
| Recording（`Profile::High`，默认） | x264 medium，High，CRF | 对齐 40 帧前视。更长前视单列为实验 | 4 秒 |

按输入的精确帧率计算 IDR 间隔上限，向下取整到整帧。60 fps 时，直播和录制上限分别为 120 帧和 240 帧。遇到场景切换可以提前插入 IDR。

[验收协议](crates/wmedia_bench/research/video/enc/protocols/tracks_protocol.md)覆盖 8-bit 4:2:0、720p60 和 1080p60。整机对照允许使用同机全部可用核心。x264 使用自动线程。OpenH264 使用自动线程和四个固定切片。每个测试点的首测和复测吞吐中位数均须达到同组对照的 90%。绝对 fps 单独报告。每段素材的 PSNR、SSIM（换算为 dB）、VMAF 三项 BD-rate 各自不超过 +10%。按实测码率计算，另报每秒输入消耗的 CPU 时间、峰值内存、可测时的能耗和实际排队深度。

每个输入和分辨率都要通过。若对照曲线重复、非单调或双方没有共同画质区间，按[补测与逐点验收规则](crates/wmedia_bench/research/video/enc/protocols/tracks_protocol.md#quality-decisions)保留全部原始点。补测后仍无法计算时，每个对照点都须对应一个实测码率不超过其 110%、三项画质同时不低于它的 wmedia 点。逐点通过单列，不能覆盖已测出的超标项、wmedia 自身的异常或未解决项。

Apple M1 使用 `mac-dev4` 预设时，Live 有 37/39 段、Recording 有 36/39 段素材通过画质检查。Motorcycle 和 Zero AD 在部分测试点仍未达到速度要求。ZeroLatency 以 OpenH264 为对照时，使用 `mac-dev3`、四线程和四切片，有 31/35 段素材同时通过速度和画质检查，七段连续长片全部通过。详见 [Mac 结果](crates/wmedia_bench/research/video/enc/mac/acceptance.md)。

在 Windows 上，最近一次用全部 22 段素材实测的 Recording 版本与 x264 medium 相比，同等 PSNR、SSIM、VMAF 下码率中位数分别低 7.4%、4.7% 和 8.7%，22 段素材全部快 10% 以上。那个版本使用较早的策略。现在所有平台默认使用 `mac-dev4`，在 Windows 上只测了四段素材：Live 四段画质全部达标，ZeroLatency 在旧的 OpenH264 2.6.0 对照下四段达标，Recording 三段达标，桌面内容的 SSIM 没有达标。详见 [Recording](crates/wmedia_bench/research/video/enc/windows/recording.md#在-windows-上打开-mac-dev4) 以及 [Live 和 ZeroLatency](crates/wmedia_bench/research/video/enc/windows/live_and_zero_latency.md#在-windows-上打开-mac-dev4) 的结果。

[研究笔记](crates/wmedia_bench/research/README.md)记录了试过哪些思路、效果如何，以及哪些没有采用。

围绕编码器，第一版还会提供一个完整应用所需的配套能力：

| 能力 | 内容 |
|---|---|
| 视频解码 | 纯 Rust 软件解码器：H.264（与编码器共享 SIMD kernel）、VP8 和 VP9（含透明通道） |
| 封装 / 解封装 | 写入 MP4、fMP4、FLV 和 MPEG-TS，读取 MP4/M4A、fMP4、MOV、MKV、WebM、MPEG-TS、FLV、WAVE、FLAC、MP3 和单逻辑流 Ogg。IO 由应用负责。 |
| 像素处理 | 在调用方缓冲区或帧池中完成 YUV420P、NV12、BGRA、RGBA 之间的 [CPU 转换和缩放](crates/wmedia_scale/README.md)，并将 YUY2、YUVA420P 转为 RGBA 或 BGRA |
| 音频 | 重采样；Opus 编解码；纯 Rust 的 AAC-LC 编解码；通过 `he_aac_dec` 可选启用 [HE-AAC 解码](crates/wmedia_audio/README.md#decode-aac) |
| 硬件加速 | NVENC 编码，D3D12 和 D3D11 解码 H.264、HEVC、VP9、AV1，Media Foundation 编解码 H.264 和 AAC（Windows）、VideoToolbox（macOS）、WebCodecs（浏览器） |

### 支持平台

| 平台 | 第一版 | SIMD |
|---|---|---|
| Windows x86_64 | ✅ | AVX2 |
| macOS aarch64（Apple Silicon） | ✅ | NEON |
| WebAssembly（wasm32） | ✅ | simd128 |
| Linux、macOS x86_64、Android、iOS | 计划中 | — |

## 非目标

明确写下不做的事情，和写下要做的事情同样重要：

- **不复刻 FFmpeg 的 API。** 我们不追求让用户以低成本从 FFmpeg 迁移过来，而是设计更适合 Rust 的 API。没有 `AVCodecContext` 式的大结构体，也没有字符串形式的参数。
- **不提供 filter graph。** wmedia 提供可组合的组件，如何串联由使用者决定。
- **不维护面向用户的命令行产品。** 仓库内的 [wmedia CLI](crates/wmedia_cli/README.md) 仅用于在本地调用公开 API 做目视测试，不发布，也不承诺命令行兼容性。默认优先用 wmedia 读取视频文件，`--input-backend wmedia` 可禁用外部回退。
- **不实现网络协议。** RTMP、SRT、WebRTC、HLS 等不在 wmedia 的范围内，它们适合作为基于 wmedia 的独立项目。
- **第一版不追求格式覆盖面。** 软件编码只支持 8 位逐行 4:2:0 的 H.264。HEVC 和 AV1 只有显卡能解码时才能导入。不支持隔行视频。我们宁可把少数格式做到最好，也不做一堆“能用但不好用”的格式。
- **不封装 FFmpeg。** wmedia 不会以任何形式链接或捆绑 FFmpeg、x264 等 (L)GPL 库。

## 设计原则

- **零拷贝**：`Packet` 基于 `bytes::Bytes`；视频帧从帧池分配并自动回收，稳定运行时每帧零分配。
- **类型化**：像素格式体现在类型上（`Frame<Yuv420p>`），配置使用 builder 和 enum，不合法的组合在构建时就会报错。
- **sans-IO**：封装器和解封装器只处理字节，不碰文件和 socket，因此可以同时用于文件、网络流和浏览器。
- **不绑定运行时**：核心 API 是同步的 send / receive 模型，不依赖 tokio 或任何 async 运行时，但很容易接入 async 代码。
- **线程池可注入**：编解码器不私自创建全局线程，多个编码器可以共享同一个线程池。
- **可验证的性能**：各包中适合向量化的 DSP 内核统一以 `fearless_simd` 为基础实现。测试套件独立验证正确性，特化路径必须与基础实现逐位一致。评测工具跟踪性能和画质。

更详细的架构与取舍见 [设计文档](DESIGN.zh.md)。

## 路线图

| 阶段 | 内容 |
|---|---|
| P0 | 核心类型、H.264 码流写入、benchmark 测试台；只有 I 帧的编码器 |
| P1 | P 帧、运动估计、码率控制；MP4 / fMP4 / FLV 封装 |
| [P2](DESIGN.zh.md#101-p2-实施顺序与验证) | P2.1 标量优化 → P2.2 编码工具 → P2.3 性能分析与 DSP 分发 → P2.4 SIMD → P2.5 High 配置 → P2.6 分场景基线 → P2.7 时域分配 → P2.8 RDO → P2.9 预测与 GOP → P2.10 并行 → P2.11 量化 → P2.12 验收 |
| P3 | 在 ChiyoCast 中验证集成；H.264 解码、MP4/MOV 导入、像素处理 |
| P4 | 平台硬件后端、音频组件、MKV/WebM 和 MPEG-TS 集成、VP8 和 VP9 解码 |
| P5 | 录制调优和 psy-rd |

ChiyoCast 是首个用于验证设计的实际应用。第一版的目标是补齐 ChiyoCast 移除 FFmpeg 所需的全部能力。

## 特别感谢

wmedia 的部分实现参考了以下开源项目。感谢所有作者。

| 项目 | 许可证 | 参考内容 |
|---|---|---|
| [OpenH264](https://github.com/cisco/openh264)（Cisco） | [BSD-2-Clause](crates/wmedia_h264_enc/LICENSE-OpenH264) | [CABAC 数值表](crates/wmedia_h264/LICENSE-OpenH264)；用 Rust 改写的运动搜索候选和分区筛选 |
| [libavc](https://android.googlesource.com/platform/external/libavc)（Ittiam、Android 开源项目） | [Apache-2.0](crates/wmedia_h264/LICENSE-libavc) | P 和 B 切片的 CABAC 初始状态 |
| [libxaac](https://github.com/ittiam-systems/libxaac)（Ittiam、Android 开源项目） | [Apache-2.0](crates/wmedia_audio/LICENSE-libxaac) | AAC 数值表；用 Rust 改写的心理声学模型和 HE-AAC 工具 |
| [libvpx](https://chromium.googlesource.com/webm/libvpx) (WebM Project) | [BSD-3-Clause](crates/wmedia_vpx_dec/LICENSE-libvpx) | VP8 和 VP9 的表、变换、环路滤波和解码流程，用 Rust 重写 |
| [mp3dec](https://github.com/raphlinus/mp3dec) | [MIT](crates/wmedia_audio_file/LICENSE-mp3dec) | MP3 解码表、比特读取、变换和合成 |
| [mp4-rust](https://github.com/alfg/mp4-rust) | [MIT](crates/wmedia_format/LICENSE-mp4-rust) | MP4 box、样本表和分片解析 |
| [matroska-demuxer](https://github.com/hasenbanck/matroska-demuxer) | [MIT](crates/wmedia_format/LICENSE-matroska-demuxer) | Matroska 和 WebM 元素、数据块与分帧 |
| [mpeg2](https://github.com/Streetblock/mpeg2-rs) | [MIT](crates/wmedia_format/LICENSE-mpeg2) | MPEG-TS 同步、节目表、PES 与时间戳 |
| [nv-codec-headers](https://github.com/FFmpeg/nv-codec-headers)（NVIDIA、FFmpeg） | [MIT](crates/wmedia_hw/LICENSE-nv-codec-headers) | 翻译成 Rust 的 NVENC 接口声明 |
| [kodecs-opus and libopus](crates/wmedia_opus/NOTICE) | BSD-3-Clause | 移植到编解码器和 [DSP 内核](crates/wmedia_dsp/NOTICE)的 Opus 算法和表格 |
| [rusty_h264](https://github.com/remade-with-rust/rusty_h264) | BSD-2-Clause | 编码器优化的验证方法和屏幕滚动测试的思路 |
| [rav1e](https://github.com/xiph/rav1e) | BSD-2-Clause | DSP 分发和前视组织方式的思路 |

全部参考项目及其使用方式见[设计文档](DESIGN.zh.md#9-参考项目)。这份名单用于致谢，不能代替许可证文件。分发 wmedia 的源码或二进制时，请保留表中链接的声明。

## 许可证与知识产权

wmedia 以 [Apache-2.0](LICENSE) 许可证发布。除非你另有明确声明，你提交给本项目的任何贡献都将按 Apache-2.0 授权。

为了保证许可证的干净，wmedia 采用**净室实现**原则：

- 不阅读、不移植 x264、FFmpeg 等 GPL / LGPL 项目的源代码。实现依据为 ITU-T 等公开规范、公开论文，以及许可证兼容的项目。
- x264、FFmpeg 只作为外部程序出现在测试和 benchmark 中，用于对照，不会被链接或分发。
- H.264 相关 crate 包含 OpenH264 的 CABAC 数值表，编码器还包含以 Rust 改写的运动搜索逻辑。分发源码或二进制时，请一并保留 [Cisco 的 BSD-2-Clause 版权声明、条款和免责声明](crates/wmedia_h264/LICENSE-OpenH264)。
- 另一部分 CABAC 初始状态来自 libavc。请同样保留[它的 Apache-2.0 声明](crates/wmedia_h264/LICENSE-libavc)。
- AAC 编码器和解码器包含 libxaac 的数值表和以 Rust 改写的算法。请同样保留[它的 Apache-2.0 声明](crates/wmedia_audio/LICENSE-libxaac)。
- 分发 DSP crate 时，请保留 [libvpx 声明](crates/wmedia_dsp/LICENSE-libvpx)。
- 分发[音频文件解码器](crates/wmedia_audio_file/LICENSE-mp3dec)和 [DSP 合成内核](crates/wmedia_dsp/LICENSE-mp3dec)时，请保留 mp3dec 的 MIT 声明。
- 分发解封装器时，请保留 [mp4-rust](crates/wmedia_format/LICENSE-mp4-rust)、[matroska-demuxer](crates/wmedia_format/LICENSE-matroska-demuxer) 和 [mpeg2](crates/wmedia_format/LICENSE-mpeg2) 的 MIT 声明。
- NVENC 适配层包含由 nv-codec-headers 翻译的声明。请同样保留[它的 MIT 声明](crates/wmedia_hw/LICENSE-nv-codec-headers)。
- 分发包含 Opus 编解码内核的二进制文件时，请附上 [BSD-3-Clause 许可](crates/wmedia_opus/LICENSE-Opus)和[来源声明](crates/wmedia_opus/NOTICE)。
- 所有依赖都必须使用与 Apache-2.0 兼容的许可证，并由 `cargo-deny` 在 CI 中检查。

**关于专利**：H.264、AAC、HEVC 等编码标准可能受专利保护。wmedia 的许可证只涵盖代码的著作权，不授予任何第三方专利的许可。请在发布使用 wmedia 的产品之前，自行评估所在地区的专利风险。每个编解码器都有[单独的 feature](crates/wmedia/README.md#features)，默认全部关闭。

## 参与贡献

欢迎提交 issue 和 PR。较大的改动请先开 issue 讨论。请按[贡献指南](CONTRIBUTING.zh.md)在自己的 fork 中创建分支、运行 CI，并向上游 `main` 提交 PR。

### AI 使用与 Human in the loop

wmedia 不排斥使用 AI 辅助编程，但我们不接受纯由 AI 生成、无人负责的 PR：

- 每个 PR 都必须有真实的人完整审查过，并为其内容负责。提交者需要能够解释和维护自己提交的每一行代码。
- 净室原则同样适用于 AI 生成的代码：如果你无法确定 AI 生成的代码是否源自 GPL / LGPL 项目，请不要提交。
- 性能相关的改动需要附上 benchmark 结果，而不是 AI 的“理论分析”。

# wmedia 设计文档

[English](DESIGN.md) | 简体中文

> 状态：设计草案 v1，P2.8–P2.11 已提供可选的率失真优化、预测、并行和量化实验。三条主线均待验收，P2.4.2–P2.4.4 待完成。
> 许可证：Apache-2.0
> 命名约定：crate、模块、文件名一律使用下划线 `_`，不使用连字符 `-`。

## 1. 定位与目标

wmedia 是一套纯 Rust 的音视频处理生态，目标是在 Rust 生态内闭环地提供 FFmpeg 级别的能力：编解码、封装/解封装、像素与音频处理、平台硬件加速。

wmedia 是独立项目。第一版以 [README](README.zh.md) 为范围依据。原生应用和浏览器应用均可通过公开接口验证集成效果。

**生态验收标准**是第三方能在独立 crate 中实现编解码器，在 wmedia 生态内仅依赖 `wmedia_core`，通过公开接口接入支持相应格式的组件。新格式的容器映射可以单独实现。库不依赖宿主应用的工程模型、时钟、网络或渲染器。

### 1.1 第一版的核心交付物

**一个纯 Rust 的 H.264 软件编码器，按模式和 Profile 对标 x264 和 OpenH264 的速度和压缩效率。**

软件路径要覆盖硬件不可用、驱动初始化失败和需要可重复编码的场景。使用同一组输入和验收条件验证各后端。

### 1.2 第一版的配套能力

以一条完整的音视频处理路径检验组件之间的组合能力。

- H.264 解码（WebRTC/SRT 订阅、导入视频）
- 导入 VP8、VP9 编码的 WebM（含透明通道），通过硬件解码导入 HEVC 和 AV1
- MP4、fMP4、FLV、MPEG-TS 封装和 MP4、fMP4、MOV、MKV、WebM、MPEG-TS、FLV 解封装
- 像素格式转换与缩放（yuv420p / nv12 / bgra / rgba）
- 音频重采样、Opus 编解码、纯 Rust 的 AAC-LC 编码器与 AAC 解码器（§8.2）
- 平台硬件编解码后端（NVENC、D3D12、D3D11、Media Foundation、VideoToolbox、WebCodecs）

### 1.3 支持平台

| 平台 | 第一版 | 主要 SIMD |
|---|---|---|
| Windows x86_64 | ✅ | AVX2（SSE4.1 兜底） |
| macOS aarch64 (Apple Silicon) | ✅ | NEON |
| wasm32 | ✅ | simd128 |
| macOS x86_64 / Linux / Android / iOS | 之后 | — |

### 1.4 非目标（Non-goals）

以下内容明确不在第一版范围内，写在这里以避免范围蔓延：

- 不复刻 FFmpeg 的 API 和设计（不做 `AVCodecContext` 式的大结构体、不做字符串参数）。
- 不做 filter graph。组件由用户自行组合。
- 不维护命令行产品。仓库内的[测试 CLI](crates/wmedia_cli/README.md) 仅作为公开 API 的本地测试用例。读取文件时优先调用公开的解封装和解码接口，可禁用外部解码。
- 不做网络协议（RTMP、SRT、WebRTC、HLS 等），它们可以作为未来独立的 crate。
- 不做 H.264 之外的视频编码器；不支持隔行扫描、10-bit、4:2:2/4:4:4。
- 不做 HEVC 和 AV1 的软件解码。没有对应硬件解码器的电脑会得到明确的错误。第一版导入 MP4、MOV、MKV、WebM 视频，以及 MP3、WAV、FLAC、OGG 音频。

## 2. 许可证与知识产权约束

wmedia 以 **Apache-2.0** 发布，因此：

| 来源许可证 | 作为依赖 | 参考/移植代码 |
|---|---|---|
| MIT / Apache-2.0 / BSD | ✅ | ✅（保留版权声明） |
| Unicode-3.0 | ✅ | ✅（在副本或随附文档中保留版权及许可声明） |
| MPL-2.0（如 Symphonia、mp4parse） | ✅ | ⚠️ 文件级 copyleft，原则上只借鉴设计 |
| LGPL / GPL / AGPL（FFmpeg、x264、GStreamer 核心、scuffle 的可执行程序） | ❌ | ❌ 仅可作为测试中的黑盒对照 |

规则：

1. **不阅读、不移植 x264 / FFmpeg 的源码**来实现编解码器。实现依据为 ITU-T H.264 规范、公开论文，以及 §9 中 openh264 等许可宽松的项目。算法和数值表可以参考，API、错误、内存、线程和 SIMD 按 Rust 的方式设计。改写的代码旁注明来源文件和版本，并在所属 crate 中附上原始声明 `LICENSE-<项目名>`。
2. x264 与 FFmpeg 只出现在 **benchmark 与测试**中，作为外部可执行程序调用，不链接、不分发。
3. 引入任何依赖前核对其 LICENSE 文件，并在 `deny.toml`（cargo-deny）中强制许可证白名单。`deny-dev.toml` 使用相同的白名单检查含测试和基准工具的依赖图。
4. **编解码专利**：著作权许可不等于专利授权。自研 H.264、AAC（含 HE-AAC 解码）以及之后 HEVC 编解码器的专利责任需要在首次公开发布前专门评估（部分专利已过期，仍有部分有效）。本文档不构成法律意见。

## 3. 整体架构

Cargo workspace 采用 Rust 2024。门面 `wmedia` 默认仅导出 `wmedia_core`，其他部分都通过 [feature](#feature-划分) 启用，例如 `h264_enc`、`mp4_demux`。默认软件实现保持纯 Rust，平台 API 和第三方原生库分别显式启用。任何路径都不链接或捆绑 FFmpeg、x264。

当前已实现核心契约、CPU 帧池、时间换算、支持可移植、NEON 和 AVX2 内核的 H.264 编码、[封装与解封装](crates/wmedia_format/README.md)与[性能测试台](crates/wmedia_bench/README.md)。保留 P0 全帧内构造函数。P1 直播路径采用 Constrained Baseline、单 slice、CAVLC、一个短期参考帧、16×16 整像素运动搜索、P_Skip 与环路去块。支持固定 QP、按画面细节调整的初版 CRF 和按标称帧间隔补充预算的 CBR/VBV。预算不足时提高 QP 重试，仍无法容纳时退回输入。没有 HRD 信令或基于实际采集间隔的码率保证。

P2.2 在 `H264Config` 中提供 profile 和 `Tools`。`H264Config::basic` 保留 CAVLC 和整像素基线。Main 和 High 使用 CABAC。亚像素搜索、模式决策和空间 AQ 可以独立启用。单线程标量路径的[实测结果](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets)用于评估码率、画质与计算量。[Apple Silicon 对照](crates/wmedia_bench/research/video/enc/mac/kernels.md)使用 High，启用 CABAC、4×4 与 8×8 亮度变换自适应选择和独立行 slice。所有 slice 合计符合 VBV 预算后才提交整帧，无跨帧队列。完整的跨参考帧并行和正式验收仍待完成。

箭头从使用方指向依赖项。图中展开了门面的可选组件，第三方适配器在应用侧组合。

```mermaid
flowchart TD
    app["Application"] --> facade["wmedia"]
    facade --> enc["wmedia_h264_enc / wmedia_h264_dec"]
    facade --> scale["wmedia_scale"]
    facade --> fmt["wmedia_format"]
    facade --> audio["wmedia_audio"]
    facade --> audiofile["wmedia_audio_file"]
    audiofile --> fmt
    audiofile --> dsp
    audiofile --> audio
    audiofile --> opus["wmedia_opus"]
    audiofile --> vorbis["wmedia_vorbis"]
    vorbis --> dsp
    opus --> dsp
    fmt --> vorbis
    audiofile --> aac
    audiofile --> core
    facade --> back["wmedia_hw"]
    enc --> syntax["wmedia_h264"]
    enc --> dsp["wmedia_dsp"]
    audio --> dsp
    audio --> core
    audio --> aac["wmedia_aac"]
    scale --> dsp
    scale --> core["wmedia_core"]
    enc --> core
    facade --> core
    syntax --> core
    dsp --> core
    fmt --> core
    fmt --> syntax
    back --> core
    app --> adapter["Third-party mapping"]
    adapter --> fmt
    adapter --> ext["Third-party codec"]
    ext --> core
```

### 3.1 crate 划分

| crate | 职责 | 依赖 |
|---|---|---|
| `wmedia_core` | 开放的 `Codec` 契约、流描述、包、帧与池、时间、编解码会话 | `bytes` |
| `wmedia_dsp` | 所有 SIMD 热点 kernel 及运行时 CPU 特性分发 | core |
| `wmedia_h264` | H.264 码流读写（bit reader/writer、Exp-Golomb）、NAL、编码与解码共用的 SPS、PPS、slice header 结构、Annex B ↔ AVCC、`avcC`、CAVLC/CABAC 表、参考帧管理和输出顺序，以及软硬件解码共用的整个解码流程，两者只有真正解码图像的部分不同 | core |
| `wmedia_h264_enc` | H.264 软件编码器 | core, dsp, h264 |
| `wmedia_h264_dec` | H.264 软件解码器，支持逐行 8 位 4:2:0 | core, dsp, h264 |
| `wmedia_h265` | H.265 码流读取：参数集、slice header 中指明参考帧的部分、`hvcC`、参考帧管理和输出顺序，以及除真正解码图像之外的整个解码流程 | core, h264 |
| `wmedia_vp9` | VP9 码流读取：superframe、未压缩头及其继承的状态、参考帧管理，以及除真正解码图像之外的整个解码流程 | core, h264 |
| `wmedia_av1` | AV1 码流读取：OBU、`av1C`、序列头和图像头、tile、胶片颗粒参数、参考帧管理，以及除真正解码图像之外的整个解码流程 | core, h264 |
| `wmedia_vpx_dec` | VP8 和 VP9 软件解码器，支持 4:2:0，VP9 另支持 10 位，并用第二条码流解出透明度 | core, dsp, vp9 |
| `wmedia_aac` | AAC 流描述：AudioSpecificConfig、profile、声道布局、`esds` 字节，以及编码、解码和容器共用的 codec 类型 | core |
| `wmedia_format` | sans-IO 容器和各实例独立的格式映射，支持范围见 §7.2 | core、aac、av1、h264、h265、vp9、opus 和 vorbis 头部 |
| `wmedia_scale` | 像素格式转换与缩放 | core, dsp |
| `wmedia_vorbis` | Vorbis I 包时长、模式、可选的单声道和立体声解码 | core, dsp |
| `wmedia_audio_file` | 文件音轨解码与有效采样裁剪 | core, dsp, format, audio, aac, opus, vorbis |
| `wmedia_audio` | AAC-LC 编解码、可选的 HE-AAC 解码、混成立体声；之后加入重采样 | core, aac, dsp |
| `wmedia_opus` | Opus 流描述、拆组包和可选的 SILK、Hybrid、CELT 编解码会话 | core，dsp（启用编解码时） |
| `wmedia_hw` | 平台硬件后端：Direct3D 设备与纹理、NVENC、D3D12 和 D3D11 解码、Media Foundation、VideoToolbox、WebCodecs | core, h264, h265, vp9, av1, aac |
| `wmedia` | 门面，按 feature 重新导出 | core，其余可选 |
| `wmedia_bench` | 对比 OpenH264、x264、FFmpeg、libopus 和 libvpx 的性能、质量与一致性测试台（不发布） | core, h264, h264_enc, h264_dec, h265, vp9, vpx_dec, av1, hw, aac, audio, audio_file, opus, format, scale |

#### feature 划分

二进制里包含哪些编解码器由应用决定，例如出于专利方面的考虑。全部 feature 见[完整列表](crates/wmedia/README.md#features)，划分规则如下：

- 默认只编译 `wmedia_core`。每个编解码器和容器都需要显式启用。
- 编解码器按方向和实现方式各有一个 feature：软件的 `h264_enc`、`h264_dec`，显卡的 `h264_nvenc`、`h264_dxva`，调用系统编解码器的 `h264_mf_enc`、`h264_mf_dec`。容器为 `<名称>_demux` 和 `<名称>_mux`。名称使用下划线，在门面和代码所在的 crate 中相同。
- feature 会带上自己需要的公共模块，例如 `hw`、`audio_file`，但不会带上别的编解码器或容器。
- `he_aac_dec` 是对 `aac_dec` 的扩展，单独启用没有任何效果，也不会自动启用 `aac_dec`。
- 公共模块只包含接口、流描述和头部解析。如果需要用到某个编解码器的代码，这部分代码放在所属 crate 的 feature 后面。
- 缺少的部分在运行时报错，并说明需要哪个 feature，不会换用别的编解码器。
- 同一编解码器内部的工具属于设置，不单独设 feature，例如 CABAC、B 帧和参数立体声。

[feature 测试](crates/wmedia/tests/features.rs)列出了各编解码器和容器的代码，并检查每个 feature 单独启用时编译了什么。新增 feature 时必须同时加入这个测试。CI 还会逐个单独编译每个 feature。

Opus 编解码和 VP8、VP9 软件解码采用[双基准测速](crates/wmedia_bench/README.md#dual-speed-comparisons)。同一台机器上，每个输入和配置的吞吐量中位数都要分别达到原生库和 FFmpeg 的 90%。少一侧对照就记为不完整。测试台在独立缓存中构建锁定版本的原生库，通过独立进程运行对照。产品 crate 不依赖这些对照实现。

[第三方测试 crate](tests/external_codec) 只依赖 core。[互操作测试](crates/wmedia_format/tests/interop.rs) 用同一个第三方映射写入并读回 MP4 与 fMP4 样本，另测重试、配置切换与快照共享。[录制测试](crates/wmedia_format/tests/recording.rs) 用真实 H.264 与预制 AAC-LC 验证 §11.2 的中途起录、取消、音频偏移、配置拒绝与停止，覆盖 fMP4 尾部截断后仅保留完整分片的场景。

### 3.2 优先使用现成的 Rust 库

不重复造轮子。如果现成的库满足以下全部条件，就依赖它，不再自研：

- **纯 Rust**：不链接任何 C 库。
- **许可证**：许可证和代码来源符合 §2。
- **正确性**：能通过我们对该格式的检查。
- **速度**：至少达到业界标准实现的 90%，例如 Opus 对比 libopus。用 `wmedia_bench` 实测。
- **平台**：热点代码在 x86-64、AArch64（主要是 Apple M 系列芯片）和 wasm32 上都有 SIMD 优化。只优化一个平台、其他平台只有标量实现的不算。
- **维护**：维护者愿意接受外部的修复，而且处理得快。看外部 PR 多久被合并、最近有没有人提 issue 和 PR 并得到回应，以及 star 数。
- **设计**：符合 wmedia 的设计，尤其是内存布局（§5.2）、线程模型（§5.4）和会话接口（§6）。桥接层不应该需要绕开底层库的设计。

只要有一条不满足，就只在 §2 允许的范围内拿来参考，由我们自己实现。先检查不需要实测的条件。解封装器采用[按 MIT 许可移植的 Rust 代码](crates/wmedia_format/README.md#source-and-notices)，由本仓库独立维护，以便控制范围请求、流式状态、内存上限和配置生命周期。解封装器按 wmedia 的节奏发布。后续移植仍按 §2 审核。

依赖的库通过 `wmedia_core` 的接口桥接，用起来和自研的组件一样：

- 桥接放在 wmedia 自己的 crate 里，实现 core 的会话接口，输入输出都用 core 的类型。
- 公开接口不出现底层库的类型，以后可以更换底层库或改为自研，不影响应用。
- 不使用底层库自带的线程功能，遵守 §5.4 的线程模型。
- 底层库的已知问题在桥接层处理，并写进该 crate 的 README。
- 编解码库固定到实测过的版本，升级前重新运行 benchmark 的正确性检查和测速。

[Opus](crates/wmedia_opus/README.md) 说明了平台这一条为什么重要。我们最初依赖 rusty-opus，它在 x86-64 上够快，但对 ARM 和 Web 的支持不到位，所以改为由 wmedia 在仓内维护。这样也便于按项目需求修复声道切换、调整语音码率控制，结合会话接口验证丢包恢复。正确性、性能和许可要求保持不变。

## 4. H.264 软件编码器（`wmedia_h264_enc`）

### 4.1 可量化的目标

**Live 是默认设计重心**。在有限的 CPU、内存和延迟预算下，尽量用更少的码率保留画质。实时通话不决定直播的缓存上限。三种模式共用编码引擎，每种模式和 Profile 的组合固定一个对照。

| 场景 | 唯一对照 | 帧策略 | GOP 上限 |
|---|---|---|---|
| ZeroLatency（`Profile::Baseline`） | OpenH264 2.7.0，实时相机、中等复杂度、Constrained Baseline，按码率控制 | 无前视或重排，当帧返回（WebRTC 兼容回退） | 2 秒 |
| ZeroLatency（`Profile::High`，默认） | x264 veryfast，`--tune zerolatency`，High，1 秒 VBV | wmedia 输出 Constrained High（`640cXX`，VUI `max_num_reorder_frames = 0`），无前视或重排，当帧返回 | 2 秒 |
| Live（`Profile::High`，默认） | x264 veryfast，High，受 VBV 约束 | 对齐 10 帧前视。包含重排的出包延迟按帧数计，不超过同工况的 x264 veryfast | 2 秒 |
| Recording（`Profile::High`，默认） | x264 medium，High，CRF | 对齐 40 帧前视。更长前视单列为实验 | 4 秒 |

按输入的精确帧率计算 IDR 间隔上限，向下取整到整帧。60 fps 时，直播和录制上限分别为 120 帧和 240 帧。遇到场景切换可以提前插入 IDR。

[验收协议](crates/wmedia_bench/research/video/enc/protocols/tracks_protocol.md)覆盖 8-bit 4:2:0、720p60 和 1080p60。整机对照允许使用同机全部可用核心。x264 使用自动线程。OpenH264 使用自动线程和四个固定切片。每个测试点的首测和复测吞吐中位数均须达到同组对照的 90%。绝对 fps 单独报告。每段素材的 PSNR、SSIM（换算为 dB）、VMAF 三项 BD-rate 各自不超过 +10%。按实测码率计算，另报每秒输入消耗的 CPU 时间、峰值内存、可测时的能耗和实际排队深度。

使用[锁定的公开测试集](crates/wmedia_bench/datasets/README.zh.md)检查改进能否推广到不同内容。同源和相关内容留在同一划分内。使用开发集调优，用固定素材检查回归。任何测量点缺失都判该曲线失败，包括编码器耗尽 VBV 预算的情况。各条素材独立判定。

每个输入和分辨率都要通过。若对照曲线重复、非单调或双方没有共同画质区间，按[补测与逐点验收规则](crates/wmedia_bench/research/video/enc/protocols/tracks_protocol.md#quality-decisions)保留全部原始点。补测后仍无法计算时，每个对照点都须对应一个实测码率不超过其 110%、三项画质同时不低于它的 wmedia 点。逐点通过单列，不能覆盖已测出的超标项、wmedia 自身的异常或未解决项。

Apple M1 使用 `mac-dev4` 预设时，Live 有 37/39 段、Recording 有 36/39 段素材通过画质检查。Motorcycle 和 Zero AD 在部分测试点仍未达到速度要求。ZeroLatency 以 OpenH264 为对照时，使用 `mac-dev3`、四线程和四切片，有 31/35 段素材同时通过速度和画质检查，七段连续长片全部通过。详见 [Mac 结果](crates/wmedia_bench/research/video/enc/mac/acceptance.md)。

在 Windows 上，最近一次用全部 22 段素材实测的 Recording 版本与 x264 medium 相比，同等 PSNR、SSIM、VMAF 下码率中位数分别低 7.4%、4.7% 和 8.7%，22 段素材全部快 10% 以上。那个版本使用较早的策略。现在所有平台默认使用 `mac-dev4`，在 Windows 上只测了四段素材：Live 四段画质全部达标，ZeroLatency 在旧的 OpenH264 2.6.0 对照下四段达标，Recording 三段达标，桌面内容的 SSIM 没有达标。详见 [Recording](crates/wmedia_bench/research/video/enc/windows/recording.md#在-windows-上打开-mac-dev4) 以及 [Live 和 ZeroLatency](crates/wmedia_bench/research/video/enc/windows/live_and_zero_latency.md#在-windows-上打开-mac-dev4) 的结果。

[研究笔记](crates/wmedia_bench/research/README.md)记录了试过哪些思路、效果如何，以及哪些没有采用。

H.264 内部开发分两条线。产品实现在短期分支上进行，压缩合并到 `main`。`research/gte-h264` 从原始视频研究时空信息共享和张量几何，允许重构编码器。只将独立复测有效的改动移植到工程分支。详见[分支计划与成果移植流程](crates/wmedia_h264_enc/RESEARCH.zh.md#分支计划)。本节的产品验收标准保持不变。

测量要求：

- 固定测试序列集（包含游戏画面、摄像头人像、屏幕/文字内容，覆盖直播主要场景）。
- 每个序列跑 4 个以上码率点，输出 fps 和 BD-rate 曲线。
- 必须在 Windows x86_64（AVX2）和 Apple Silicon（NEON）两类机器上测试。
- 测试台在第一周就要建好（见 §10 P0），之后每个 PR 都能看到性能和画质变化。

固定参考程序版本、完整命令、输入摘要、GOP、VBV、线程预算、计时范围和重复次数。P2 在同速对比前公布同速容差、候选设置选择规则、三项指标的聚合与通过判据、质量区间和插值方法。无共同质量区间时先补测，再按 §4.1 判定。另报 p95/p99 提交至产出耗时、超时比例、在途帧数、强制 IDR 峰值、码率收敛及多路共享池负载。

P0 的[初始测量](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets)单独比较两种全帧内模式，报告实测速度与质量曲线，尚未进行同速匹配。 [P1 实测](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets)启用帧间预测和去块，仍需在真实素材和相同速度下验证。

### 4.2 功能范围

| 模块 | 第一版 | 之后（录制/高画质预设） |
|---|---|---|
| Profile | Baseline / Main / High，8-bit 4:2:0，逐行 | — |
| 熵编码 | CAVLC → CABAC | — |
| 帧内预测 | I16x16、I4x4、I8x8（8x8 变换） | — |
| 帧间预测 | P 帧和 B 帧；16x16 ~ 8x8 分割；P_Skip；1–2 个参考帧 | weighted prediction、mixed refs、4x4 子分割 |
| 运动估计 | dia / hex 整像素搜索 + 1/4 像素精化；MV 预测候选 | UMH、ESA |
| 模式决策 | SATD 初筛、选择性 RDO 和 CABAC 成本估计 | 深度 RDO、trellis 量化、psy-rd |
| 码率控制 | CBR / ABR + VBV、CRF、CQP、前视、时域码率分配 | 2-pass |
| 感知优化 | variance AQ | auto-variance AQ |
| 去块滤波 | ✅（重建必需） | — |
| 并行 | sliced threads（低延迟）、frame threads（吞吐） | lookahead 线程 |

### 4.3 直播场景的一等能力

以下能力必须从 API 设计之初就支持，不能后补：

- **运行时修改码率**（推流带宽变化），不重建编码器。
- **强制 IDR**（推流重连、录制切段）。
- **周期性帧内刷新**（intra refresh），平滑码率峰值、降低延迟。
- **软件零帧延迟输出**：`ZeroLatency` 模式下 `send` 成功后即可 `receive` 该帧码流。
- 可选的 **最大 slice 字节数**，便于 RTP 分包。

### 4.4 预设

目标 API 将延迟约束与搜索成本分开。

```rust
pub enum EncodingMode { ZeroLatency, Live, Recording }
pub enum Preset { Fast, Balanced, Quality }
```

预设不能改变模式的延迟保证。缓存模式须声明队列上限、前视和重排深度，区分 PTS 与 DTS。接收端可返回 NeedInput，finish 后须排空尾帧。强制 IDR 和改码率绑定下一次成功提交，背压不能消耗请求或改写已排队帧。

[P2.6 实现与验证](crates/wmedia_bench/research/video/enc/mac/acceptance.md#history)已接入 `EncodingMode`，即 `H264Config` 的 `mode`。Live 和 Recording 分别最多持有 11 帧和 41 帧输入，`H264Config::basic` 按显示顺序输出 IDR/P。High 配置可用 `b_frames` 启用[自适应 B 帧](crates/wmedia_h264_enc/README.md#adaptive-b-pictures)。该模式使用两个短期参考帧，显式传递显示顺序，重排深度最多一帧。遇到场景切换、闪光、控制边界或缓冲预算不足时不配对。非参考 P 帧可保留闪光前的参考图像。`H264Config::preset` 返回各模式的推荐设置。

[M1 的 B 帧对照实验](crates/wmedia_bench/research/video/enc/common/b_pictures.md#one-disposable-b-picture)沿用原有 x264 对照，单独报告可选路径的表现。每个 16×16 块比较前向预测、后向预测和两者的平均值。运动代价包括矢量差和预测方向的编码开销，误差接近时优先选择可用的空间直接预测。首次需要保留较早参考帧时为每个切片分配第三块图像缓冲区，后续复用。1080p 游戏录制的 SSIM 码率差缩小，但 VMAF 码率差扩大，因此默认仍使用 IDR/P。

[High 配置的 P 帧运动搜索](crates/wmedia_bench/research/video/enc/common/motion_search.md#neighbours-and-the-previous-vector-field)从当前图像和上一参考图像的相邻块提取运动矢量作为搜索起点。整块未选中的矢量仍可参与分块决策。码流规定的运动矢量预测方式和队列上限保持不变。启用 B 帧的测量结果与默认配置分开报告。

[P2.7 时域码率分配](crates/wmedia_bench/research/video/enc/common/rate_allocation.md#three-thresholds)在 Live 或 Recording 下用 `Tools::temporal_aq` 启用，要求开启空间 AQ，配合 ABR、CBR 或 CRF。编码器在宽高各缩小为四分之一的亮度图上估计预测节省的独立编码成本，沿运动路径反向传播，扣除前一帧已经提供的细节，再与空间 AQ 合并调整 QP。保留帧间平均重要性的差异。每批为可用未来帧数的四分之一，向上取整。切镜、IDR 和码率变更会截断传播，队列上限不变。首版按显示顺序相邻帧估算依赖，仅对参考帧施加时域偏移。更远的依赖仍按此方法估算。

[P2.8 分层率失真优化](crates/wmedia_bench/research/video/enc/common/mode_decision.md#reconstruct-the-best-candidates)在 Live 或 Recording 的 High 配置下使用 `Tools::rdo` 启用，要求开启模式决策。先用 SAD、SATD 筛选预测和分块，再对接近的候选比较可见 YUV 重建平方误差与 CABAC 比特代价。候选共用已完成邻块，只在当前宏块内写入，淘汰时回滚比特流和熵状态。Recording 还会复选高代价整块帧间预测的变换尺寸。

P2.9 通过 `Tools::directional_intra` 为 Intra4×4 和 Intra8×8 各增加六个方向。RDO 在平滑区域考虑 Intra16×16。[P 帧优化](crates/wmedia_bench/research/video/enc/common/mode_decision.md#reconstruct-the-best-candidates)在 RDO 下也对简单预测和分块预测检查残差相关性，以选择变换尺寸。启用 AQ 时，P 宏块的目标 QP 与上一次写入值只差一级就沿用原值。启用 RDO 和 B 帧时，若空间 Direct 可推导出相同的运动矢量，有残差的 B 宏块也能省略矢量差值。默认仍按 IDR/P 输出。`b_frames` 将连续非参考 B 帧上限设为 0 到 3。每组只提前编码一个未来参考帧，再按显示顺序编码 B 帧。

[双参考与跨帧决策](crates/wmedia_bench/research/video/enc/common/b_pictures.md#references)复用重排流已声明的两个短期参考位置。Recording 开启重排与 RDO 后，P 宏块可以用较早的整块预测挑战近期参考候选，比较重建失真及包含参考索引的 CABAC 代价。第二个参考帧也要保留到组末。首次需要保留两个参考帧和上一次成功输出时，每个切片按需分配第四个图像缓冲区。IDR 重置参考关系，失败重试不轮换参考帧。输入队列仍最多容纳 11 或 41 帧，DTS 仍提前一个标称帧周期起步。

重排 RDO 下，若 IDR 到下一帧的预览差超过 8，且两帧之间没有切换场景、强制 IDR 或码率变更，编码器将该 GOP 视为运动场景。Live ABR 将这类 IDR 的 QP 下调 3，允许在缓冲额度至少剩一半、控制器 QP 不高于 40 时对小幅运动配对。Live 在低运动 GOP 的非闪光 P 帧上，只有整帧预览差不超过 1 时才启用多切片静态检测。跳过宏块前仍需检查全部 YUV 分量。Recording CRF 将运动场景的 IDR QP 下调 5，交替调整带 B 帧的 P 参考帧质量。启用时域 AQ 且 B 帧上限大于 1 时，Recording CRF 在最多 12 帧的窗口内通过动态规划比较整组代价。

[决策策略与实测](crates/wmedia_bench/research/video/enc/common/rate_allocation.md)将 P 帧参考深度与 B 帧重排解耦。High 会话可通过 `p_references` 选择 `Auto`、`One` 或 `Two`。默认仅在 Recording 开启重排和 RDO 时搜索两个参考帧。`Two` 允许在无 B 帧时声明两个短期参考位置，保持显示顺序输出。应在配置容量与重排后取得流描述快照。改变搜索代价、RDO 或时间预算不会替换快照。

解码图像缓冲区（DPB）按 GOP 内的显示位置标识两个参考帧，像素按切片存储。仅在整帧通过 VBV 检查后提交。前瞻、编码和时域 AQ 共享已确定的 B 帧组。可选的 `b_dependency_strength` 根据 B 帧对已重建的过去参考帧和未来 P 帧源图像的匹配程度，进一步保护未来 P 帧。默认值为零。默认 B 帧不作参考。

经验权重通过 H.264 专属的 `SearchTuning` 分组开放，保留经过实测的默认值。码流语法、内存边界和时间戳约束由编码器保证。首次输入前或重置后可原子更新策略。Live 优先评估游戏运动，单独检查相机和桌面。可选的 `SearchTuning::live_game()` 对零运动增加少量代价。原生平台上的 `search_budget` 按已输出帧的耗时调整后续搜索深度，保留匹配和分块门槛。预算只覆盖接收阶段，默认关闭，启用后码流可能随负载变化。

[B 帧偏移实验](crates/wmedia_bench/research/video/enc/common/rate_allocation.md)中，按 P 锚帧奇偶交替调整 B 帧 QP 没有稳定收益。非参考 B 帧统一使用 `qp.disposable_b`，三 B 帧组的两个外侧位置另加 `qp.outer_b_delta`，中间参考 B 帧保留独立偏移。ZeroLatency 使用固定切片边界，[动态划分实验](crates/wmedia_bench/research/video/enc/mac/threads.md#from-measured-time)的吞吐收益未能在复测中重现。

[分块、分层预测与并行实验](crates/wmedia_bench/research/video/enc/common/b_pictures.md#partitions)沿用三条主线的原验收标准。B 帧默认选择 16×16，设置 `b_prediction.partition_cost` 后增加 16×8、8×16、8×8。各分区复用两张参考帧的整块运动搜索结果，分别选择前向、后向或双向预测。P 帧已有 16×16、16×8、8×16 和 8×8，设置 `motion.subpartition_cost` 后，High RDO 可在 8×8 内测试 8×4、4×8 和 4×4。RDO 比较整宏块的重建 YUV 失真和 CABAC 代价。两个开关默认关闭。

High 可通过 `motion.scroll` 启用[长距离纵向运动搜索](crates/wmedia_bench/research/video/enc/common/motion_search.md#long-vertical-scrolls)。缓存模式先在相邻输入间检测多个区域一致的纵向位移，再为参考帧预留额外的行。Live 也可识别持续静止的前视窗口。P 帧使用重建像素验证候选，只在静止切片或相邻条带位移一致时减少局部搜索。每侧最多读取一个相邻切片。前视深度、所有权与包时间语义保持不变。

High RDO 可通过 `motion.intra_probe` 启用[P 帧快速帧内判断](crates/wmedia_bench/research/video/enc/common/mode_decision.md#notice-newly-exposed-areas)。前视根据帧间变化与局部空间细节的比值决定是否启用。QP 至少为 12 时，将四个区域相对各自均值的 SATD 加上信令成本，与帧间候选比较。最终预测只使用重建邻域。比特代价、边缘阈值、启用和维持阈值均可调，默认关闭。

可选的 [Live 运动策略](crates/wmedia_bench/research/video/enc/common/rate_allocation.md#repeated-pictures) 复用现有的十帧前视。启用 `motion.intra_probe.cadence_min_change` 后，若两次明显变化各自紧跟近重复帧，就额外尝试 P 帧快速帧内判断。每帧仍独立做编码决策。Live ABR 配合 High RDO 时，`live_startup` 可在应用临时 IDR 偏移之前提高初始基准 QP，为持续运动预留码率。仅统计相对局部细节足够大或紧跟近重复帧的明显变化，遇到切镜、IDR 或码率切换即停止。后续 IDR 仍使用正常反馈。启用 `repeat_feedback` 后，可根据变化 P 帧和紧随其后的近重复 P 帧的合计开销更新 QP。每个包仍须在补充额度前满足自身的 VBV 约束。配对不跨越切镜、IDR、码率切换或重排组。三项均默认关闭，解码约定和队列上限不变。

High 缓存会话可在 `b_frames` 为 3 时启用 `b_pyramid`。完整组按 P4、参考 B2、B1、B3 编码，短组保留平坦结构。SPS 声明四个短期参考位置和两帧重排深度。编码侧按需增加一张中间参考图像。P 预测列表跳过中间 B 帧，P 的 QP 交替计数只随 P 参考帧推进。启用时域 AQ 和 B 依赖分析后，先把两侧 B 帧的依赖传给中间参考帧，再把累计依赖传给未来 P 帧。更远的组尚未确定，仍按显示顺序估算。

启用重排时，输入 PTS 换算后必须严格递增。平坦组的初始 DTS 提前一个标称周期。分层模式预留两个解码时隙，即使短尾没有完整组也保持此约定。初始时隙结束后依次使用输入 PTS，保留采集间隔。按解码顺序交付数据包。MP4、fMP4 和 FLV 支持非负的显示时间偏移，音频与视频使用同一解码时间原点。消费者从 IDR 开始，按显示时间丢弃更早的音频。

原生 Rayon 会话有两个独立的可选并行策略，均使用应用提供的共享线程池。只有当前决策不依赖最新输入的分析结果时，`parallel_lookahead` 才允许前视与编码重叠。`parallel_b_frames` 可并行编码两张只读已提交参考帧的非参考 B 帧，额外保留一张工作图像和一份切片输出。按解码顺序重新核对 QP 和 VBV，条件不符就重新编码。开启计时反馈时两种并行均停用。任务不会延续到 receive 返回后，输入上限仍为 11 或 41。依赖尚未滤波完成的参考行的帧级并行仍待验证。

[P2.11 系数实验](crates/wmedia_bench/research/video/enc/common/mode_decision.md#coefficient-rounding)在 High RDO 的 P 帧 8×8 亮度变换上试验两状态 trellis。设置 `SearchTuning::inter8_rate` 可调整码率权重，默认值 0 保留原量化方式。候选选择按当前 CABAC 上下文估计系数和扫描终止代价。可选的 `residual_stats` 单独统计最终提交的残差，排除被淘汰的候选、VBV 重试和推测编码。该实验尚未覆盖其他变换和帧类型。

## 5. 性能架构

### 5.1 DSP kernel 与运行时分发（`wmedia_dsp`）

P2.3 在[三类素材的采样](crates/wmedia_bench/research/video/enc/mac/kernels.md#which-kernels-matter)中发现，插值和像素读取占开启全部工具时编码采样的 62–80%。编码会话初始化时调用一次 `wmedia_dsp::h264::DspFns::detect()`。小端 AArch64 在支持 NEON 时选用加速实现，x86-64 可选 AVX2，其他情况使用 `DspFns::portable()`。该表与解码器的 `BlockFns::portable()` 通过[共享基础实现](crates/wmedia_dsp/src/h264/portable/mod.rs)提供回退与逐位验证。基础实现采用编译目标保证可用的向量指令，无须逐块检测。

[首批 NEON 内核](crates/wmedia_bench/research/video/enc/mac/kernels.md#motion-search-and-prediction)处理 4×4 亮度预测和宽度为 16 的全采样、交错采样 SAD。亮度块左上各需 2 个像素、右下各需 3 个像素的滤波余量。余量不足时回退到可移植实现，外部平面无须额外填充。对角插值保留第一遍的有符号 16 位结果，第二遍乘加扩展到 32 位，最后才舍入和裁剪。

- `Plane8` 借用 `wmedia_core::Plane`，校验宽高、步长和末行长度。当前块只计可见区域，运动补偿使用完整编码参考图像。整数部分必须落在平面内，越界滤波抽头复制边缘像素。
- `luma_4x4` 和 `chroma_4x4` 分别采用四分之一、八分之一采样间距的绝对坐标。每个分数像素预测块分发一次。整像素复制保留内联路径。
- `luma_sad` 对最多 16×16 的候选块融合插值和绝对差累加，支持全采样和交错稀疏采样，返回 SAD 与提前退出阈值的较小值。整像素全采样可内联，其余每个候选分发一次。运动矢量代价和候选排序留在编码器内。

原生平台的测试用独立逐像素公式核对两个入口，覆盖全部插值相位、边缘、裁剪和随机数据。Criterion 分开测量内核，实际编码仍需按 §10.1 对比。

kernel 清单（第一版）：

- SAD / SATD（多种块尺寸）、Hadamard
- 4x4 / 8x8 正反 DCT，DC 变换
- 量化 / 反量化
- 亮度 6-tap 亚像素插值、色度双线性插值、像素平均
- 去块滤波（亮度/色度，强/弱）
- 帧内预测（各方向）
- 方差计算（AQ）
- 供 `wmedia_scale` 使用的[像素转换](crates/wmedia_dsp/README.md#cpu-pixel-conversion)。UV 布局、转色和滤波以 `fearless_simd` 为基础。
- AAC 与 Vorbis 共用 [DCT-IV](crates/wmedia_dsp/README.md#dct-iv-rotations)。旋转、FFT 与八路并行变换使用 `fearless_simd`。x86-64 保留 AVX2 特化，每次旋转八个复数采样。
- [音频运算](crates/wmedia_dsp/README.md#audio-kernels)提供混音、加窗、增益与按原顺序累加的乘积。单独启用 `audio` 不会引入编解码器。AAC-LC 通过 `aac` 使用折叠、重叠相加和频谱处理。SILK 和 CELT 通过 `opus` 使用预测、频带处理和 CELT 变换。码流、表格、历史状态与决策由编解码器维护。
- [HE-AAC](crates/wmedia_dsp/src/he_aac/mod.rs) 在解码器和 DSP 包中都需要同时启用 `aac_dec` 与 `he_aac_dec`。仅构建 AAC-LC 时不编译 QMF、频谱带复制和参数立体声内核。单独启用扩展也不会引入解码器。
- SILK 和 CELT 共用的 [Opus 音高互相关](crates/wmedia_dsp/README.md#opus-pitch-correlation)。可选的 `opus` 特性通过 `fearless_simd` 选择指令集，并行计算多个延迟值。每个延迟值均按采样顺序分别乘、加，剩余一至三个延迟值用局部标量运算处理。

#### 所有包统一使用的 DSP 规则

适合向量化的 DSP 内核统一以 `fearless_simd` 为基础实现。它负责跨平台运算、无 SIMD 时的回退、平台特化的输出对照和内部性能基准。**不单独维护纯标量实现**，测试目录也不复制一套完整算法。标量和向量代码都可能写错算法。另写一套标量代码不能证明正确性，还要重复维护库已经提供的回退机制。

短输入、不足一个向量的尾部、特殊边界以及存在串行依赖的计算，使用标量代码更简单或更快时可直接使用。这些局部路径属于同一个内核。测试应覆盖每种向量宽度的分界点，分组方式不应改变结果。

1. **独立验证基础实现。** 根据公开标准、官方向量、独立推导的预期值和性质测试验证结果。标准未规定的舍入、边界和采样行为由包的契约确定。覆盖无 SIMD 回退、短输入、尾部、非对齐、裁剪、行跨度和缓冲区边界。不要把待测输出直接作为预期值。
2. **按平台验证特化。** 在 x86-64、AArch64（含 Apple M 系列）和 wasm32 上验证各自支持的后端。特化实现必须通过同一套测试，并在随机和边界输入上与基础实现逐位一致。对外部参考允许的误差不能用于放宽内部一致性。优先使用 `std::arch`，仅在性能分析证明必要时使用 `asm!`。不用要求 nightly 的 `portable_simd`。
3. **用性能决定是否保留特化。** 每个内核提供 Criterion 微基准。同机同配置交替测量，并复核端到端表现。以基础实现的中位耗时为分母，特化不能出现可重复的减速。节省不超过 3% 时优先保留维护成本较低的基础实现，超过 3% 至 5% 时复测并评估热点占比和端到端收益，超过 5% 时优先保留有收益的特化。外部验收独立执行，仍须逐点达到适用行业对照吞吐量的 90% 和各产品的质量要求。

#### DSP 模块边界

`wmedia_dsp` 先按编解码标准或共享运算划分模块，再按后端和计算职责拆分。父模块统一导出公开名称。编解码器和转换器负责流状态、调度、格式校验和采样计划，向 DSP 传递数据和参数，无需选择指令集。

| 模块 | 职责 |
|---|---|
| `mod.rs`、`types.rs` | 公开导出、共享数据、输入契约和常量 |
| `dispatch.rs` | 校验内核输入、选择后端、决定通用回退策略、处理各后端共有的尾部 |
| `portable/` | 用 `fearless_simd` 实现完整的基础内核，不依赖平台特化 |
| `x86/avx2`、`aarch64/neon`、`wasm/simd128` 等 | 仅实现实测有收益的特化。各自负责指令特有的前置条件和内存安全，unsafe 操作限制在对应后端内 |
| 模块测试和 `tests/` | 独立预期值、强制回退、跨后端一致性和缓冲区保护检查 |

尽量在创建会话或计划时选择一次后端。大型内核集合从可移植函数表出发，逐项覆盖。若调用方有等价路径，可选批量加速入口可以缺省。分发放在内层循环之外。单一基础内核可以直接调用，小模块可以省略不需要的层次。各后端不相互调用。公共接口、分发和可移植计算使用安全 Rust。

结构调整与算法改动分开进行。替换基础实现或移除特化前，先与上一版对照输出和耗时。首批示例为 [Opus 互相关](crates/wmedia_dsp/src/opus/mod.rs) 和 [Scale 的像素内核](crates/wmedia_dsp/src/pixel/mod.rs)。[H.264 函数表](crates/wmedia_dsp/src/h264/dispatch.rs)在编解码两端共享基础内核。[VP8](crates/wmedia_dsp/src/vp8/mod.rs)、[VP9](crates/wmedia_dsp/src/vp9/mod.rs) 和[文件音频](crates/wmedia_dsp/README.md#file-audio-kernels)也遵循此规则。历史实现没有永久例外。

### 5.2 内存布局

- 内部运动补偿参考帧按需保留 32 像素边框，stride 按 64 字节对齐。通用 CPU 输入和外部平面不要求边框。
- 宏块级别使用紧凑的缓存结构（当前宏块及邻居的像素、MV、非零系数、预测模式），避免在热路径中访问整帧数据。
- CABAC 是不可向量化的标量瓶颈：使用精心设计的状态机和查表，靠 slice 和帧级并行弥补。

### 5.3 unsafe 策略

- 安全入口必须检查范围、stride、运算溢出及向量读取边界，或接收已验证的视图。使用 `get_unchecked` 必须证明所有构建下的边界条件，`debug_assert!` 仅作辅助。
- `unsafe` 集中在 `wmedia_dsp` 和少数编解码器内部模块，每个 `unsafe` 块必须附 `// SAFETY:` 注释。
- 依赖库（§3.2）自带的 SIMD 和 `unsafe` 不受上一条限制，用一致性测试和损坏数据测试把关。
- 用 Miri 检查可移植回退路径和标量尾部，用 fuzz（cargo-fuzz）跑解码器和解封装器。

### 5.4 线程模型

原生 H.264 编码器可通过可选的 `rayon` feature 和 `H264Config::threads` 接收应用提供的共享线程池。多 slice 默认使用作用域线程，单 slice 在调用线程执行。

H.264 解码器通过 `H264DecoderConfig` 接收同样的 `Threads`。每帧是一个任务，逐行完成解析、重建和去块，并公布已完成的行。如果任务需要另一帧尚未完成的行，它会挂在那一帧上，等这些行就绪后重新调度，因此不会阻塞线程池中的线程。这种边写边读的缓冲区是该 crate 中唯一的 `unsafe` 代码。输出与线程池无关。

- 编码器、解码器不自行创建全局线程池。应用可**提供共享线程池**（例如 rayon 池），减少并发会话之间的 CPU 争用。
- 无外部池时允许单线程执行，或使用有上限且生命周期明确的会话池。固定尺寸与池容量下，预热后分别测量像素、共享句柄、压缩包和整条链路的分配与复制量。帧池复用不等于整条链路零分配。
- stable 单线程 wasm 是基础构建。多线程作为可选独立产物，另测 `wasm-bindgen-rayon` 的工具链、共享内存与页面隔离要求。宿主负责选择产物，缺少共享内存时单线程仍可用。

### 5.5 正确性测试

- **编码器重建一致性**：编码器的重建帧必须与 FFmpeg 和 `wmedia_h264_dec` 解码同一码流的输出**逐字节相同**。
- **解码器一致性**：使用 JVT / ITU-T 官方 H.264 一致性码流。
- **封装器**：输出用 `ffprobe` 校验，并用 `mp4parse` 等独立解析器交叉验证。

## 6. 核心 API 设计（`wmedia_core`）

### 6.1 开放的格式与强类型的流描述

第三方编解码器可以只依赖 [wmedia_core](crates/wmedia_core)，使用与内置实现相同的公开接口。核心库不枚举所有编解码格式，也不依赖注册中心、具体后端或应用。格式 crate 提供关联类型和稳定的格式标识。

```rust
pub trait Codec {
    type Media;
    type Config;
    const ID: CodecId;
    fn describe(config: &Self::Config) -> (Self::Media, FramingId, Bytes);
}

pub struct StreamDesc<M> {
    pub media: M,
    pub codec: CodecParameters,
    pub time_base: TimeBase,
}
```

- `Media` 区分 `Video` 和 `Audio`。`Config` 是格式定义的强类型配置，例如 H.264 参数集。编码预设和后端调优参数留在编码器中。
- `CodecParameters` 包含 `CodecId`、`FramingId`、`init_data: Bytes`。前者标识压缩格式，同一种 H.264 格式的软件和硬件实现使用同一标识。后者约定包边界、字节表示和初始化数据的解释方式。私有格式以自有域名限定名称，表示发生不兼容变化时分配新的表示标识。标识仅用于互操作，配置项使用类型化接口。
- 例如 H.264 每包一个完整访问单元。Annex B 和长度前缀表示分开标识，后者还需说明长度字段宽度及解码初始化记录。编码器与 demux 共用流描述，decoder 与 mux 校验是否支持，必要时通过显式适配转换。未知表示应报告不支持。
- `Video` 和 `Audio` 当前分别包含可见尺寸、采样率与声道数。第一版还需描述色彩、可选标称帧率及声道布局。解码后的像素或 PCM 存储布局由帧描述。动态边界使用 `AnyStream::{Video, Audio}` 和 `AnyPacket::{Video, Audio}`，热路径保留具体类型。

### 6.2 每个包引用生效的配置快照

```rust
pub struct Packet<M> {
    pub stream: Arc<StreamDesc<M>>,
    pub data: Bytes,
    pub timing: PacketTiming,
    pub flags: PacketFlags,
}

pub struct PacketTiming {
    pub pts: Option<i64>,
    pub dts: Option<i64>,
    pub duration: Option<u64>,
}
```

[流与包](crates/wmedia_core/src/stream.rs)由真实编码会话或 demux 产生。平台在首包回调才给出配置时，先组装完整描述再交付该包。允许额外发送流发现和配置变化事件。晚加入的消费者从包即可取得匹配配置，不依赖收到过往事件。

- 相同配置共享同一份不可变描述。配置变化时，从首个受影响的包起引用新快照，排队中的旧包仍引用旧快照。接收方检查内容兼容性，指针相同只能作为快速路径。消费者可接受更新、另起一段或明确拒绝。
- 克隆包共享描述和负载，各自拥有时间与标志。输入流编号由 demux 路由层携带。每个 mux 分配独立的 `TrackId`，自行换算输出时间，不改动其他消费者的包。
- `random_access` 表示凭当前配置可从该包开始解码。第一版 H.264 以带有效配置的 IDR 作为起点。普通 I 帧、周期帧内刷新和配置变化本身都不能保证这一点。丢失依赖帧后，消费者仍需等待可恢复的起点。

### 6.3 帧的写入、共享和借用

[CPU 帧](crates/wmedia_core/src/frame.rs)的像素布局是类型参数。动态边界使用 `AnyFrame`。[`PixelFormat` 和 `ColorTags`](crates/wmedia_core/src/format.rs) 为所有编解码器描述内存和显卡中的画面。

1. `FramePool<P>::try_acquire()` 非阻塞取出独占的 `FrameMut<'_, P>`，耗尽返回 `None`。当前单生产者实现一次借出一个写入者。按实际 stride 覆写可见像素，不假设旧内容已清零。
2. `freeze()` 消耗写入者并解除对池的借用，得到可跨提交共享的 `Frame<P>`。克隆共享像素，PTS 独立。最后一个读者释放后，池可再次取得该槽。帧也可以比池存活更久。
3. `FrameRef<'a, P>` 允许同步处理外部平面。构造时检查平面数、stride、可见范围和算术溢出。需要异步持有输入的后端接收拥有数据的帧或有明确生命周期保证的设备资源。

像素布局和 CPU 访问权相互独立。平台适配器负责导入、同步和释放 CVPixelBuffer、D3D11 纹理或 WebVideoFrame。仅在格式、设备、生命周期和同步条件满足时透传。需要回读或转换时显式暴露代价。不要让平台句柄限制通用 CPU 帧的跨线程能力。

### 6.4 时间与音频

[时间类型](crates/wmedia_core/src/time.rs)对每个位置保留原始整数精度。`TimeBase` 是每 tick 的秒数，分子分母均为正并约分。`Timestamp` 允许负起点。包内 PTS、DTS 和非负时长共用描述中的时间基，`None` 表示未知，零是有效值。帧率仅供配置，保留实际采集间隔。

- 时间基换算用 `i128` 中间值一次完成，显式选择向下、向上或最近舍入（正好一半时远离零），结果溢出返回 `None`。时间原点变换与单位换算分开。涉及不同原点时由应用先建立映射。
- [`PcmBlock`](crates/wmedia_core/src/pcm.rs) 保存不可变的平面 32 位浮点样本，附带格式、每声道样本数和可选的起始位置，可由平面或交错数据构造。超过两个声道时按 WAV 的顺序排列，见 `Speaker`，由产生数据的一方说明有哪些声道。其他采样格式等编解码器需要时再加。以累计样本位置和 `1/sample_rate` 为准，换算相邻端点后取差，避免逐块累计舍入误差。报告重采样或编解码延迟、尾部排空及首尾裁剪量。
- 验收包含 30 fps 的 PTS 23110 直接换算到 90 kHz 得到 69330000，以及 48 kHz 的 168750 个 1024 样本块恰好覆盖一小时。应用时钟与媒体时间的分工见 §11。

### 6.5 同步 send / receive 与所有权

[会话接口](crates/wmedia_core/src/codec.rs)支持一次输入对应零个或多个输出。`Decoder` 对称地接收 `Packet<Self::Media>`，产出 `Self::Frame`。错误类型由 `Session::Error` 指定。

```rust
pub enum SubmitError<I, E> {
    Full(I),
    Finished(I),
    Unsupported(I),
    Failed(I, E),
}

pub enum Output<T> { Ready(T), NeedInput, Pending, End }

pub trait Encoder: Session {
    type Input;
    type Media;
    fn stream(&self) -> &Arc<StreamDesc<Self::Media>>;
    fn send(&mut self, input: Self::Input)
        -> Result<(), SubmitError<Self::Input, Self::Error>>;
    fn receive(&mut self) -> Result<Output<Packet<Self::Media>>, Self::Error>;
}
```

| 调用结果 | 调用方的下一步 |
|---|---|
| `send → Ok(())` | 输入已接收，读取可用输出。之后发生的错误由会话报告 |
| `Full(input)` | 保留原输入，先取输出或等待容量，再重试。同步后端不能同时要求先读和先写 |
| `Finished` / `Unsupported` / `Failed` | 取回未接受的输入，分别处理已关闭、格式不匹配和提交错误 |
| `Ready(item)` / `NeedInput` | 处理输出并继续读取，或提交更多输入 |
| `Pending` | 其他线程或硬件还在处理下一项。可以继续提交输入直到返回 `Full`，也可以等待。轮询前用 `set_waker` 注册或更新唤醒器，后端在可继续、出错或完成时唤醒。会返回 `Pending` 的会话还提供带时限的 `wait`。浏览器调用方让出事件循环 |
| `End` | 所有已接收输入排空，重复读取仍为 `End` |

`finish()` 幂等关闭输入，继续读取直至 `End`，期间不得要求新输入。`reset()` 丢弃积压并隔离旧回调，供 seek 或重启使用。停止单个录制端时只结束该 mux，其他消费者仍在使用的共享编码器保持运行。

### 6.6 动态选择与直播控制

注册边界用显式适配器把具体输入转换为 `AnyFrame` 接口，校验格式并在拒收时还原原值。分开处理候选枚举、具体配置探测和会话创建。探测可以异步，创建仍可能失败。报告输入布局、实际生效参数、运行时控制和零帧延迟能力。由应用选择回退。

计划让动态后端也能查询直播控制接口。码率调整要报告生效边界。请求 IDR 针对下一次成功接收的输入，背压不能消耗该请求。IDR 优先于周期刷新，无法满足的组合在配置时拒绝。软件零帧延迟模式禁止引入帧间等待的并行和 lookahead。回调式硬件单独声明延迟保证。

### 6.7 类型化配置

所有编码器的打开方式相同：预设填好一份设置，应用修改后，打开时统一检查。错误会指出是哪一项设置、问题在哪里。解码器从码流中得到其余信息，设置只用来选择线程，或应用可以同时持有多少个显存帧。软件解码器打开时不会失败，GPU 解码器在没有合适设备时会失败。

```rust
let rate = RateControl::Abr { bitrate: 6_000_000, vbv_size: 6_000_000 };
let mut config = H264Config::preset(EncodingMode::Live, rate);  // 每一项都可以再改
config.slices = 8;
config.color = Some(ColorTags::BT709);
config.threads = Threads::pool(pool.clone());
let mut enc = H264Encoder::new(config, size, interval, time_base)?;

enc.set_bitrate(4_500_000)?;  // 运行时调整
enc.request_idr();
```

- `request_idr`、`set_bitrate` 和 `stream` 在软件和硬件编码器中含义相同。`set_bitrate` 只改目标码率，超过最大码率时报错。`reconfigure` 一次应用整份设置。
- core 的 `Threads` 保存应用提供的线程池和同时处理的画面数。编解码器从不自建线程池。
- 含义相同的设置在各编码器中同名。CRF 与 NVENC 的目标质量等刻度不同，保持分开。

硬件后端各自特有的参数通过各后端的类型化扩展结构提供，而不是 `set_option("rc", "vbr")`。

### 6.8 能力查询

分开报告已编译的后端、设备可用性和给定配置的实际可用性。通过尺寸、帧率、布局、码率模式和延迟约束筛选候选。Universal 可在应用启动后异步试编码，保留已验证的后端设置。创建失败时由应用选择软件实现并向用户说明降级原因。

### 6.9 错误与日志

- 每个 crate 有自己的错误类型，库代码中不 panic。编码器共用 `Invalid { setting, reason }` 和 `Unsupported { setting }` 两种形式。
- 日志使用 `tracing` facade，不强制具体实现。

## 7. 封装层（`wmedia_format`）

### 7.1 sans-IO 设计

封装/解封装器不读写文件或 socket：

- **demuxer**：输入字节 → 输出 packet / 事件（新流、需要 seek 到某偏移等）。
- **muxer**：输入 packet → 输出字节块（以及需要回写的位置，如 mp4 的 `moov`）。

存储和传输由应用负责。本地文件、网络流与浏览器范围请求可复用同一套[读取接口](crates/wmedia_format/README.md#read-a-container)。

- `MediaReader` 是读取文件的接口。它按内容识别视频容器和独立音频文件，报告文件内容，并用同一种方式跳转。调用方按请求提供字节范围，不会读取不需要的数据。
- 各容器的读取器也可以单独使用，用于 SRT 这类没有大小、没有结尾的直播输入。
- `Mp4Demuxer::poll` 请求绝对字节范围。应用可以跳过媒体数据寻找索引，预读并复用窗口，也可以在普通 MP4 和 MOV 中定位。`read` 接收完整的内存文件。
- `MatroskaDemuxer`、`MpegTsDemuxer` 和 `FlvDemuxer` 用 `push` 接收连续数据块，用 `finish` 排空。Matroska 可根据已收到的 Cues 返回新的起读位置，TS 会报告节目变化和丢包。FLV 交付前校验每个标签，音视频共用毫秒时钟。
- 输入轨道号来自容器。新描述生效前先发轨道事件，每个压缩包持有自己的描述快照。`AnyStream` 和 `AnyPacket` 用于发现和路由，选定的编解码器接收有具体媒体类型的包。

`MediaReader` 遵守以下规则：

- 文件没有说明的内容就是未知，不猜测。时长会注明来自样本、文件字段还是估算。无法读取的轨道也会列出并附上原因，其他轨道照常可用。
- 跳转状态分为可用、需要扫描和不支持。扫描要通读文件，不会自动开始。回到开头始终可行，所以任何文件都能循环播放。
- 跳转后，每条视频轨从目标时间或之前的关键帧开始，声音从解码器需要的预卷开始。应用重置解码器，全部解码，再丢弃目标时间之前的内容。
- 一个步骤需要文件的多处数据时，在完成之前能同时看到它们。即使调用方每次只保留一段，同一请求也只需回答一次。

为每个容器提供公开映射接口。[`Mp4CodecMapping`](crates/wmedia_format/src/lib.rs) 在轨道的 sample entry 和 `StreamDesc<M>` 之间双向转换。`MatroskaCodecMapping` 读取 TrackEntry，`MpegTsCodecMapping` 把 PES 数据分成有具体媒体类型的包，`FlvCodecMapping` 按旧版编码编号或增强型 FourCC 解析标签体。应用在解封装器实例上显式注册自己的适配器。码流负载转换独立于 sample entry，适配器需明确支持的表示和拒绝条件。FLV 同时开放序列头和单个音视频负载构造，供 RTMP 应用复用。

### 7.2 第一版支持的格式

| 格式 | mux | demux | 用途 |
|---|---|---|---|
| fMP4 | ✅ | ✅ | **录制默认格式** |
| WAVE、原生 FLAC、MP3 | — | ✅ | 文件读端导入独立音频 |
| Ogg | — | ✅ | 单条 Opus 或 Vorbis 逻辑流 |
| M4A | — | ✅ | 使用 MP4 读端导入 AAC |
| MP4 / MOV | 仅 MP4 | ✅ | MP4 多音轨录制、MP4 和 MOV 导入 |
| FLV | ✅ | ✅ | 文件导入和 RTMP 推流 |
| H.264 Annex B 裸流 | ✅ | ✅ | 调试、测试 |
| MKV / WebM | — | ✅ | 导入视频，含 WebM 的透明通道 |
| MPEG-TS | ✅ | ✅ | SRT 输入和输出 |

### 7.3 录制默认使用 fMP4

默认录制采用 fMP4，尽早写入初始化段，持续提交完整分片。`finish` 在末尾追加关键帧索引，并返回一个补丁，用几个字节改写文件开头，写入时长。缺少这两者也能播放。中断的文件两者都没有，`MediaReader` 通过扫描建立索引。恢复范围取决于实际落盘情况。验收应覆盖末尾截断和首个可解码画面前取消录制。结束后可选重封装为 faststart MP4。

### 7.4 多音轨 MP4

所有文件共用 `Recording`，做不到的操作返回错误，应用用 `Container::capabilities` 查询。普通 MP4 可以在录制中增加和结束音轨，画面和其他音轨不受影响。

MPEG-TS 使用单独的 `MpegTsMuxer`，因为直播传输的需求与文件相反。`Recording` 要等关键帧，把时间移到零点，结束时还要写入数据。`MpegTsMuxer` 可以只有声音，保留源时间，让多路流的时间可以互相比较，每个包都立即返回。

- 音轨的有效区间是 `[start, end)`，用该轨采样率下的源时间线绝对采样位置表示。封装器只换算录制原点，不自行扣除预卷。
- 起点前的一个 AAC 包留给解码器，用编辑列表隐藏。缺少它时位置不变，报告预卷长度。终点落在包内时按采样截断。
- 包必须首尾相接。位置从第一个包累计，允许相差一个采样，误差不会逐包累加。断档返回期望位置和实际位置，静音由应用编码。
- 指定的默认音轨没有声音时，第一条有声音的音轨成为默认。没有声音的音轨不写入文件，`finish` 返回实际清单。

结束时的补丁把许多小的媒体 box 合成一个，播放器打开长文件更快。索引在结束时写入，中断的录制没有索引。需要恢复时，录制同时写一份日志：

- 应用先让媒体落盘，再让检查点的日志落盘。最后一个检查点之后的内容会丢失。
- 两个文件都带会话标识，日志和每个检查点的媒体都有校验。恢复采用最后一个与媒体相符的检查点，不会混用两次录制。
- 重放日志与正常结束使用同一套代码，得到相同的文件。恢复只给出方案，可以重复执行。
- 索引可以只留在日志里，录制时内存不随时长增长。
- 日志是带版本号的二进制格式，目前为 1。遇到不认识的版本会拒绝。

## 8. 其他组件

### 8.1 `wmedia_scale`

- [CPU 转换](crates/wmedia_scale/README.md)覆盖 YUV420P、NV12、BGRA、RGBA 互转，也能将 YUY2 和 YUVA420P 转为打包 RGB。支持 BT.601、BT.709 和 BT.2020 非恒定亮度矩阵，全范围和有限范围。双线性和双三次缩放均可借用平面并复用转换计划。摄像头的 YUY2 布局不进入硬件能力列表。
- 转换内核放在 `wmedia_dsp`。按 §3.2 评估 `yuv`、`pic-scale` 和 `fast_image_resize`。前两者只在[测试台实验](crates/wmedia_bench/research/video/scale/README.zh.md)中启用。libyuv 仅作为独立的原生对照。

### 8.2 `wmedia_audio`

文件播放另由 [`wmedia_audio_file`](crates/wmedia_audio_file/README.md) 接收单条选定音轨的样本，在实际输出时钟上统一处理预卷、编解码延迟、编辑区间和跳转裁剪。返回的 PCM 可直接交给宿主，宿主管理重采样和循环。

- 重采样：参考或依赖 `rubato`。
- `wmedia_opus` 使用安全 Rust 实现 core 的会话接口。`opus_enc` 和 `opus_dec` 分别启用编码器和解码器。都不启用时仍可解析包头和拆组包。
- 编解码均采用 48 kHz，支持单、双声道。原构造函数保留 20 ms 的 CELT 包和 120 个采样的延迟。语音和通用音频配置的延迟为 312 个采样，支持 SILK、Hybrid 和 CELT。会话可调整包时长、码率、预计丢包率、带内纠错和静音抑制。调用方控制播放时机，按采样数报告丢包。
- AAC：自研纯 Rust 的 AAC-LC 编码器，支持 44.1 和 48 kHz、单声道和立体声，各平台使用同一个编码器。数值表和心理声学模型参考 libxaac。
- AAC 解码器同样自研，因为 Symphonia 不支持 HE-AAC。支持最多八个声道的 AAC-LC。默认不编译 SBR 和参数立体声解码器，可通过 `he_aac_dec` 启用 HE-AAC v1、v2。两种构建都能读取流描述，测试按 ISO 一致性码流的误差上限检查解码结果。HE-AAC 的工具参考 libxaac。另有一个函数把多声道混成立体声。
- 持续跟踪两个编码器的速度和音质，以及两个解码器的速度。AAC 对照 FFmpeg 自带的编解码器。Opus 测速同时对照直接调用的锁定版 libopus 和 FFmpeg 的 libopus 编解码线程。互通检查和编码音质评测继续使用 FFmpeg。

### 8.3 `wmedia_hw`

- macOS：VideoToolbox（H.264 编解码）、AudioToolbox（AAC）。
- Windows 编码：直接调用 NVENC。`probe` 返回显卡、驱动版本和支持的上限，供应用决定界面选项。打开编码器时会再次检查，因为探测无法预知会话数是否已满。NVENC 使用独立的配置类型，只与软件编码器共用数据包、时间戳和色彩标记。
- 一套 NVENC 绑定支持 12.2、13.0 和 13.1 三个接口版本，自动使用驱动支持的最高版本。每项设置从哪个版本开始可用记录在一张表里，版本不够时报错并指出是哪项设置。输入支持内存、D3D11 纹理、D3D12 资源，以及解码器输出的帧，这些帧始终留在显存中。没有开放的设置及原因见 [crate README](crates/wmedia_hw/README.md)。
- Windows 解码：H.264、HEVC、VP9 和 AV1 可以走 D3D12 或 D3D11，规则与 NVENC 相同。`probe` 列出每张显卡在每套接口下能解码的格式、位深和尺寸。由应用选择接口，码流不受支持时报错，库不会改用另一套。推荐 D3D12，因为它直接在渲染所用的设备上解码，画面不需要拷贝，并用 fence 标明何时可用。
- 已支持 8 位的 H.264，以及 8 位和 10 位的 HEVC、VP9、AV1，色度均为 4:2:0。每种格式有自己的解码器类型，设置相同。10 位的帧是 P010 纹理，HDR 不做转换。
- 各种格式相同的部分放在 `wmedia_core` 的 `decode::Queue`：正在解码的帧、显示顺序、等待，以及损坏如何传播。格式 crate 负责语法和参考帧管理，后端只解码单个图像。
- 解码出的帧是一张纹理，时间、尺寸、色彩标记和损坏标志与内存帧相同。应用释放后，纹理归还给解码器。应用设置最多同时持有多少帧，超出后 `send` 返回 `Full`。复制到内存是一个单独的调用，不会自动发生。
- 丢失的片和帧始终会标记。发现片内部的错误数据是一个选项，默认关闭，因为向驱动查询会降低速度，而且只有 D3D12 的报告可用。在 D3D11 上打开这个选项会报错。软件解码器不需要额外开销就能发现，因此没有这个选项。
- 驱动声称支持的能力不能全信。NVIDIA 驱动在 D3D12 中报告支持到 8192×8192，但打开这样的 H.264 解码器，小于 144 或大于 8192 像素的 HEVC 解码器，或者小于 128 或大于 8192 像素的 VP9、AV1 解码器，会让整个设备丢失。会造成这种后果的尺寸和码流特性，在交给驱动之前就会被拒绝。NVENC 在 D3D12 中也列出 RGBA，却不接受这种纹理，因此 `Capabilities::textures` 按接口返回一张以实测为依据的格式表。使用其他格式时，在送入第一帧之前就会报错，库不会自动转换。
- VP9 和 AV1 的任何一帧都可以改变尺寸。这时纹理换成新尺寸，解码器对象保留，因为 NVIDIA 驱动把 VP9 的概率存在里面。AV1 的帧按规范始终带胶片颗粒，参考帧则不带，所以在 Direct3D 12 上这样的每一帧需要两张纹理。
- 两套接口使用相同的图像参数，因此码流解析和参考帧管理共用，只有提交和纹理部分不同。NVIDIA 驱动在两套接口里都不提供 VP8，所以 VP8 用软件解码。
- 不静默切换后端，也不静默修改设置。没有驱动、驱动过旧、设置不受支持、会话数已满、编码中途失败分别报告不同的错误，由应用决定如何处理。
- 系统自带的编解码器：Windows 通过 Media Foundation 提供 H.264 和 AAC 的编码与解码，应用因此可以不编译软件实现。它们实现相同的会话 trait。`mf::probe` 列出已安装的编解码器，并标明是否在显卡上运行，由应用选择其中一项打开。Windows 的 N 版本没有 Media Foundation，所以在运行时加载。以后的 VideoToolbox 和 AudioToolbox 采用同样的方式，feature 命名如 `h264_vt_dec`。
- Windows 没有报告的问题，由我们实测后拒绝。它的编码器在可变码率模式下会接受新码率却不生效，所以这时 `set_bitrate` 返回错误。解码器给第一帧的时间可能是推算出来的，因此我们按显示顺序确定它是哪一帧。
- `wmedia_audio_file` 的 `FileDecoder::with_decoder` 接受任意解码会话，因此这个 crate 不依赖 `wmedia_hw`。
- wasm：WebCodecs（`VideoEncoder`/`VideoDecoder`/`AudioEncoder`）。
- 浏览器按具体配置异步探测 H.264 和 AAC。缺少支持时明确报告。wasm 性能以实测为准。平台发布前的许可评估见 §2。

## 9. 参考项目

| 项目 | 许可证（SPDX） | 最新版本 / 最近更新 | 参考内容 |
|---|---|---|---|
| rav1e | BSD-2-Clause | 0.8.1 / 2025-06 | **编码器工程实践**：DSP 分发、tile 并行、码率控制与 lookahead 组织、与 C/asm 的一致性测试 |
| v_frame（现归 rust-av 组织） | BSD-2-Clause | 0.7.0 / 2026-06 | 帧平面结构（边框、对齐） |
| rav1d | BSD-2-Clause | 1.1.0 / 2025-05 | 解码器 SIMD 分发、帧级多线程、追平 C 版本性能的经验 |
| openh264（cisco/openh264） | BSD-2-Clause | — | H.264 算法细节 |
| [rusty_h264](https://github.com/remade-with-rust/rusty_h264) | BSD-2-Clause | [0.17.4](https://github.com/remade-with-rust/rusty_h264/pull/40) | [编码器优化验证方法](https://github.com/remade-with-rust/rusty_h264/blob/main/CHANGELOG.md)、[屏幕滚动回归测试](https://github.com/remade-with-rust/rusty_h264/commit/48405e5220eb988397bb1a3ec60c0d8c82583a58) |
| less-avc | MIT OR Apache-2.0 | 0.1.6 / 2026-12 | 纯 Rust H.264 码流写入入门参考 |
| h264-reader | MIT OR Apache-2.0 | 0.10.0 / 2026-12 | 推送式 NAL / SPS / PPS 解析器的 API 设计 |
| [mp3dec](https://github.com/raphlinus/mp3dec/tree/cdaaedc5ddff3304b340ef2f16914cc948f32edd/src) | MIT | 0.1.0 | 为[文件播放](crates/wmedia_audio_file/README.md#source-and-notices)移植 Layer III 表、变换与合成 |
| [mp4-rust](https://github.com/alfg/mp4-rust) | MIT | 移植版本 0.14.0 | MP4 box、样本表和分片解析（MIT） |
| [matroska-demuxer](https://github.com/hasenbanck/matroska-demuxer) | Zlib OR MIT OR Apache-2.0 | 移植版本 0.8.3 | Matroska 和 WebM 元素、数据块与分帧（MIT） |
| [mpeg2](https://github.com/Streetblock/mpeg2-rs) | MIT OR Apache-2.0 | 移植版本 0.1.0 | MPEG-TS 同步、节目表、PES 与时间戳（MIT） |
| scuffle（`scuffle-h264`/`-flv`/`-mp4`/`-amf0`/`-rtmp`） | 库：MIT OR Apache-2.0；**仓库中的可执行程序：AGPL-3.0** | 0.1–0.2 / 2025-05~06 | 基于 `bytes` 的零拷贝 mux/demux，直播场景。只能参考/依赖库 crate，不要碰其可执行程序代码 |
| mp4parse（Mozilla） | MPL-2.0 | 0.17.0 / 2023-05 | MP4 解析的健壮性与 fuzz 经验（仅借鉴设计）。更新已不活跃 |
| Symphonia | MPL-2.0 | 0.6.1 / 2026-08 | `FormatReader`/`Decoder` 的 trait 设计；其他音频格式的解码可作为依赖 |
| rust-av（`av-data`/`av-format`/`av-codec`） | MIT | 2024-11 | 早期 Rust 原生多媒体框架的数据类型设计（正反两面）。更新已不活跃 |
| GStreamer 核心 | LGPL-2.1-or-later | — | **仅设计**：caps 协商、buffer pool、GPU 内存抽象 |
| gst-plugins-rs / gstreamer-rs 绑定 | MPL-2.0 OR Apache-2.0 OR MIT（三选一） | 0.25.4 / 2026-09 | Rust 侧插件的写法；可选 Apache-2.0 授权使用 |
| cros-codecs | BSD-3-Clause | 0.0.6 / 2025-06 | 硬件编解码后端的分层设计、H.264 解析器 |
| pic-scale | BSD-3-Clause OR Apache-2.0 | 0.7.18 / 2026-12 | SIMD 缩放 |
| yuv (yuvutils-rs) | BSD-3-Clause OR Apache-2.0 | 0.8.23 / 2026-12 | SIMD YUV ↔ RGB 转换 |
| fast_image_resize | MIT OR Apache-2.0 | 6.2.0 / 2026-11 | SIMD 缩放 |
| rubato | MIT OR Apache-2.0 | 5.1.1 / 2026-12 | 音频重采样 |
| libxaac（Ittiam） | Apache-2.0 | 2026-10 | AAC-LC 数值表、心理声学、长短块切换、TNS；解码用的 SBR 和参数立体声 |
| libavc（Ittiam） | Apache-2.0 | 2026-12 | H.264 解码，含 B 帧、CABAC 和 High Profile |
| libhevc（Ittiam） | Apache-2.0 | 2026-12 | 硬件解码所需的 HEVC 头解析和参考帧管理 |
| libvpx | BSD-3-Clause | 1.17.0 | VP8 和 VP9 解码，部分代码由此移植。使用它的测试码流检查解码器，并直接调用原生解码器做速度对照 |
| libaom | BSD-2-Clause | 2026-12 | 用它的测试码流检查 AV1 解码器 |
| libwebm | BSD-3-Clause | 2026-12 | MKV/WebM 解封装 |
| nv-codec-headers | MIT（见各头文件） | 13.1.15.0 / 2026-12 | NVENC 接口定义，翻译成 Rust |
| [kodecs-opus](crates/wmedia_opus/NOTICE) | BSD-3-Clause | 0.3.1 | 移植到 `wmedia_opus` 和 [`wmedia_dsp`](crates/wmedia_dsp/NOTICE) 的 Rust 算法和表格 |
| [fearless_simd](https://github.com/linebender/fearless_simd) | Apache-2.0 OR MIT | 1.4.0 | 按 Apache-2.0 使用，为 DSP 内核提供跨平台向量运算与回退 |
| libopus（xiph/opus） | BSD-3-Clause | 1.6.1 | Opus 算法和编解码控制的参考源码，另用于互通、速度和音质对照 |
| `openh264` crate（openh264 绑定） | BSD-2-Clause | 0.9.10 / 2026-11 | 可选 benchmark 对照 |
| bytes | MIT | 1.12.2 / 2026-11 | `Packet` 的数据载体 |

**仅作对照、不可依赖也不可参考源码的项目：**

| 项目 | 许可证 |
|---|---|
| x264 | GPL-2.0-or-later |
| FFmpeg | LGPL-2.1-or-later（启用 `--enable-gpl` 后为 GPL-2.0-or-later） |
| fdk-aac | Fraunhofer FDK 自有许可证（与 GPL 不兼容，含专利条款），不能作为依赖或参考 |
| FAAC、FAAD2 | LGPL-2.1 / GPL-2.0 |
| 上述项目的 Rust 移植，或来源不明的实现 | 无论其标注何种许可证 |

许可证于 2026-12-15 通过 crates.io API（crate 的 `license` 字段）和各仓库 LICENSE 文件核对。引入依赖时仍需在 `cargo-deny` 中复核，因为版本更新可能改变许可证。

编码器内核参考 rav1e，解封装参考[移植来源说明](crates/wmedia_format/README.md#source-and-notices)，其他容器工作参考 scuffle 和 h264-reader，trait 设计参考 Symphonia。

## 10. 里程碑

| 阶段 | 内容 | 完成标准 |
|---|---|---|
| **P0** | 核心类型与契约测试、H.264 码流写入、benchmark、纯 I 帧 CAVLC 编码器 | 独立 crate 互操作、帧池、时间与状态测试通过。外部 FFmpeg 能解码，重建逐字节一致，测试台输出 fps 与可比较的 BD-rate |
| **P1** | 标量 P 帧、运动估计、去块、CBR/VBV/CRF、fMP4/MP4/FLV mux | 真实 H.264 配合预制 AAC 样本通过中途起录、停止与时间偏移测试（§11） |
| **P2** | 标量算法、编码工具、性能分析、SIMD、并行（§10.1） | 按 §4.1 分场景验收 |
| **P3** | 以 Universal 验证软件编码集成，H.264 解码、MP4/MOV 导入、像素处理 | 验证 1080p60 直播与导入、seek、缩放、再编码。明确含重排帧的输入支持范围 |
| **P4** | 硬件后端、音频组件、MKV/WebM 和 MPEG-TS 集成、VP8/VP9 解码、解码性能 | 在声明支持的平台验证直播、录制和文件导入。分别公布纯 Rust、平台和可选原生能力 |
| **P5** | 录制调优和 psy-rd | 对标 x264 `medium`，用于录制 |

### 10.1 P2 实施顺序与验证

P1 轻量审查确认正确性、架构边界与已知风险。保留 P1 作为对照，用同一输入和设置跟踪每次变化。早期测量用于发现回归，P2.6 固定验收协议并建立基线，后续各阶段按该协议回归，P2.12 对组合后的编码器正式验收。

| 阶段 | 工作 | 验证重点 |
|---|---|---|
| P2.1 | 完善标量运动搜索、快速 P_Skip、消除重复计算 | 静止、局部变化、快速滚动、裁剪边缘和色度变化。记录耗时、大小和画质，见[首轮实测](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets)及[真实素材、码率收敛与内存分配](crates/wmedia_bench/research/video/enc/protocols/regression_inputs.md) |
| P2.2.1 | CABAC 与 Main Profile 参数集 | 保留 CAVLC 对照。验证 I/P slice、I_PCM、P_Skip、重试与 AVC 封装 |
| P2.2.2 | 半像素与四分之一像素运动估计 | 六抽头亮度滤波、八分之一像素色度插值、边界延拓和去块强度 |
| P2.2.3 | 模式决策 | 按 SATD 和估算码率选择 16×16、16×8、8×16、8×8 帧间分区或 Intra4×4，比较弱残差的编码代价 |
| P2.2.4 | 方差 AQ | 按可见亮度方差调整宏块 QP，验证差值信令、去块和 VBV 重试。跟踪[真实素材上的码率、质量与耗时](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets) |
| P2.3 | 性能分析、热点排序、DSP 分发设计 | [三类素材采样、内核基准和逐字节复测](crates/wmedia_bench/research/video/enc/mac/kernels.md#which-kernels-matter)，确定分数像素 SAD 与预测块的分发边界 |
| P2.4.1 | AArch64 NEON | [分数像素 SAD 和亮度预测](crates/wmedia_bench/research/video/enc/mac/kernels.md#motion-search-and-prediction)，验证逐位一致、标量回退与端到端收益 |
| P2.4.2 | x86_64 AVX2 | 对相同内核验证特性检测、逐位一致和实际编码收益 |
| P2.4.3 | wasm32 simd128 | 保留可移植构建，对比两种构建的输出与执行时间 |
| P2.4.4 | 跨架构复审 | 复核标量回退、指令集选择、码流和真实素材性能 |
| P2.5 | 零帧延迟的 High profile 探索 | WebRTC 保留 Constrained Baseline，单独评测 High |
| P2.6 | 按 §4.1 固定四组基线 | 使用 OpenH264、x264 veryfast + zerolatency、veryfast VBV、medium CRF 及各自的四档测试 |
| P2.7 | 低分辨率前视与 MB-tree | 估计块级帧内、帧间成本及运动，沿参考依赖反向传播重要性。与空间 AQ 联合分配 QP，保留帧间重要性差异，验证场景切换、强制 IDR、降码率、VBV 重试和排空 |
| P2.8 | 分层率失真优化（RDO） | SAD、SATD 初筛后比较重建失真和 CABAC 估算比特数。隔离候选的系数、重建和熵状态，只提交胜出者 |
| P2.9 | 扩展预测与自适应 GOP | 补齐帧内方向和 Intra16×16，评估 B 帧分块、Direct、加权预测、多参考帧、自适应 B 帧数量及分层 GOP |
| P2.10 | 前视并行与帧级并行 | 先将前视与编码流水并行，再从 Recording CRF 扩展到 Live VBV。验证参考行滤波进度、预算预留、失败回滚、切换边界、共享线程池和背压 |
| P2.11 | 量化与系数优化 | 逐项评估 trellis 和 RDOQ，比较实际残差比特数、重建质量和 CPU 开销 |
| P2.12 | 联合调优与正式验收 | 沿用 §4.1 和 P2.6 的固定对照，按模式、素材、分辨率和码率点公布速度，逐条曲线报告三项 BD-rate，未达标项保持开放 |

三种模式共享编码工具。下表为实现目标，具体启用范围由对照实验决定。

| 能力 | ZeroLatency | Live | Recording |
|---|---|---|---|
| 空间 AQ 与 MB-tree | 空间 AQ 可选，无前视 | 空间 AQ，默认前视 10 帧 | 空间 AQ，默认前视 40 帧 |
| 模式决策与量化 | 快速筛选 | 选择性 RDO，按收益评估 trellis | 深度 RDO、trellis 和 RDOQ |
| 参考结构 | 无 B 帧，评估多参考 | 自适应 B 帧，评估多参考 | 自适应及分层 B 帧、多参考 |
| 并行 | 独立切片 | 前视和帧级并行，切片可选 | 前视和帧级并行，切片可选 |

从 P2.7 起，分析结果随显示顺序输入保存，编码任务只读所需区域。分析和编码复用有界存储，重试不推进参考状态。逐项开关新工具，独立解码验证重建，记录 CPU、峰值内存、队列深度和尾延迟。以下是[原 Mac 协议](crates/wmedia_bench/research/video/enc/protocols/regression_inputs.md)下的 P2.5 实验。

| 阶段 | 工作 | 验证 |
|---|---|---|
| P2.5.1 | 按宏块和象限批量预测、计算 SATD | 所有运动相位和边缘与原 4×4 路径对照 |
| P2.5.2 | 融合残差、变换、量化和重建 | 在改变编码决策前验证码流和重建逐字节一致 |
| P2.5.3 | 增加 8×8 变换选择与 CABAC 语法 | 独立解码验证，单独测量码率和失真变化 |
| P2.5.4 | 调整模式决策成本并测量整机 | 沿用原协议的速度与画质标准 |

两类优化分开验证，避免算法变化掩盖实现错误。

- **保持码流的实现优化**。对同一输入、配置和控制序列，逐包比较编码字节，检查时间、随机访问标志和重建画面。
- **改变码流的算法优化**。每帧重建须与独立解码结果逐字节一致，同时报告速度、码率与画质的变化。单个合成样例只能说明相应场景。

## 11. 应用集成验证

### 11.1 库与应用的边界

| 领域 | wmedia 提供 | 应用负责 |
|---|---|---|
| 音频与时间 | 整数时间基换算、样本计数、音频块、延迟信息 | 播放时钟、混音与同步 |
| 视频 | CPU 平面视图、帧池、布局转换与设备导入能力 | 合成、渲染与资源同步 |
| 媒体会话 | 能力查询、配置快照、封装和解封装 | 会话生命周期、调度、网络与文件 IO |
| 浏览器 | 单线程 wasm、可选 WebCodecs 适配、就绪通知 | 事件循环、权限、任务取消与资源释放 |

音频位置以采样数表示，时间基为 `1/sample_rate`。跨时钟换算时使用累计位置，避免逐块取整造成误差累积。项目、设备和网络标识不进入流描述。

### 11.2 验收用例

1. **直播中途起录**。共享一个实际编码会话，A 持续推流，B 在 GOP 中途加入。B 从包获取当时的配置，等待或请求可解码 IDR，以该帧为录制零点并按同一原点平移音频。验证 A 的时间线不变。停止 B 后 A 继续运行。覆盖首个 IDR 前取消、队列满、丢失首个新配置包、分辨率变化和旧包积压。慢消费者的缓冲上限与丢弃策略由应用决定。
2. **导入与转码**。MP4 解封装后解码、缩放、再编码，兼容音轨可直通。检查预览、暂停、seek 后无旧帧、结束排空、释放与重新打开。解码端的重排与 B 帧编码分开验证。
3. **实时反馈与跨端**。强制 IDR 的请求遇到背压后仍生效，改码率不重建软件编码器。测试模拟延迟回调、硬件创建失败和浏览器缺少目标配置。验证应用可切换至支持的替代路径，异步回调不会污染新会话。

## 12. 工程规范

- Rust edition 2024，MSRV 在第一次发布时确定。[rust-toolchain.toml](rust-toolchain.toml) 为开发和 CI 固定一个稳定的次版本。
- 命名：crate、模块、文件一律用下划线（`wmedia_h264_enc`）。
- CI 骨架运行原生 release 测试、wasm 编译、clippy、rustfmt、rustdoc 和 cargo-deny 许可证检查。随实现加入 Miri 对回退路径和标量尾部的检查、定期 cargo-fuzz 和浏览器运行测试。
- 性能回归：`wmedia_bench` 在固定机器上运行，PR 中报告 fps 与 BD-rate 变化。解码器和编码器报告相对 FFmpeg 的速度，软件编码器还报告同画质下的码率，并保留每次记录。
- 文档：每个公开 API 需要 rustdoc；每个 crate 的 README 写明范围与非目标。

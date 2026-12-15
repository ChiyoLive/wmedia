# wmedia 设计文档

[English](DESIGN.md) | 简体中文

> 状态：草案（v0）
> 许可证：Apache-2.0
> 命名约定：crate、模块、文件名一律使用下划线 `_`，不使用连字符 `-`。

## 1. 定位与目标

wmedia 是一套纯 Rust 的音视频处理生态，目标是在 Rust 生态内闭环地提供 FFmpeg 级别的能力：编解码、封装/解封装、像素与音频处理、平台硬件加速。

它是一个**独立的开源项目**，但第一个用户是 `chiyocast_desktop`（直播/录制桌面软件）。第一版的范围由 chiyocast_desktop 脱离 FFmpeg 所需的能力决定。

### 1.1 第一版的核心交付物

**一个纯 Rust 的 H.264 软件编码器，速度与压缩效率对标 x264。**

背景：chiyocast_desktop 目前的软件编码依赖 openh264，画质和效率都很差，用户实际上只能依赖硬件编码（NVENC/QSV/AMF）。没有可用独显或驱动有问题的用户等于没有软件编码可用。

### 1.2 第一版的配套能力

为了让 chiyocast_desktop 能真正移除 `ac-ffmpeg`，第一版还需要：

- H.264 解码（WebRTC/SRT 订阅、导入视频）
- MP4 / fMP4 / FLV 封装，MP4/MOV 解封装
- 像素格式转换与缩放（yuv420p / nv12 / bgra / rgba）
- 音频：Opus 编解码、AAC 编解码（见 §8.2 的取舍）
- 平台硬件编解码后端（VideoToolbox、Media Foundation、WebCodecs）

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
- 不做命令行工具。
- 不做网络协议（RTMP、SRT、WebRTC、HLS 等），它们可以作为未来独立的 crate。
- 不做 H.264 之外的视频编码器；不支持隔行扫描、10-bit、4:2:2/4:4:4。
- 不支持 MKV/WebM、VP8/VP9/AV1 等格式（chiyocast 遇到时提示用户或保留兜底方案）。

## 2. 许可证与知识产权约束

wmedia 以 **Apache-2.0** 发布，因此：

| 来源许可证 | 作为依赖 | 参考/移植代码 |
|---|---|---|
| MIT / Apache-2.0 / BSD | ✅ | ✅（保留版权声明） |
| MPL-2.0（如 Symphonia、mp4parse） | ✅ | ⚠️ 文件级 copyleft，原则上只借鉴设计 |
| LGPL / GPL / AGPL（FFmpeg、x264、GStreamer 核心、scuffle 的可执行程序） | ❌ | ❌ 仅可作为测试中的黑盒对照 |

规则：

1. **不阅读、不移植 x264 / FFmpeg 的源码**来实现编解码器。实现依据为 ITU-T H.264 规范、公开论文、BSD 许可的 openh264。
2. x264 与 FFmpeg 只出现在 **benchmark 与测试**中，作为外部可执行程序调用，不链接、不分发。
3. 引入任何依赖前核对其 LICENSE 文件，并在 `deny.toml`（cargo-deny）中强制许可证白名单。
4. **H.264 专利**：自研软件编码器的专利责任需要在首次公开发布前专门评估（部分专利已过期，仍有部分有效）。本文档不构成法律意见。

## 3. 整体架构

```
                         ┌──────────────────────────┐
                         │          wmedia          │  门面 crate，feature 组合
                         └────────────┬─────────────┘
   ┌──────────────┬───────────────┬───┴──────────┬──────────────┬─────────────┐
   │ wmedia_format│ wmedia_h264   │ wmedia_scale │ wmedia_audio │ wmedia_hw   │
   │ (sans-IO)    │ _enc / _dec   │              │              │             │
   └──────┬───────┴──────┬────────┴──────┬───────┴──────┬───────┴──────┬──────┘
          │       ┌──────┴──────┐        │              │              │
          │       │ wmedia_h264 │ 码流读写、表、参数集                  │
          │       └──────┬──────┘        │              │              │
          │       ┌──────┴──────┐        │              │              │
          │       │ wmedia_dsp  │◄───────┘  SIMD kernel + 运行时分发     │
          │       └──────┬──────┘                                      │
   ┌──────┴──────────────┴─────────────────────────────────────────────┴──┐
   │                            wmedia_core                               │
   │   Packet / Frame<P> / AnyFrame / Rational / Timestamp / 帧池 / 错误    │
   └──────────────────────────────────────────────────────────────────────┘
```

### 3.1 crate 划分

| crate | 职责 | 依赖 |
|---|---|---|
| `wmedia_core` | 基础类型：`Packet`、`Frame<P>`、`AnyFrame`、`Rational`、`Timestamp`、像素/采样格式、帧池、`Encoder`/`Decoder` trait、错误 | `bytes` |
| `wmedia_dsp` | 所有 SIMD 热点 kernel 及运行时 CPU 特性分发 | core |
| `wmedia_h264` | H.264 码流读写（bit reader/writer、Exp-Golomb）、NAL、SPS/PPS/slice header、Annex B ↔ AVCC、`avcC`、CAVLC/CABAC 表 | core |
| `wmedia_h264_enc` | H.264 软件编码器 | core, dsp, h264 |
| `wmedia_h264_dec` | H.264 软件解码器 | core, dsp, h264 |
| `wmedia_format` | sans-IO 的封装/解封装：mp4、fmp4、flv（之后 mpegts、mkv） | core, h264（仅参数集） |
| `wmedia_scale` | 像素格式转换与缩放 | core, dsp |
| `wmedia_audio` | 重采样；Opus、平台 AAC 的适配层 | core |
| `wmedia_hw` | 平台硬件后端：VideoToolbox、Media Foundation、WebCodecs | core |
| `wmedia` | 门面 crate，按 feature 重新导出 | 全部（可选） |
| `wmedia_bench` | 对比 x264 / FFmpeg 的 benchmark 与质量测试台（不发布） | — |

## 4. H.264 软件编码器（`wmedia_h264_enc`）

### 4.1 可量化的目标

“对标 x264”必须是可测的：

> **对标 `x264 --preset veryfast --tune zerolatency`**（同时覆盖 superfast / faster），8-bit 4:2:0，High profile，720p 与 1080p60。
>
> **目标：在相同编码速度下，BD-rate（PSNR / SSIM / VMAF）劣于 x264 不超过 10%。**

测量要求：

- 固定测试序列集（包含游戏画面、摄像头人像、屏幕/文字内容，覆盖直播主要场景）。
- 每个序列跑 4 个以上码率点，输出 fps 和 BD-rate 曲线。
- 必须在 Windows x86_64（AVX2）和 Apple Silicon（NEON）两类机器上测试。
- 测试台在第一周就要建好（见 §10 P0），之后每个 PR 都能看到性能和画质变化。

### 4.2 功能范围

| 模块 | 第一版 | 之后（录制/高画质预设） |
|---|---|---|
| Profile | Baseline / Main / High，8-bit 4:2:0，逐行 | — |
| 熵编码 | CAVLC → CABAC | — |
| 帧内预测 | I16x16、I4x4、I8x8（8x8 变换） | — |
| 帧间预测 | P 帧；16x16 ~ 8x8 分割；P_Skip；1–2 个参考帧 | B 帧、weighted prediction、mixed refs、4x4 子分割 |
| 运动估计 | dia / hex 整像素搜索 + 1/4 像素精化；MV 预测候选 | UMH、ESA |
| 模式决策 | SATD 代价 + 轻量 RD | 完整 RDO、trellis 量化、psy-rd |
| 码率控制 | CBR / ABR + VBV、CRF、CQP | lookahead、MB-tree、2-pass |
| 感知优化 | variance AQ | auto-variance AQ |
| 去块滤波 | ✅（重建必需） | — |
| 并行 | sliced threads（低延迟）、frame threads（吞吐） | lookahead 线程 |

### 4.3 直播场景的一等能力

以下能力必须从 API 设计之初就支持，不能后补：

- **运行时修改码率**（拥塞控制、WebRTC 带宽反馈），不重建编码器。
- **强制 IDR**（WebRTC PLI/FIR、推流重连）。
- **周期性帧内刷新**（intra refresh），平滑码率峰值、降低延迟。
- **单帧零延迟输出**：zerolatency 模式下 `send_frame` 后立刻能拿到该帧的码流。
- 可选的 **最大 slice 字节数**，便于 RTP 分包。

### 4.4 预设

提供与 x264 语义接近、但类型化的预设：

```rust
pub enum Preset { UltraFast, SuperFast, VeryFast, Faster, Fast, Medium }
pub enum Tune { None, ZeroLatency, Film, Animation, Screen }
```

第一版只保证 `UltraFast..=Faster` 搭配 `ZeroLatency` 的质量与速度目标。

## 5. 性能架构

### 5.1 DSP kernel 与运行时分发（`wmedia_dsp`）

所有热点运算集中在 `wmedia_dsp`，以函数表形式提供，在初始化时根据 CPU 特性选择实现：

```rust
pub struct DspFns {
    pub sad_16x16: fn(&[u8], usize, &[u8], usize) -> u32,
    pub satd_8x8: fn(&[u8], usize, &[u8], usize) -> u32,
    pub fdct_4x4: fn(&mut [i16; 16]),
    // ...
}

impl DspFns {
    pub fn detect() -> &'static DspFns; // is_x86_feature_detected! / aarch64 / wasm 编译期
}
```

kernel 清单（第一版）：

- SAD / SATD（多种块尺寸）、Hadamard
- 4x4 / 8x8 正反 DCT，DC 变换
- 量化 / 反量化
- 亮度 6-tap 亚像素插值、色度双线性插值、像素平均
- 去块滤波（亮度/色度，强/弱）
- 帧内预测（各方向）
- 方差计算（AQ）
- 像素格式转换（供 `wmedia_scale` 使用）

每个 kernel 必须满足：

1. 有一个**标量参考实现**，作为正确性的唯一标准。
2. 有 `std::arch` intrinsics 实现：AVX2（x86_64）、NEON（aarch64）、simd128（wasm32）。
3. 有 **proptest**：随机输入下 SIMD 实现与标量实现**逐位一致**。
4. 有独立的 micro-benchmark（criterion）。

先全部用 intrinsics。只有 profile 证明必要时，才对个别 kernel 使用 `asm!`。不使用 `portable_simd`（需要 nightly）。

### 5.2 内存布局

- 帧平面四周保留 32 像素边框（运动补偿越界时不需要分支），每行 stride 按 64 字节对齐。
- 宏块级别使用紧凑的缓存结构（当前宏块及邻居的像素、MV、非零系数、预测模式），避免在热路径中访问整帧数据。
- CABAC 是不可向量化的标量瓶颈：使用精心设计的状态机和查表，靠 slice 和帧级并行弥补。

### 5.3 unsafe 策略

- 热路径允许 `get_unchecked`，但必须配 `debug_assert!` 边界检查，使 debug 构建仍能捕获越界。
- `unsafe` 集中在 `wmedia_dsp` 和少数编解码器内部模块，每个 `unsafe` 块必须附 `// SAFETY:` 注释。
- CI 中用 Miri 跑标量路径，用 fuzz（cargo-fuzz）跑解码器和解封装器。

### 5.4 线程模型

- 编码器、解码器不自行创建全局线程池。线程池可以**从外部注入**（例如共享一个 rayon 池），避免 chiyocast 中多个编码器各开一组线程、互相争抢 CPU。
- 不注入时，使用内部的默认池。
- wasm 上需要 SharedArrayBuffer（页面须设置 COOP/COEP），通过 wasm-bindgen-rayon 支持多线程；必须保留单线程降级路径。

### 5.5 正确性测试

- **编码器重建一致性**：编码器的重建帧必须与 FFmpeg（以及之后的 `wmedia_h264_dec`）解码同一码流的输出**逐字节相同**。
- **解码器一致性**：使用 JVT / ITU-T 官方 H.264 一致性码流。
- **封装器**：输出用 `ffprobe` 校验，并用 `mp4parse` 等独立解析器交叉验证。

## 6. 核心 API 设计（`wmedia_core`）

wmedia 不照搬 FFmpeg 的设计，而是利用 Rust 的类型系统与所有权，在 Rust 生态闭环中榨取性能。

### 6.1 Packet：基于 `Bytes` 的零拷贝

```rust
pub struct Packet {
    pub data: bytes::Bytes,   // 可零拷贝切片、共享
    pub pts: Timestamp,
    pub dts: Timestamp,
    pub duration: Option<i64>,
    pub flags: PacketFlags,   // KEYFRAME / DISCARDABLE / ...
    pub stream_index: u32,
}
```

### 6.2 Frame：静态与动态两层

热路径使用泛型 `Frame<P>`，像素格式由类型决定，由单态化消除运行时分支；在注册表、配置等边界使用 `AnyFrame`：

```rust
pub trait PixelLayout { const PLANES: usize; /* ... */ }
pub struct Yuv420p; pub struct Nv12; pub struct Bgra; pub struct Rgba;

pub struct Frame<P: PixelLayout> {
    storage: FrameStorage,
    width: u32,
    height: u32,
    pts: Timestamp,
    color: ColorInfo,          // 色彩空间、范围、primaries、transfer
    _p: PhantomData<P>,
}

pub enum AnyFrame {
    Yuv420p(Frame<Yuv420p>),
    Nv12(Frame<Nv12>),
    Bgra(Frame<Bgra>),
    Rgba(Frame<Rgba>),
}
```

### 6.3 帧存储：CPU 与 GPU 句柄

```rust
pub enum FrameStorage {
    Cpu(PooledPlanes),                 // 来自帧池，Arc 回收
    #[cfg(target_os = "macos")]   CvPixelBuffer(/* ... */),
    #[cfg(target_os = "windows")] D3d11Texture(/* ... */),
    #[cfg(target_arch = "wasm32")] WebVideoFrame(/* ... */),
}
```

第一版实现 CPU 平面，GPU 句柄只做透传（交给 `wmedia_hw` 的硬件后端，零拷贝）。chiyocast 的 GPU YUV 转换路径依赖这一点。

### 6.4 帧池

视频帧从 `FramePool` 分配，被 drop 时通过 `Arc` 回到池中。稳定运行时每帧零分配。

### 6.5 时间

```rust
pub struct Rational { pub num: i32, pub den: i32 }
pub struct Timestamp { pub value: i64, pub time_base: Rational } // 语义与 FFmpeg 一致，方便迁移
```

### 6.6 编解码 trait：同步的 send / receive 模型

```rust
pub trait Encoder {
    type Input;
    fn send_frame(&mut self, frame: Option<Self::Input>) -> Result<(), Error>; // None 表示 flush
    fn receive_packet(&mut self) -> Result<Packet, Error>;                    // Error::Again 表示暂无输出
}

pub trait Decoder {
    type Output;
    fn send_packet(&mut self, packet: Option<&Packet>) -> Result<(), Error>;
    fn receive_frame(&mut self) -> Result<Self::Output, Error>;
}
```

- 与 FFmpeg 语义相同（降低 chiyocast 迁移成本），但不依赖任何 async 运行时。
- 回调式后端（WebCodecs）在内部把输出放入队列，对外仍是同一个 trait。
- 热路径使用具体类型（静态分发）；`Box<dyn Encoder<Input = AnyFrame>>` 只在注册表与配置边界使用。

### 6.7 类型化配置

不使用字符串参数。配置由 builder + enum 构成，不合法的组合在 `build()` 时报错：

```rust
let enc = H264Encoder::builder()
    .size(1920, 1080)
    .frame_rate(Rational::new(60, 1))
    .profile(Profile::High)
    .preset(Preset::VeryFast)
    .tune(Tune::ZeroLatency)
    .rate_control(RateControl::Cbr { bitrate: 6_000_000, vbv_buffer: 6_000_000 })
    .keyframe_interval(120)
    .thread_pool(pool.clone())
    .build()?;

enc.set_bitrate(4_500_000)?;  // 运行时调整
enc.request_keyframe();
```

硬件后端各自特有的参数通过各后端的类型化扩展结构提供，而不是 `set_option("rc", "vbr")`。

### 6.8 能力查询

```rust
wmedia::available_encoders(Codec::H264, &Constraints { width: 1920, height: 1080, fps: 60, .. })
    -> Vec<EncoderInfo>  // 软件 / VideoToolbox / MF(NVENC/QSV/AMF) / WebCodecs
```

取代 chiyocast 目前自己维护的硬件编码器探测逻辑。

### 6.9 错误与日志

- 每个 crate 有自己的错误类型（`thiserror`），库代码中不 panic。
- 日志使用 `tracing` facade，不强制具体实现。

## 7. 封装层（`wmedia_format`）

### 7.1 sans-IO 设计

封装/解封装器不读写文件或 socket：

- **demuxer**：输入字节 → 输出 packet / 事件（新流、需要 seek 到某偏移等）。
- **muxer**：输入 packet → 输出字节块（以及需要回写的位置，如 mp4 的 `moov`）。

这样同一套代码可以用于本地文件、SRT/RTMP 网络流、wasm 中的 `fetch`，并天然兼容同步和 async，不绑定运行时。提供 `std::io::Read/Write/Seek` 的便捷适配器。

### 7.2 第一版支持的格式

| 格式 | mux | demux | 用途 |
|---|---|---|---|
| fMP4 | ✅ | ✅ | **录制默认格式** |
| MP4 / MOV | ✅ | ✅ | 录制、导入用户视频 |
| FLV | ✅ | — | RTMP 推流 |
| H.264 Annex B 裸流 | ✅ | ✅ | 调试、测试 |
| MPEG-TS | — | v1.x | SRT 输入 |

### 7.3 录制默认使用 fMP4

普通 MP4 要到结束时才写 `moov`，直播软件崩溃或断电会导致整个录制文件损坏；fMP4 最多丢失最后一个分片。录制结束后可选择重封装为普通 MP4（faststart）。

## 8. 其他组件

### 8.1 `wmedia_scale`

- 第一版：yuv420p / nv12 / bgra / rgba 之间的转换，BT.601 / BT.709，full / limited range；双线性和 bicubic 缩放。
- kernel 放在 `wmedia_dsp`。可以参考或依赖 `yuvutils-rs`（BSD-3-Clause OR Apache-2.0）、`fast_image_resize`（MIT OR Apache-2.0）。

### 8.2 `wmedia_audio`

- 重采样：参考或依赖 `rubato`。
- Opus：通过 feature 绑定 libopus（BSD-3-Clause），绑定 crate 候选为 `opus`（MIT OR Apache-2.0）。
- AAC：Rust 生态没有许可证干净且可用的 AAC 编码器（fdk-aac 的许可证不兼容）。第一版 AAC 编码走平台编码器（macOS AudioToolbox、Windows Media Foundation、WebCodecs AudioEncoder）；AAC 解码可以依赖 Symphonia（MPL-2.0，仅作为依赖）。

### 8.3 `wmedia_hw`

- macOS：VideoToolbox（H.264 编解码）、AudioToolbox（AAC）。
- Windows：Media Foundation（H.264 编解码；NVENC/QSV/AMF 先通过 MF 接入，之后视需要直接接入各厂商 SDK）。
- wasm：WebCodecs（`VideoEncoder`/`VideoDecoder`/`AudioEncoder`）。
- 平台编解码器的 H.264 专利授权由平台方负责。
- 在浏览器中，若 WebCodecs 可用则优先使用；wasm 软件编码器作为兜底。预期 wasm 软件编码性能约为原生的 1/2 ~ 1/3（simd128 只有 128 位）。

## 9. 参考项目

| 项目 | 许可证（SPDX） | 最新版本 / 最近更新 | 参考内容 |
|---|---|---|---|
| rav1e | BSD-2-Clause | 0.8.1 / 2025-06 | **编码器工程实践**：DSP 分发、tile 并行、码率控制与 lookahead 组织、与 C/asm 的一致性测试 |
| v_frame（现归 rust-av 组织） | BSD-2-Clause | 0.7.0 / 2026-06 | 帧平面结构（边框、对齐） |
| rav1d | BSD-2-Clause | 1.1.0 / 2025-05 | 解码器 SIMD 分发、帧级多线程、追平 C 版本性能的经验 |
| openh264（cisco/openh264） | BSD-2-Clause | — | H.264 算法细节（唯一可合法参考的完整实现） |
| less-avc | MIT OR Apache-2.0 | 0.1.6 / 2026-12 | 纯 Rust H.264 码流写入入门参考 |
| h264-reader | MIT OR Apache-2.0 | 0.10.0 / 2026-12 | 推送式 NAL / SPS / PPS 解析器的 API 设计 |
| scuffle（`scuffle-h264`/`-flv`/`-mp4`/`-amf0`/`-rtmp`） | 库：MIT OR Apache-2.0；**仓库中的可执行程序：AGPL-3.0** | 0.1–0.2 / 2025-05~06 | 基于 `bytes` 的零拷贝 mux/demux，直播场景。只能参考/依赖库 crate，不要碰其可执行程序代码 |
| mp4parse（Mozilla） | MPL-2.0 | 0.17.0 / 2023-05 | MP4 解析的健壮性与 fuzz 经验（仅借鉴设计）。更新已不活跃 |
| Symphonia | MPL-2.0 | 0.6.1 / 2026-08 | `FormatReader`/`Decoder` 的 trait 设计；音频解码（含 AAC）可作为依赖 |
| rust-av（`av-data`/`av-format`/`av-codec`） | MIT | 2024-11 | 早期 Rust 原生多媒体框架的数据类型设计（正反两面）。更新已不活跃 |
| GStreamer 核心 | LGPL-2.1-or-later | — | **仅设计**：caps 协商、buffer pool、GPU 内存抽象 |
| gst-plugins-rs / gstreamer-rs 绑定 | MPL-2.0 OR Apache-2.0 OR MIT（三选一） | 0.25.4 / 2026-09 | Rust 侧插件的写法；可选 Apache-2.0 授权使用 |
| cros-codecs | BSD-3-Clause | 0.0.6 / 2025-06 | 硬件编解码后端的分层设计、H.264 解析器 |
| yuvutils-rs | BSD-3-Clause OR Apache-2.0 | 0.8.3 / 2025-04 | SIMD YUV ↔ RGB 转换 |
| fast_image_resize | MIT OR Apache-2.0 | 6.2.0 / 2026-11 | SIMD 缩放 |
| rubato | MIT OR Apache-2.0 | 5.1.1 / 2026-12 | 音频重采样 |
| libopus（xiph/opus） | BSD-3-Clause | — | Opus 编解码（通过绑定依赖） |
| `opus` crate（libopus 绑定） | MIT OR Apache-2.0 | 0.4.0 / 2026-08 | 候选绑定（另一候选 `audiopus` 为 ISC，但 2021 年后未更新） |
| `openh264` crate（openh264 绑定） | BSD-2-Clause | 0.9.10 / 2026-11 | chiyocast 现有软件编码的替代对象，可作为 benchmark 对照 |
| bytes | MIT | 1.12.2 / 2026-11 | `Packet` 的数据载体 |

**仅作对照、不可依赖也不可参考源码的项目：**

| 项目 | 许可证 |
|---|---|
| x264 | GPL-2.0-or-later |
| FFmpeg | LGPL-2.1-or-later（启用 `--enable-gpl` 后为 GPL-2.0-or-later） |
| fdk-aac | Fraunhofer FDK 自有许可证（与 GPL 不兼容，含专利条款），不能作为依赖 |

许可证于 2026-12-15 通过 crates.io API（crate 的 `license` 字段）和各仓库 LICENSE 文件核对。引入依赖时仍需在 `cargo-deny` 中复核，因为版本更新可能改变许可证。

参考优先级：编码器内核参考 rav1e；封装层参考 scuffle + h264-reader；trait 设计参考 Symphonia。

## 10. 里程碑

| 阶段 | 内容 | 完成标准 |
|---|---|---|
| **P0** | `wmedia_core`、`wmedia_h264` 码流写入、`wmedia_bench` 测试台；只有 I 帧的 CAVLC 编码器 | FFmpeg 可正确解码；重建帧逐字节一致；测试台能输出 fps 与 BD-rate |
| **P1** | P 帧、运动估计、去块、CBR/VBV/CRF；全部标量实现；`wmedia_format` 的 fMP4/MP4/FLV mux | 码流正确；可录制可推流（速度慢） |
| **P2** | `wmedia_dsp` SIMD（AVX2 / NEON / simd128）、sliced + frame threads、CABAC、variance AQ | **达到 §4.1 的目标**（预期是耗时最长的阶段） |
| **P3** | 接入 chiyocast_desktop 作为软件编码选项（与硬件编码并存）；启动 `wmedia_h264_dec`、MP4 demux、`wmedia_scale` | chiyocast 软件编码可用于 1080p60 直播 |
| **P4** | `wmedia_hw`、`wmedia_audio`；解码器追平性能 | chiyocast_desktop 移除 `ac-ffmpeg` |
| **P5** | B 帧、lookahead、MB-tree、trellis、psy-rd；MPEG-TS demux | 对标 x264 `medium`，用于录制 |

## 11. chiyocast_desktop 的迁移策略

chiyocast_desktop 目前在约 20 个文件中直接使用 `ac_ffmpeg` 的类型（`VideoFrame`、`Packet`、`VideoEncoder`、`Demuxer`、`Muxer` 等）。

1. **先在 chiyocast 内部加一层薄抽象**，把 `ac_ffmpeg` 类型收敛到少数模块中。
2. 由于 chiyocast 可以自由修改，抽象直接采用 wmedia 的风格（`Bytes` packet、类型化帧、sans-IO 封装），而不是模仿 FFmpeg。
3. 按模块逐步切换，顺序为：软件编码 → 录制封装（fMP4）→ FLV 推流 → WebRTC/SRT 解码 → 导入视频解码 → 音频。
4. 每一步都可以独立发布；在 P4 完成之前，FFmpeg 作为尚未迁移部分的兜底。

## 12. 工程规范

- Rust edition 2024，MSRV 在第一次发布时确定，stable 工具链。
- 命名：crate、模块、文件一律用下划线（`wmedia_h264_enc`）。
- CI：Windows x86_64、macOS aarch64、wasm32 三个目标；clippy、rustfmt、cargo-deny（许可证白名单）、Miri（标量路径）、cargo-fuzz（解码器/解封装器，定期运行）。
- 性能回归：`wmedia_bench` 在固定机器上运行，PR 中报告 fps 与 BD-rate 变化。
- 文档：每个公开 API 需要 rustdoc；每个 crate 的 README 写明范围与非目标。

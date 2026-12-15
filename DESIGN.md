# wmedia Design Document

English | [简体中文](DESIGN.zh.md)

> Status: draft (v0)
> License: Apache-2.0
> Naming convention: crate, module and file names always use underscores `_`, never hyphens `-`.

## 1. Positioning and goals

wmedia is a pure Rust audio and video processing ecosystem. Its goal is to provide FFmpeg-class capabilities entirely within the Rust ecosystem: encoding and decoding, muxing and demuxing, pixel and audio processing, and platform hardware acceleration.

It is an **independent open-source project**, but its first user is `chiyocast_desktop` (a desktop application for live streaming and recording). The scope of the first release is set by what chiyocast_desktop needs in order to stop depending on FFmpeg.

### 1.1 Core deliverable of the first release

**A pure Rust H.264 software encoder that matches x264 in speed and compression efficiency.**

Background: chiyocast_desktop's software encoding currently relies on openh264, whose quality and efficiency are both poor, so in practice users can only rely on hardware encoding (NVENC/QSV/AMF). Users without a usable discrete GPU, or with driver problems, effectively have no software encoding at all.

### 1.2 Supporting capabilities in the first release

For chiyocast_desktop to actually remove `ac-ffmpeg`, the first release also needs:

- H.264 decoding (WebRTC/SRT subscriptions, imported videos)
- MP4 / fMP4 / FLV muxing, MP4/MOV demuxing
- Pixel format conversion and scaling (yuv420p / nv12 / bgra / rgba)
- Audio: Opus encoding and decoding, AAC encoding and decoding (see the trade-offs in §8.2)
- Platform hardware codec backends (VideoToolbox, Media Foundation, WebCodecs)

### 1.3 Supported platforms

| Platform | First release | Main SIMD |
|---|---|---|
| Windows x86_64 | ✅ | AVX2 (SSE4.1 fallback) |
| macOS aarch64 (Apple Silicon) | ✅ | NEON |
| wasm32 | ✅ | simd128 |
| macOS x86_64 / Linux / Android / iOS | Later | — |

### 1.4 Non-goals

The following are explicitly out of scope for the first release; they are written down here to prevent scope creep:

- Do not replicate FFmpeg's API and design (no `AVCodecContext`-style god structs, no string-typed options).
- No filter graph. Users compose components themselves.
- No command-line tool.
- No network protocols (RTMP, SRT, WebRTC, HLS, etc.); they can become independent crates in the future.
- No video encoders other than H.264; no interlaced video, 10-bit, or 4:2:2/4:4:4.
- No MKV/WebM, VP8/VP9/AV1 or similar formats (chiyocast tells the user, or keeps a fallback, when it meets them).

## 2. License and intellectual property constraints

wmedia is released under **Apache-2.0**, therefore:

| Source license | As a dependency | Referencing / porting code |
|---|---|---|
| MIT / Apache-2.0 / BSD | ✅ | ✅ (keep copyright notices) |
| MPL-2.0 (e.g. Symphonia, mp4parse) | ✅ | ⚠️ File-level copyleft; as a rule, borrow the design only |
| LGPL / GPL / AGPL (FFmpeg, x264, GStreamer core, scuffle's executables) | ❌ | ❌ Only as black-box references in tests |

Rules:

1. **Do not read or port x264 / FFmpeg source code** to implement codecs. Implementations are based on the ITU-T H.264 specification, published papers, and the BSD-licensed openh264.
2. x264 and FFmpeg appear only in **benchmarks and tests**, invoked as external executables; never linked or distributed.
3. Check the LICENSE file of every dependency before adding it, and enforce a license allowlist in `deny.toml` (cargo-deny).
4. **H.264 patents**: patent liability for a self-developed software encoder must be assessed specifically before the first public release (some patents have expired, some are still in force). This document is not legal advice.

## 3. Overall architecture

```
                         ┌──────────────────────────┐
                         │          wmedia          │  facade crate, feature composition
                         └────────────┬─────────────┘
   ┌──────────────┬───────────────┬───┴──────────┬──────────────┬─────────────┐
   │ wmedia_format│ wmedia_h264   │ wmedia_scale │ wmedia_audio │ wmedia_hw   │
   │ (sans-IO)    │ _enc / _dec   │              │              │             │
   └──────┬───────┴──────┬────────┴──────┬───────┴──────┬───────┴──────┬──────┘
          │       ┌──────┴──────┐        │              │              │
          │       │ wmedia_h264 │ bitstream I/O, tables, parameter sets │
          │       └──────┬──────┘        │              │              │
          │       ┌──────┴──────┐        │              │              │
          │       │ wmedia_dsp  │◄───────┘  SIMD kernels + runtime dispatch
          │       └──────┬──────┘                                      │
   ┌──────┴──────────────┴─────────────────────────────────────────────┴──┐
   │                            wmedia_core                               │
   │  Packet / Frame<P> / AnyFrame / Rational / Timestamp / pools / errors │
   └──────────────────────────────────────────────────────────────────────┘
```

### 3.1 Crates

| crate | Responsibility | Depends on |
|---|---|---|
| `wmedia_core` | Base types: `Packet`, `Frame<P>`, `AnyFrame`, `Rational`, `Timestamp`, pixel/sample formats, frame pools, `Encoder`/`Decoder` traits, errors | `bytes` |
| `wmedia_dsp` | All SIMD hot kernels and runtime CPU feature dispatch | core |
| `wmedia_h264` | H.264 bitstream reading and writing (bit reader/writer, Exp-Golomb), NAL, SPS/PPS/slice header, Annex B ↔ AVCC, `avcC`, CAVLC/CABAC tables | core |
| `wmedia_h264_enc` | H.264 software encoder | core, dsp, h264 |
| `wmedia_h264_dec` | H.264 software decoder | core, dsp, h264 |
| `wmedia_format` | sans-IO muxing/demuxing: mp4, fmp4, flv (later mpegts, mkv) | core, h264 (parameter sets only) |
| `wmedia_scale` | Pixel format conversion and scaling | core, dsp |
| `wmedia_audio` | Resampling; adapters for Opus and platform AAC | core |
| `wmedia_hw` | Platform hardware backends: VideoToolbox, Media Foundation, WebCodecs | core |
| `wmedia` | Facade crate, re-exports by feature | all (optional) |
| `wmedia_bench` | Benchmark and quality harness against x264 / FFmpeg (not published) | — |

## 4. H.264 software encoder (`wmedia_h264_enc`)

### 4.1 Measurable target

"Matching x264" has to be measurable:

> **Benchmark against `x264 --preset veryfast --tune zerolatency`** (also covering superfast / faster), 8-bit 4:2:0, High profile, 720p and 1080p60.
>
> **Target: at the same encoding speed, BD-rate (PSNR / SSIM / VMAF) no more than 10% worse than x264.**

Measurement requirements:

- A fixed set of test sequences (game footage, webcam portraits, screen/text content — covering the main live streaming scenarios).
- At least 4 bitrate points per sequence, producing fps and BD-rate curves.
- Must be tested on both Windows x86_64 (AVX2) and Apple Silicon (NEON) machines.
- The harness is built in the first week (see §10 P0), so that every PR shows its effect on speed and quality.

### 4.2 Feature scope

| Module | First release | Later (recording / high-quality presets) |
|---|---|---|
| Profile | Baseline / Main / High, 8-bit 4:2:0, progressive | — |
| Entropy coding | CAVLC → CABAC | — |
| Intra prediction | I16x16, I4x4, I8x8 (8x8 transform) | — |
| Inter prediction | P-frames; 16x16 to 8x8 partitions; P_Skip; 1–2 reference frames | B-frames, weighted prediction, mixed refs, 4x4 sub-partitions |
| Motion estimation | dia / hex integer-pel search + quarter-pel refinement; MV predictor candidates | UMH, ESA |
| Mode decision | SATD cost + lightweight RD | Full RDO, trellis quantization, psy-rd |
| Rate control | CBR / ABR + VBV, CRF, CQP | Lookahead, MB-tree, 2-pass |
| Perceptual optimization | Variance AQ | Auto-variance AQ |
| Deblocking filter | ✅ (required for reconstruction) | — |
| Parallelism | Sliced threads (low latency), frame threads (throughput) | Lookahead thread |

### 4.3 First-class features for live streaming

The following must be supported from the start of the API design; they cannot be bolted on later:

- **Changing the bitrate at runtime** (congestion control, WebRTC bandwidth feedback) without rebuilding the encoder.
- **Forcing an IDR** (WebRTC PLI/FIR, stream reconnects).
- **Periodic intra refresh**, to smooth bitrate spikes and reduce latency.
- **Zero-frame-delay output**: in zerolatency mode, a frame's bitstream is available right after `send_frame`.
- An optional **maximum slice size in bytes**, for RTP packetization.

### 4.4 Presets

Typed presets with semantics close to x264's:

```rust
pub enum Preset { UltraFast, SuperFast, VeryFast, Faster, Fast, Medium }
pub enum Tune { None, ZeroLatency, Film, Animation, Screen }
```

The first release only guarantees the quality and speed target for `UltraFast..=Faster` combined with `ZeroLatency`.

## 5. Performance architecture

### 5.1 DSP kernels and runtime dispatch (`wmedia_dsp`)

All hot operations live in `wmedia_dsp`, exposed as a function table whose implementations are chosen at initialization according to CPU features:

```rust
pub struct DspFns {
    pub sad_16x16: fn(&[u8], usize, &[u8], usize) -> u32,
    pub satd_8x8: fn(&[u8], usize, &[u8], usize) -> u32,
    pub fdct_4x4: fn(&mut [i16; 16]),
    // ...
}

impl DspFns {
    pub fn detect() -> &'static DspFns; // is_x86_feature_detected! / aarch64 / wasm at compile time
}
```

Kernels in the first release:

- SAD / SATD (various block sizes), Hadamard
- 4x4 / 8x8 forward and inverse DCT, DC transforms
- Quantization / dequantization
- Luma 6-tap sub-pixel interpolation, chroma bilinear interpolation, pixel averaging
- Deblocking filter (luma/chroma, strong/weak)
- Intra prediction (all directions)
- Variance (for AQ)
- Pixel format conversion (used by `wmedia_scale`)

Every kernel must have:

1. A **scalar reference implementation**, the single source of truth for correctness.
2. `std::arch` intrinsics implementations: AVX2 (x86_64), NEON (aarch64), simd128 (wasm32).
3. A **proptest** asserting that, on random inputs, the SIMD implementation is **bit-exact** with the scalar one.
4. Its own micro-benchmark (criterion).

Start with intrinsics everywhere. Use `asm!` for individual kernels only when profiling proves it necessary. Do not use `portable_simd` (it requires nightly).

### 5.2 Memory layout

- Frame planes carry a 32-pixel border on all sides (so motion compensation needs no branches when going out of bounds), and each row's stride is 64-byte aligned.
- Use a compact per-macroblock cache structure (pixels, MVs, non-zero coefficient counts and prediction modes of the current macroblock and its neighbours), so hot paths avoid touching whole-frame data.
- CABAC is a scalar bottleneck that cannot be vectorized: use a carefully designed state machine and lookup tables, and compensate with slice- and frame-level parallelism.

### 5.3 unsafe policy

- Hot paths may use `get_unchecked`, but it must be paired with a `debug_assert!` bounds check so that debug builds still catch out-of-bounds access.
- `unsafe` is concentrated in `wmedia_dsp` and a few internal codec modules; every `unsafe` block must carry a `// SAFETY:` comment.
- CI runs the scalar paths under Miri, and fuzzes decoders and demuxers with cargo-fuzz.

### 5.4 Threading model

- Encoders and decoders never create global thread pools of their own. A thread pool can be **injected from outside** (for example a shared rayon pool), so that multiple encoders in chiyocast do not each spawn their own threads and fight over the CPU.
- Without an injected pool, an internal default pool is used.
- On wasm, multithreading requires SharedArrayBuffer (the page must set COOP/COEP) and is supported through wasm-bindgen-rayon; a single-threaded fallback path must always exist.

### 5.5 Correctness testing

- **Encoder reconstruction consistency**: the encoder's reconstructed frames must be **byte-identical** to what FFmpeg (and later `wmedia_h264_dec`) produces when decoding the same bitstream.
- **Decoder conformance**: the official JVT / ITU-T H.264 conformance bitstreams.
- **Muxers**: output is validated with `ffprobe` and cross-checked with independent parsers such as `mp4parse`.

## 6. Core API design (`wmedia_core`)

wmedia does not copy FFmpeg's design. Instead it uses Rust's type system and ownership to squeeze out performance in a closed Rust ecosystem.

### 6.1 Packet: zero-copy on `Bytes`

```rust
pub struct Packet {
    pub data: bytes::Bytes,   // zero-copy slicing and sharing
    pub pts: Timestamp,
    pub dts: Timestamp,
    pub duration: Option<i64>,
    pub flags: PacketFlags,   // KEYFRAME / DISCARDABLE / ...
    pub stream_index: u32,
}
```

### 6.2 Frame: a static layer and a dynamic layer

Hot paths use the generic `Frame<P>`, whose pixel format is determined by its type so monomorphization removes runtime branches; boundaries such as registries and configuration use `AnyFrame`:

```rust
pub trait PixelLayout { const PLANES: usize; /* ... */ }
pub struct Yuv420p; pub struct Nv12; pub struct Bgra; pub struct Rgba;

pub struct Frame<P: PixelLayout> {
    storage: FrameStorage,
    width: u32,
    height: u32,
    pts: Timestamp,
    color: ColorInfo,          // color space, range, primaries, transfer
    _p: PhantomData<P>,
}

pub enum AnyFrame {
    Yuv420p(Frame<Yuv420p>),
    Nv12(Frame<Nv12>),
    Bgra(Frame<Bgra>),
    Rgba(Frame<Rgba>),
}
```

### 6.3 Frame storage: CPU and GPU handles

```rust
pub enum FrameStorage {
    Cpu(PooledPlanes),                 // from a frame pool, recycled via Arc
    #[cfg(target_os = "macos")]   CvPixelBuffer(/* ... */),
    #[cfg(target_os = "windows")] D3d11Texture(/* ... */),
    #[cfg(target_arch = "wasm32")] WebVideoFrame(/* ... */),
}
```

The first release implements CPU planes; GPU handles are only passed through (to `wmedia_hw`'s hardware backends, zero-copy). chiyocast's GPU YUV conversion path depends on this.

### 6.4 Frame pools

Video frames are allocated from a `FramePool` and return to it through an `Arc` when dropped. Steady-state operation allocates nothing per frame.

### 6.5 Time

```rust
pub struct Rational { pub num: i32, pub den: i32 }
pub struct Timestamp { pub value: i64, pub time_base: Rational } // same semantics as FFmpeg, easing migration
```

### 6.6 Codec traits: a synchronous send / receive model

```rust
pub trait Encoder {
    type Input;
    fn send_frame(&mut self, frame: Option<Self::Input>) -> Result<(), Error>; // None means flush
    fn receive_packet(&mut self) -> Result<Packet, Error>;                    // Error::Again means no output yet
}

pub trait Decoder {
    type Output;
    fn send_packet(&mut self, packet: Option<&Packet>) -> Result<(), Error>;
    fn receive_frame(&mut self) -> Result<Self::Output, Error>;
}
```

- Same semantics as FFmpeg (lowering chiyocast's migration cost), but no dependency on any async runtime.
- Callback-based backends (WebCodecs) queue their output internally and still expose the same trait.
- Hot paths use concrete types (static dispatch); `Box<dyn Encoder<Input = AnyFrame>>` is used only at registry and configuration boundaries.

### 6.7 Typed configuration

No string-typed options. Configuration is built from builders and enums, and invalid combinations are rejected by `build()`:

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

enc.set_bitrate(4_500_000)?;  // runtime adjustment
enc.request_keyframe();
```

Options specific to a hardware backend are provided through that backend's typed extension struct, not through `set_option("rc", "vbr")`.

### 6.8 Capability queries

```rust
wmedia::available_encoders(Codec::H264, &Constraints { width: 1920, height: 1080, fps: 60, .. })
    -> Vec<EncoderInfo>  // software / VideoToolbox / MF (NVENC/QSV/AMF) / WebCodecs
```

This replaces the hardware encoder probing that chiyocast currently maintains itself.

### 6.9 Errors and logging

- Each crate has its own error type (`thiserror`); library code does not panic.
- Logging goes through the `tracing` facade, without imposing an implementation.

## 7. Container layer (`wmedia_format`)

### 7.1 sans-IO design

Muxers and demuxers never read or write files or sockets:

- **demuxer**: bytes in → packets / events out (new stream, a request to seek to an offset, etc.).
- **muxer**: packets in → byte chunks out (plus positions that need rewriting, such as mp4's `moov`).

The same code thus works for local files, SRT/RTMP network streams and `fetch` in wasm, and fits both synchronous and async code without binding to a runtime. Convenience adapters for `std::io::Read/Write/Seek` are provided.

### 7.2 Formats in the first release

| Format | mux | demux | Purpose |
|---|---|---|---|
| fMP4 | ✅ | ✅ | **Default recording format** |
| MP4 / MOV | ✅ | ✅ | Recording, importing user videos |
| FLV | ✅ | — | RTMP streaming |
| Raw H.264 Annex B | ✅ | ✅ | Debugging, testing |
| MPEG-TS | — | v1.x | SRT input |

### 7.3 Recording defaults to fMP4

Plain MP4 writes `moov` only at the end, so a crash or power loss in live streaming software corrupts the entire recording; with fMP4, at most the last fragment is lost. After recording ends, the file can optionally be remuxed into plain MP4 (faststart).

## 8. Other components

### 8.1 `wmedia_scale`

- First release: conversion between yuv420p / nv12 / bgra / rgba, BT.601 / BT.709, full / limited range; bilinear and bicubic scaling.
- Kernels live in `wmedia_dsp`. `yuvutils-rs` (BSD-3-Clause OR Apache-2.0) and `fast_image_resize` (MIT OR Apache-2.0) may be referenced or depended on.

### 8.2 `wmedia_audio`

- Resampling: reference or depend on `rubato`.
- Opus: bind libopus (BSD-3-Clause) behind a feature; the candidate binding crate is `opus` (MIT OR Apache-2.0).
- AAC: the Rust ecosystem has no usable AAC encoder with a clean license (fdk-aac's license is incompatible). In the first release, AAC encoding goes through platform encoders (macOS AudioToolbox, Windows Media Foundation, WebCodecs AudioEncoder); AAC decoding may depend on Symphonia (MPL-2.0, as a dependency only).

### 8.3 `wmedia_hw`

- macOS: VideoToolbox (H.264 encoding and decoding), AudioToolbox (AAC).
- Windows: Media Foundation (H.264 encoding and decoding; NVENC/QSV/AMF go through MF first, with direct vendor SDK integration later if needed).
- wasm: WebCodecs (`VideoEncoder`/`VideoDecoder`/`AudioEncoder`).
- H.264 patent licensing for platform codecs is the platform vendor's responsibility.
- In browsers, WebCodecs is preferred when available, with the wasm software encoder as a fallback. Expect wasm software encoding to run at roughly 1/2 to 1/3 of native speed (simd128 is only 128 bits wide).

## 9. Reference projects

| Project | License (SPDX) | Latest version / last updated | What to reference |
|---|---|---|---|
| rav1e | BSD-2-Clause | 0.8.1 / 2025-06 | **Encoder engineering practice**: DSP dispatch, tile parallelism, organization of rate control and lookahead, consistency tests against C/asm |
| v_frame (now under the rust-av organization) | BSD-2-Clause | 0.7.0 / 2026-06 | Frame plane structure (borders, alignment) |
| rav1d | BSD-2-Clause | 1.1.0 / 2025-05 | Decoder SIMD dispatch, frame-level multithreading, lessons from catching up with the C version's performance |
| openh264 (cisco/openh264) | BSD-2-Clause | — | H.264 algorithm details (the only complete implementation we may legally reference) |
| less-avc | MIT OR Apache-2.0 | 0.1.6 / 2026-12 | Introductory reference for writing H.264 bitstreams in pure Rust |
| h264-reader | MIT OR Apache-2.0 | 0.10.0 / 2026-12 | API design of a push-based NAL / SPS / PPS parser |
| scuffle (`scuffle-h264`/`-flv`/`-mp4`/`-amf0`/`-rtmp`) | Libraries: MIT OR Apache-2.0; **executables in the repo: AGPL-3.0** | 0.1–0.2 / 2025-05~06 | Zero-copy mux/demux on `bytes`, live streaming scenarios. Only reference or depend on the library crates; stay away from the executables' code |
| mp4parse (Mozilla) | MPL-2.0 | 0.17.0 / 2023-05 | Robustness and fuzzing experience in MP4 parsing (design only). No longer actively updated |
| Symphonia | MPL-2.0 | 0.6.1 / 2026-08 | Trait design of `FormatReader`/`Decoder`; audio decoding (including AAC) may be a dependency |
| rust-av (`av-data`/`av-format`/`av-codec`) | MIT | 2024-11 | Data type design of an early Rust-native media framework (lessons both ways). No longer actively updated |
| GStreamer core | LGPL-2.1-or-later | — | **Design only**: caps negotiation, buffer pools, GPU memory abstraction |
| gst-plugins-rs / gstreamer-rs bindings | MPL-2.0 OR Apache-2.0 OR MIT (choice of one) | 0.25.4 / 2026-09 | How plugins are written on the Rust side; usable under Apache-2.0 |
| cros-codecs | BSD-3-Clause | 0.0.6 / 2025-06 | Layered design of hardware codec backends, H.264 parser |
| yuvutils-rs | BSD-3-Clause OR Apache-2.0 | 0.8.3 / 2025-04 | SIMD YUV ↔ RGB conversion |
| fast_image_resize | MIT OR Apache-2.0 | 6.2.0 / 2026-11 | SIMD scaling |
| rubato | MIT OR Apache-2.0 | 5.1.1 / 2026-12 | Audio resampling |
| libopus (xiph/opus) | BSD-3-Clause | — | Opus encoding and decoding (as a dependency through a binding) |
| `opus` crate (libopus binding) | MIT OR Apache-2.0 | 0.4.0 / 2026-08 | Candidate binding (the other candidate, `audiopus`, is ISC but has not been updated since 2021) |
| `openh264` crate (openh264 binding) | BSD-2-Clause | 0.9.10 / 2026-11 | What chiyocast's current software encoding uses; a benchmark baseline |
| bytes | MIT | 1.12.2 / 2026-11 | Data carrier for `Packet` |

**Projects for comparison only — never depended on, and their source code is never referenced:**

| Project | License |
|---|---|
| x264 | GPL-2.0-or-later |
| FFmpeg | LGPL-2.1-or-later (GPL-2.0-or-later with `--enable-gpl`) |
| fdk-aac | Fraunhofer FDK's own license (GPL-incompatible, with patent clauses); cannot be a dependency |

Licenses were checked on 2026-12-15 against the crates.io API (each crate's `license` field) and each repository's LICENSE file. Re-check with `cargo-deny` when adding a dependency, since a new version can change its license.

Reference priorities: rav1e for the encoder core; scuffle + h264-reader for the container layer; Symphonia for trait design.

## 10. Milestones

| Phase | Scope | Done when |
|---|---|---|
| **P0** | `wmedia_core`, `wmedia_h264` bitstream writing, `wmedia_bench` harness; an intra-only CAVLC encoder | FFmpeg decodes the output correctly; reconstruction is byte-identical; the harness reports fps and BD-rate |
| **P1** | P-frames, motion estimation, deblocking, CBR/VBV/CRF, all scalar; fMP4/MP4/FLV muxing in `wmedia_format` | Bitstreams are correct; recording and streaming work (slowly) |
| **P2** | `wmedia_dsp` SIMD (AVX2 / NEON / simd128), sliced + frame threads, CABAC, variance AQ | **Reaches the target in §4.1** (expected to be the longest phase) |
| **P3** | Integrated into chiyocast_desktop as a software encoding option (alongside hardware encoding); start `wmedia_h264_dec`, MP4 demuxing, `wmedia_scale` | chiyocast's software encoding is usable for 1080p60 live streaming |
| **P4** | `wmedia_hw`, `wmedia_audio`; decoder performance catches up | chiyocast_desktop removes `ac-ffmpeg` |
| **P5** | B-frames, lookahead, MB-tree, trellis, psy-rd; MPEG-TS demuxing | Matches x264 `medium`, for recording |

## 11. Migration strategy for chiyocast_desktop

chiyocast_desktop currently uses `ac_ffmpeg` types (`VideoFrame`, `Packet`, `VideoEncoder`, `Demuxer`, `Muxer`, etc.) directly in about 20 files.

1. **First add a thin abstraction layer inside chiyocast** that confines `ac_ffmpeg` types to a few modules.
2. Since chiyocast can be changed freely, that abstraction adopts wmedia's style directly (`Bytes` packets, typed frames, sans-IO containers) instead of imitating FFmpeg.
3. Switch module by module, in this order: software encoding → recording container (fMP4) → FLV streaming → WebRTC/SRT decoding → imported-video decoding → audio.
4. Each step can ship on its own; until P4 is done, FFmpeg remains the fallback for whatever has not been migrated yet.

## 12. Engineering conventions

- Rust edition 2024; the MSRV is set at the first release; stable toolchain.
- Naming: crates, modules and files always use underscores (`wmedia_h264_enc`).
- CI: three targets — Windows x86_64, macOS aarch64, wasm32; clippy, rustfmt, cargo-deny (license allowlist), Miri (scalar paths), cargo-fuzz (decoders/demuxers, run periodically).
- Performance regressions: `wmedia_bench` runs on fixed machines and reports fps and BD-rate changes on PRs.
- Documentation: every public API needs rustdoc; each crate's README states its scope and non-goals.

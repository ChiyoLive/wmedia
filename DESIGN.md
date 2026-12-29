# wmedia Design Document

English | [简体中文](DESIGN.zh.md)

> Design draft v1. P2.8–P2.11 include opt-in RDO, prediction, concurrency and coefficient experiments. All three targets and P2.4.2–P2.4.4 remain open.
> License: Apache-2.0
> Naming convention: crate, module and file names always use underscores `_`, never hyphens `-`.

## 1. Positioning and goals

wmedia is a pure Rust audio and video processing ecosystem. Its goal is to provide FFmpeg-class capabilities entirely within the Rust ecosystem: encoding and decoding, muxing and demuxing, pixel and audio processing, and platform hardware acceleration.

wmedia is independent. The [README](README.md) defines release scope. Native and browser applications can validate the library through its public APIs.

**Ecosystem acceptance criterion.** A third party can implement a codec in an independent crate with `wmedia_core` as its only wmedia dependency and connect it through public APIs to components that support the format. New container mappings can ship independently. The library has no dependency on the host application's project model, clocks, networking or renderer.

### 1.1 Core deliverable of the first release

**A pure Rust H.264 software encoder targeting x264 and OpenH264 speed and compression efficiency by mode and profile.**

The software path covers missing hardware, driver initialization failure and use cases requiring repeatable encoding. Exercise backends with common inputs and acceptance criteria.

### 1.2 Supporting capabilities in the first release

Use an end-to-end media workflow to test how the components compose.

- H.264 decoding (WebRTC/SRT subscriptions, imported videos)
- Importing WebM with VP8 or VP9, including transparency, and HEVC and AV1 through hardware decoding
- MP4, fMP4, FLV and MPEG-TS muxing plus MP4, fMP4, MOV, MKV, WebM, MPEG-TS and FLV demuxing
- Pixel format conversion and scaling (yuv420p / nv12 / bgra / rgba)
- Audio resampling, Opus encoding and decoding, a pure Rust AAC-LC encoder and AAC decoder (§8.2)
- Platform hardware codec backends (NVENC, D3D12, D3D11, Media Foundation, VideoToolbox, WebCodecs)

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
- No supported command-line product. The unpublished [test CLI](crates/wmedia_cli/README.md) reads local files through the public demux and decoder APIs first. External decoding is optional.
- No network protocols (RTMP, SRT, WebRTC, HLS, etc.); they can become independent crates in the future.
- No video encoders other than H.264; no interlaced video, 10-bit, or 4:2:2/4:4:4.
- No software decoding of HEVC or AV1. A computer without a hardware decoder for them gets a clear error. The first release imports MP4, MOV, MKV and WebM video, plus MP3, WAV, FLAC and OGG audio.

## 2. License and intellectual property constraints

wmedia is released under **Apache-2.0**, therefore:

| Source license | As a dependency | Referencing / porting code |
|---|---|---|
| MIT / Apache-2.0 / BSD | ✅ | ✅ (keep copyright notices) |
| Unicode-3.0 | ✅ | ✅ (retain the copyright and permission notice with copies or in accompanying documentation) |
| MPL-2.0 (e.g. Symphonia, mp4parse) | ✅ | ⚠️ File-level copyleft; as a rule, borrow the design only |
| LGPL / GPL / AGPL (FFmpeg, x264, GStreamer core, scuffle's executables) | ❌ | ❌ Only as black-box references in tests |

Rules:

1. **Do not read or port x264 / FFmpeg source code** to implement codecs. Implementations are based on the ITU-T H.264 specification, published papers, and permissively licensed projects from §9 such as openh264. Follow their algorithms and tables where useful, but design the API, errors, memory, threading and SIMD for Rust. Name the source file and version next to adapted code and ship the original notice in a `LICENSE-<project>` file of the crate.
2. x264 and FFmpeg appear only in **benchmarks and tests**, invoked as external executables; never linked or distributed.
3. Check the LICENSE file of every dependency before adding it, and enforce a license allowlist in `deny.toml` (cargo-deny). Use the same allowlist in `deny-dev.toml` to audit the graph including tests and benchmarks.
4. **Codec patents**: a copyright license does not grant patents. Patent liability for self-developed H.264, AAC (including HE-AAC decoding) and later HEVC codecs must be assessed specifically before the first public release (some patents have expired, some are still in force). This document is not legal advice.

## 3. Overall architecture

The Rust 2024 Cargo workspace exposes `wmedia_core` by default through the `wmedia` facade. Everything else is enabled by [feature](#features), for example `h264_enc` or `mp4_demux`. Default software implementations stay pure Rust. Platform APIs and native third-party libraries require separate opt-ins. No path links or bundles FFmpeg or x264.

Core contracts, CPU pools, time conversion, H.264 encoding with portable, NEON and AVX2 kernels, [muxing and demuxing](crates/wmedia_format/README.md) and the [benchmark harness](crates/wmedia_bench/README.md) are implemented. The P0 intra-only constructor remains available. P1 live encoding uses Constrained Baseline, one CAVLC slice, one short-term reference, 16×16 full-pel search, P_Skip and in-loop deblocking. Rate control includes fixed QP, an initial spatial-activity CRF heuristic and CBR/VBV refilled at the nominal frame interval. Retry over-budget pictures at higher QP and return the input if they still cannot fit. No HRD signalling or wall-clock rate guarantee is provided.

P2.2 exposes the profile and `Tools` in `H264Config`. `H264Config::basic` keeps the integer-motion CAVLC control. Main and High use CABAC. Subpixel search, mode decisions and spatial AQ are independently selectable. The [single-threaded scalar measurements](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets) track bitrate, quality and compute cost. The [Apple Silicon comparison](crates/wmedia_bench/research/video/enc/mac/kernels.md) uses High with CABAC, adaptive 4×4 and 8×8 luma transforms and independent row slices. Each frame commits only after all slices fit the VBV budget. There is no inter-frame queue. Frame parallelism and real-time acceptance remain open.

Arrows point from consumers to dependencies. The diagram expands optional facade components. The application supplies third-party adapters.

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

### 3.1 Crates

| crate | Responsibility | Depends on |
|---|---|---|
| `wmedia_core` | Open `Codec` contract, stream descriptions, packets, frames and pools, time and codec sessions | `bytes` |
| `wmedia_dsp` | All SIMD hot kernels and runtime CPU feature dispatch | core |
| `wmedia_h264` | H.264 bitstream reading and writing (bit reader/writer, Exp-Golomb), NAL, one structure each for SPS, PPS and slice header that encoders and decoders share, Annex B ↔ AVCC, `avcC`, CAVLC/CABAC tables, reference pictures and output order, and the whole decoding process around the part that software and hardware decoders do differently | core |
| `wmedia_h264_enc` | H.264 software encoder | core, dsp, h264 |
| `wmedia_h264_dec` | H.264 software decoder for progressive 8-bit 4:2:0 | core, dsp, h264 |
| `wmedia_h265` | H.265 bitstream reading: parameter sets, the part of slice headers that names references, `hvcC`, reference pictures and output order, and the decoding process without the part that decodes pictures | core, h264 |
| `wmedia_vp9` | VP9 bitstream reading: superframes, uncompressed headers and what they inherit, reference pictures, and the decoding process without the part that decodes pictures | core, h264 |
| `wmedia_av1` | AV1 bitstream reading: OBUs, `av1C`, sequence and picture headers, tiles, film grain parameters, reference pictures, and the decoding process without the part that decodes pictures | core, h264 |
| `wmedia_vpx_dec` | VP8 and VP9 software decoders with 4:2:0 chroma, VP9 also with 10 bits, and transparency from a second stream | core, dsp, vp9 |
| `wmedia_aac` | AAC stream description: AudioSpecificConfig, profiles, channel layouts, `esds` bytes and the codec type shared by encoders, decoders and containers | core |
| `wmedia_format` | sans-IO containers and per-reader mappings. See [supported inputs and outputs](#72-formats-in-the-first-release) | core, aac, av1, h264, h265, vp9, opus and vorbis headers |
| `wmedia_scale` | Pixel format conversion and scaling | core, dsp |
| `wmedia_vorbis` | Vorbis I modes, packet timing and optional mono and stereo synthesis | core, dsp |
| `wmedia_audio_file` | Selected file track decoding and sample trimming | core, dsp, format, audio, aac, opus, vorbis |
| `wmedia_audio` | AAC-LC encoder and decoder, optional HE-AAC decoder, stereo downmix; later resampling | core, aac, dsp |
| `wmedia_opus` | Opus stream descriptions, packet framing and optional SILK, Hybrid and CELT sessions | core, dsp (with a codec) |
| `wmedia_hw` | Platform hardware backends: Direct3D devices and textures, NVENC, D3D12 and D3D11 decoding, Media Foundation, VideoToolbox, WebCodecs | core, h264, h265, vp9, av1, aac |
| `wmedia` | Feature-gated facade | core, other components optional |
| `wmedia_bench` | Private benchmark, quality and conformance harness against OpenH264, x264, FFmpeg, libopus and libvpx | core, h264, h264_enc, h264_dec, h265, vp9, vpx_dec, av1, hw, aac, audio, audio_file, opus, format, scale |

#### Features

An application decides which codecs its binary contains, for example because of patents. The [complete table](crates/wmedia/README.md#features) lists all features. They follow these rules:

- By default nothing but `wmedia_core` is compiled. Every codec and every container has to be enabled explicitly.
- Each codec has a feature for each direction and implementation: `h264_enc` and `h264_dec` in software, `h264_nvenc` and `h264_dxva` on the GPU, `h264_mf_enc` and `h264_mf_dec` with the codecs of the operating system. Containers have `<name>_demux` and `<name>_mux`. Names use underscores and are the same in the facade and in the crate that has the code.
- A feature enables the shared module that it needs, such as `hw` or `audio_file`. It never enables another codec or container.
- `he_aac_dec` extends `aac_dec`. It has no effect alone and does not enable `aac_dec`.
- Shared modules contain interfaces, stream descriptions and headers. If one of them needs code of a codec, that code goes behind a feature of its crate.
- What is missing is an error at run time that names the feature. Nothing falls back to another codec.
- Tools inside of a codec are settings and not features, for example CABAC, B pictures or parametric stereo.

The [feature test](crates/wmedia/tests/features.rs) knows the code of every codec and container and checks what each feature alone compiles. A new feature has to be added to it. CI also builds each feature alone.

For Opus encoding and decoding and software VP8 and VP9 decoding, the [speed target](crates/wmedia_bench/README.md#dual-speed-comparisons) applies to two controls on the same machine. Each input and setting must reach at least 90% of both the native library's median throughput and FFmpeg's. A missing control leaves the point incomplete. The harness builds pinned native libraries in a private cache and invokes separate programs. Product crates have no dependency on these controls.

The [downstream test crate](tests/external_codec) depends only on core. The [interoperability test](crates/wmedia_format/tests/interop.rs) uses the same external mapping to write and read MP4 and fMP4 samples and checks retries, configuration changes and shared snapshots. The [recording test](crates/wmedia_format/tests/recording.rs) uses real H.264 and prepared AAC-LC for late joins, cancellation, audio offsets, configuration rejection and independent stopping (§11.2). It also checks playback of complete fragments after truncation.

### 3.2 Existing Rust libraries come first

Do not reinvent the wheel. Depend on an existing library instead of writing our own if it meets all of these conditions:

- **Pure Rust.** It links to no C library.
- **License.** Its license and origin meet §2.
- **Correctness.** It passes our checks for the format.
- **Speed.** It reaches at least 90% of the speed of the industry standard, for example libopus for Opus, measured with `wmedia_bench`.
- **Platforms.** Its hot code has SIMD for x86-64, for AArch64, above all the M series of Apple, and for wasm32. SIMD on one platform with only scalar code on another is not enough.
- **Maintenance.** The maintainers accept fixes from outside, and soon. Check how long such pull requests take to be merged, whether issues and pull requests came in recently and were answered, and the number of stars.
- **Design.** It fits the design of wmedia, above all the memory layout (§5.2), the threading model (§5.4) and the sessions (§6). A bridge should not have to work against the library.

If one condition fails, the library is only a reference within the limits of §2, and we write our own. Check the conditions that need no measurement first. For container input we maintain [selected Rust code under MIT](crates/wmedia_format/README.md#source-and-notices) in this repository. This lets us control range requests, streaming state, memory limits and configuration lifetimes. These readers follow wmedia's release cycle. Review any further ports against §2.

A bridge connects the library to the interfaces of `wmedia_core`, so that it works like a component of our own:

- The bridge is a wmedia crate. It implements the sessions of core and takes and returns only types of core.
- No type of the library is public. We can replace the library or write our own later without changing applications.
- The library's own threading stays unused. The threading model of §5.4 applies.
- The bridge works around known problems of the library and lists them in its README.
- A codec library is pinned to the version we measured. Repeat the correctness checks and speed measurements of the benchmark before an upgrade.

[Opus](crates/wmedia_opus/README.md) shows why the platforms count. We first depended on rusty-opus, which was fast enough on x86-64 but did not support ARM and the web well enough. Now wmedia maintains the implementation in-tree. This also lets us fix channel transitions, tune speech rate control and test loss recovery together with the session contract on our own schedule. The same correctness, performance and licensing requirements apply.

## 4. H.264 software encoder (`wmedia_h264_enc`)

### 4.1 Measurable target

**Live is the design priority.** Preserve quality at lower bitrates within CPU, memory and latency budgets. Interactive calling does not dictate streaming latency. Three modes share one engine. Each combination of mode and profile has one fixed reference.

| Mode | Reference | Frame policy | Max GOP |
|---|---|---|---|
| ZeroLatency (`Profile::Baseline`) | OpenH264 2.7.0, real-time camera, medium complexity, Constrained Baseline, bitrate control | Immediate output, no lookahead or reordering (WebRTC fallback) | 2 s |
| ZeroLatency (`Profile::High`, default) | x264 veryfast, `--tune zerolatency`, High, 1 s VBV | wmedia emits Constrained High (`640cXX`, VUI `max_num_reorder_frames = 0`) immediately, without lookahead or reordering | 2 s |
| Live (`Profile::High`, default) | x264 veryfast, High, VBV constrained | Match the 10-frame lookahead. Packet delay in frames must stay within the matching x264 veryfast run, including reordering | 2 s |
| Recording (`Profile::High`, default) | x264 medium, High, CRF | Match the 40-frame lookahead. Report longer windows separately as experiments | 4 s |

Compute the maximum IDR spacing from the exact input rate and round down to a whole frame. At 60 fps the streaming modes allow 120 frames and Recording allows 240. Scene changes can trigger earlier IDRs.

The [protocol](crates/wmedia_bench/research/video/enc/protocols/tracks_protocol.md) covers 8-bit 4:2:0 at 720p60 and 1080p60. Compare on the same machine with all available CPUs. Leave x264 threading on auto. OpenH264 uses automatic threading with four fixed slices. At every operating point, median throughput must reach at least 90% of the reference in each run. Report absolute fps separately. Require PSNR, SSIM in dB and VMAF BD-rate each at most +10% per clip using measured rates. Also report CPU time per input second, peak memory, energy where available and observed queue depth.

Use the [locked public corpus](crates/wmedia_bench/datasets/README.md) to check whether improvements generalize. Keep related content in one split. Tune on development inputs and track regressions on the fixed clips. A missing point fails its curve, including when the encoder exhausts its VBV budget. A faster result on one input cannot offset a miss on another.

Every input and resolution must pass. If the control repeats or reverses, or the quality ranges are disjoint, follow the [extension and pointwise rules](crates/wmedia_bench/research/video/enc/protocols/tracks_protocol.md#quality-decisions). Retain all original points. When BD-rate remains undefined, each control point needs one measured wmedia point with all three metrics at least as high and at most 110% of the actual bitrate. Report pointwise passes separately. Measured losses above the limit, candidate defects and unresolved cases cannot pass.

On Apple M1 with the `mac-dev4` preset, quality passes on 37 of 39 Live and 36 of 39 Recording clips. Motorcycle and Zero AD still miss the speed target at some points. Against OpenH264, ZeroLatency with `mac-dev3` passed both speed and quality on 31 of 35 clips and on all seven continuous windows with four workers and four slices. See the [Mac results](crates/wmedia_bench/research/video/enc/mac/acceptance.md).

On Windows, the last Recording version measured on all 22 clips needs a median of 7.4% less bitrate than x264 medium at equal PSNR, 4.7% less at equal SSIM and 8.7% less at equal VMAF, and runs at least 10% faster on all 22 clips. That version used an earlier policy. Every platform now defaults to `mac-dev4`, so far checked on four Windows clips. Live passed quality on all four and Recording on three. ZeroLatency passed all four against OpenH264 2.6.0 under the earlier comparison. Desktop content misses it on SSIM. See the [Recording](crates/wmedia_bench/research/video/enc/windows/recording.md#在-windows-上打开-mac-dev4) and [Live and ZeroLatency](crates/wmedia_bench/research/video/enc/windows/live_and_zero_latency.md#在-windows-上打开-mac-dev4) results.

The [research notes](crates/wmedia_bench/research/README.md) explain which ideas were tried, what they achieved and which were rejected.

Internal H.264 work follows two lines. Product work happens on short-lived branches that are squash-merged into `main`. `research/gte-h264` can redesign the encoder to study shared information and tensor geometry directly from source video. Port individual improvements after independent measurements confirm their benefit. See the [branch plan and transfer process](crates/wmedia_h264_enc/RESEARCH.md#branch-plan). The product acceptance criteria in this section remain unchanged.

Measurement requirements:

- A fixed set of test sequences (game footage, webcam portraits, screen/text content — covering the main live streaming scenarios).
- At least 4 bitrate points per sequence, producing fps and BD-rate curves.
- Must be tested on both Windows x86_64 (AVX2) and Apple Silicon (NEON) machines.
- The harness is built in the first week (see §10 P0), so that every PR shows its effect on speed and quality.

Pin the reference binary, command, input hashes, GOP, VBV, thread budget, timing window and repetitions. In P2, publish the speed tolerance, candidate selection, aggregation and pass rules for all three metrics, quality interval and interpolation method before comparisons. Extend disjoint quality ranges before applying §4.1. Report p95/p99 submission latency, deadline misses, in-flight frames, forced IDR spikes, bitrate convergence and concurrent load on a shared pool separately.

The [P0 measurements](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets) compare two intra-only modes and report observed throughput and quality curves without speed matching. [P1 measurements](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets) enable inter prediction and filtering. Matched-speed tests on real footage are still needed.

### 4.2 Feature scope

| Module | First release | Later (recording / high-quality presets) |
|---|---|---|
| Profile | Baseline / Main / High, 8-bit 4:2:0, progressive | — |
| Entropy coding | CAVLC → CABAC | — |
| Intra prediction | I16x16, I4x4, I8x8 (8x8 transform) | — |
| Inter prediction | P- and B-frames, 16x16 to 8x8 partitions; P_Skip; 1–2 reference frames | weighted prediction, mixed refs, 4x4 sub-partitions |
| Motion estimation | dia / hex integer-pel search + quarter-pel refinement; MV predictor candidates | UMH, ESA |
| Mode decision | SATD screening, selective RDO and CABAC cost estimation | Deeper RDO, trellis quantization, psy-rd |
| Rate control | CBR / ABR + VBV, CRF, CQP, lookahead, temporal allocation | 2-pass |
| Perceptual optimization | Variance AQ | Auto-variance AQ |
| Deblocking filter | ✅ (required for reconstruction) | — |
| Parallelism | Sliced threads (low latency), frame threads (throughput) | Lookahead thread |

### 4.3 First-class features for live streaming

The following must be supported from the start of the API design; they cannot be bolted on later:

- **Changing the bitrate at runtime** (available uplink bandwidth) without rebuilding the encoder.
- **Forcing an IDR** (stream reconnects, recording boundaries).
- **Periodic intra refresh**, to smooth bitrate spikes and reduce latency.
- **Software zero-frame-delay output**: in `ZeroLatency` mode, `receive` can return the frame immediately after `send` succeeds.
- An optional **maximum slice size in bytes**, for RTP packetization.

### 4.4 Presets

Proposed API separating latency from search effort.

```rust
pub enum EncodingMode { ZeroLatency, Live, Recording }
pub enum Preset { Fast, Balanced, Quality }
```

Presets must respect mode latency guarantees. Buffered modes declare queue bounds, lookahead and reorder depth and distinguish PTS from DTS. Receive may need more input. Drain every tail frame after finish. Bind IDR and bitrate changes to the next accepted input even under backpressure. Queued inputs retain their controls.

[P2.6 implementation and validation](crates/wmedia_bench/research/video/enc/mac/acceptance.md#history) cover `EncodingMode`, the `mode` of `H264Config`. Live and Recording hold at most 11 and 41 inputs respectively. `H264Config::basic` codes display-order IDR/P. High can use [adaptive B pictures](crates/wmedia_h264_enc/README.md#adaptive-b-pictures) with `b_frames`. This uses two short-term references, explicit display order and at most one reordered picture. Skip pairing across cuts, flashes, control boundaries and periods of tight buffer credit. A non-reference P picture preserves the pre-flash anchor. `H264Config::preset` returns the recommended settings of a mode.

The [M1 B-picture comparison](crates/wmedia_bench/research/video/enc/common/b_pictures.md#one-disposable-b-picture) keeps the original x264 references and reports the optional path separately. Each 16×16 block compares list 0, list 1 and their average. Motion cost includes the vector differences and the prediction direction, with a preference for spatial direct motion when errors are close. Each slice allocates a third picture when it first needs to preserve an older anchor. Subsequent groups reuse that storage. On 1080p game recording the SSIM gap narrowed while VMAF regressed, so IDR/P remains the default.

[High P-picture search](crates/wmedia_bench/research/video/enc/common/motion_search.md#neighbours-and-the-previous-vector-field) uses neighbouring motion from the current picture and the previous reference to initialize the search. A partition can reuse a candidate that lost on the whole block. This preserves the syntax predictor and queue bounds. Keep the B comparison separate from the default acceptance results.

[P2.7 temporal allocation](crates/wmedia_bench/research/video/enc/common/rate_allocation.md#three-thresholds) is opt-in via `Tools::temporal_aq` in Live or Recording with spatial AQ and ABR, CBR or CRF. A quarter-resolution luma search estimates how much independent coding cost is saved by prediction. The encoder propagates that saving backwards along motion paths, accounts for detail already supplied by the preceding picture and combines the resulting QP reduction with spatial AQ. It preserves differences in mean importance between pictures. A batch covers the first quarter of the available future span, rounded up. Cuts, IDRs and rate changes bound propagation. The queue depth stays fixed. The first model uses adjacent display pictures, including when B pictures are enabled. Only references receive temporal offsets. This estimate still applies beyond the scheduled group.

[P2.8 layered RDO](crates/wmedia_bench/research/video/enc/common/mode_decision.md#reconstruct-the-best-candidates) is opt-in via `Tools::rdo` on High sessions with mode decision and Live or Recording buffering. SAD and SATD shortlist predictors and partitions. Close candidates compete on visible reconstructed YUV squared error and fractional CABAC cost. Trials read committed neighbours and overwrite only the current macroblock, rolling back the bitstream and entropy state on rejection. Recording also compares transform sizes for expensive whole-block inter predictions.

In P2.9, `Tools::directional_intra` adds six directions each for Intra4×4 and Intra8×8. RDO considers Intra16×16 on smooth regions. The [P-picture experiments](crates/wmedia_bench/research/video/enc/common/mode_decision.md#reconstruct-the-best-candidates) extend the residual correlation test to simple and partitioned predictions under RDO. With AQ enabled, P blocks retain the last signalled QP for one-step changes. When RDO and B pictures are enabled, coded B macroblocks can use spatial Direct if inferred motion matches. IDR/P remains the default. `b_frames` allows zero to three consecutive disposable B pictures. Each group encodes one future anchor early and then emits the B pictures in display order.

[Two-reference and cross-picture decisions](crates/wmedia_bench/research/video/enc/common/b_pictures.md#references) use the two short-term slots already advertised for reordered streams. In reordered Recording RDO, a whole-block prediction from the older anchor can challenge the recent prediction on reconstructed distortion and CABAC cost including reference signalling. Both anchors survive the last B picture. Each slice lazily allocates a fourth picture when both references and the last successful output need protection. IDR resets reference eligibility. Retries do not rotate references. Input limits remain 11 and 41, with an initial DTS lead of one nominal frame.

In reordered RDO a preview difference above 8 from an IDR to its first successor marks a moving GOP, subject to scene, IDR and rate boundaries. Live ABR lowers that IDR's QP by three and permits small-motion pairing with at least half the buffer credit and controller QP at most 40. In a quiet GOP, a non-flash P picture with preview distance at most one can use static band detection in multi-slice Live. Each skip still checks all three planes. Recording CRF lowers a moving IDR's QP by five and alternates the quality of paired P anchors. With temporal AQ and a B limit above one, Recording CRF uses dynamic programming to compare group costs over at most 12 frames.

[Decision policies and measurements](crates/wmedia_bench/research/video/enc/common/rate_allocation.md) separate P reference depth from B reordering. High sessions can select `Auto`, `One` or `Two` with `p_references`. By default only reordered Recording RDO searches both references. `Two` can advertise two short-term slots even with display-order output and no B pictures. Obtain the stream snapshot after configuring capacity and reordering. Changing search costs, RDO or timing budgets preserves that snapshot.

The decoded picture buffer (DPB) identifies two anchors by display position within a GOP. Slices own the pixels. Only a complete picture accepted by VBV can advance the slots. Lookahead, encoding and temporal AQ share the scheduled B group. Optional `b_dependency_strength` adds protection to the future P anchor based on B matches against the reconstructed past and the future source. The default is zero. By default B pictures remain disposable.

Group empirical weights in the H.264-specific `SearchTuning` and preserve measured defaults. The encoder enforces syntax, memory and timestamp constraints. Replace the policy atomically before input or after reset. Prioritize game motion for Live experiments and check camera and desktop independently. Optional `SearchTuning::live_game()` slightly increases zero-motion cost. On native platforms `search_budget` uses elapsed receive time per emitted picture to adjust subsequent search depth while preserving match and partition thresholds. This is off by default. Enabling it makes output sensitive to machine load.

The [B-picture offset trials](crates/wmedia_bench/research/video/enc/common/rate_allocation.md) found no consistent benefit from alternating offsets by P anchor parity. Use `qp.disposable_b` for all disposable B pictures and `qp.outer_b_delta` for the two outer positions in a three-B group. The reference midpoint retains its own offset. ZeroLatency keeps fixed slice boundaries because the [adaptive split](crates/wmedia_bench/research/video/enc/mac/threads.md#from-measured-time) did not repeat its throughput gains.

[Partition, hierarchy and concurrency trials](crates/wmedia_bench/research/video/enc/common/b_pictures.md#partitions) retain all three acceptance targets. B defaults to 16×16. Setting `b_prediction.partition_cost` adds 16×8, 8×16 and 8×8. Each partition reuses the two whole-block motion winners and selects forward, backward or averaged prediction. P already supports 16×16 through 8×8. With `motion.subpartition_cost`, High RDO can challenge the coarse choice with 8×4, 4×8 and 4×4 partitions. RDO compares reconstructed YUV distortion and CABAC cost for the whole macroblock. Both options default to off.

[Long vertical motion](crates/wmedia_bench/research/video/enc/common/motion_search.md#long-vertical-scrolls) is opt-in for High via `motion.scroll`. Buffered sessions detect common vertical translations between adjacent inputs before reserving extra reference rows. Live can also recognize a still window. The P search validates strip hints against reconstructed pixels and caps local effort only in quiet bands or when neighbouring strips agree. The reference extends into at most one neighbouring slice on each side. Lookahead depth, ownership and packet timing stay unchanged.

An optional [P-picture intra probe](crates/wmedia_bench/research/video/enc/common/mode_decision.md#notice-newly-exposed-areas) uses the ratio of frame change to local spatial detail to activate a cheaper intra comparison in High RDO. Above the low-QP guard, it prices the SATD around four local means against the inter winner. Only reconstructed neighbours supply the final prediction. `motion.intra_probe` controls the bit price, edge threshold and activation thresholds. The probe stays off by default.

The opt-in [Live motion policies](crates/wmedia_bench/research/video/enc/common/rate_allocation.md#repeated-pictures) reuse the existing ten-frame lookahead. `motion.intra_probe.cadence_min_change` lets two motion transitions each followed by a near-repeat activate the P-picture probe. Every input still receives its own coding decision. In Live ABR with High RDO, `live_startup` reserves credit for sustained motion by raising the first nominal QP before temporary IDR offsets. Count large changes relative to local detail or followed by immediate reuse. Stop at scene cuts, IDRs and bitrate changes. Later IDRs retain normal feedback. With `repeat_feedback`, the controller can compare a changing P and its near-repeat to a combined goal. Each packet must fit its own VBV credit before its refill. A pair cannot span a cut, IDR, rate change or reordered group. All three options default to off and preserve the decoder contract and queue bound.

Buffered High sessions may enable `b_pyramid` with `b_frames` at three. Full groups encode P4, reference B2, B1, B3. Short groups remain flat. The SPS advertises four short-term reference slots and two frames of reordering. The encoder allocates one extra midpoint picture on demand. P prediction lists skip intervening B references. Only P anchors advance the alternating P quantizer policy. With temporal AQ and B dependency analysis, propagate both leaves to the midpoint before crediting the future P anchor for its descendants. More distant groups still use display-order estimates.

Reordered sessions require strictly increasing rescaled PTS. Flat groups start DTS one nominal period early. Pyramids reserve two initial decode slots even on short tails. Subsequent decode slots use input PTS in order, preserving capture gaps. Packets arrive in decode order. MP4, fMP4 and FLV carry nonnegative presentation offsets, with audio measured from the same decode epoch. A consumer joins on an IDR and discards earlier audio by presentation time.

Native Rayon sessions have two independent opt-in policies on the application pool. `parallel_lookahead` overlaps analysis of the newest input with encoding only when the current decision is independent of that analysis. `parallel_b_frames` can encode two disposable B pictures sharing committed references, using one extra work picture and slice output. Recheck QP and VBV in decode order and encode again when necessary. Timing feedback disables both policies. All tasks join before receive returns. Input limits remain 11 or 41. Overlap across partially filtered reference rows remains open.

The [P2.11 coefficient experiment](crates/wmedia_bench/research/video/enc/common/mode_decision.md#coefficient-rounding) adds a two-state trellis for High RDO P-picture 8×8 luma. `SearchTuning::inter8_rate` controls rate weighting. Its default of zero preserves existing quantization. The search estimates coefficient and scan termination costs using the current CABAC contexts. The optional `residual_stats` feature counts only committed residuals, excluding losing candidates, failed VBV attempts and discarded speculative work. Other transforms and picture types remain open.

## 5. Performance architecture

### 5.1 DSP kernels and runtime dispatch (`wmedia_dsp`)

In the [P2.3 profiles](crates/wmedia_bench/research/video/enc/mac/kernels.md#which-kernels-matter), interpolation and sample reads accounted for 62–80% of encoder samples with all coding tools enabled. Each encoder session calls `wmedia_dsp::h264::DspFns::detect()` once. Little-endian AArch64 selects the accelerated table when NEON is available. x86-64 can select AVX2. Other configurations use `DspFns::portable()`. Both this table and the decoder’s `BlockFns::portable()` use the [shared base](crates/wmedia_dsp/src/h264/portable/mod.rs) for bit-exact verification and fallback. The base uses the vector level guaranteed at build time, with no per-block feature detection.

The [first NEON kernels](crates/wmedia_bench/research/video/enc/mac/kernels.md#motion-search-and-prediction) handle 4×4 luma prediction and full or staggered SAD at width 16. Blocks need two samples above and to the left and three below and to the right. If any margin is missing, the portable kernel handles the block without requiring external padding. Diagonal interpolation preserves signed 16-bit first-pass values, widens the second pass to 32 bits and rounds and clips only at the end.

- `Plane8` borrows a `wmedia_core::Plane` and validates dimensions, stride and the final row. Search scores only visible source pixels. Prediction uses the entire coded reference. The integer footprint must fit and outlying filter taps replicate edge pixels.
- `luma_4x4` and `chroma_4x4` take absolute positions in quarter and eighth samples respectively. Dispatch once per fractional prediction block. Integer copies can be inlined.
- `luma_sad` fuses interpolation and absolute differences over a candidate up to 16×16. It supports full and staggered sampling and returns the smaller of SAD and the early termination limit. Full integer SAD can be inlined. Other cases dispatch once per candidate. Motion vector costs and candidate ranking stay in the encoder.

Native tests compare both entry points to independent pixel formulas for all interpolation phases, edges, crops and random inputs. Criterion measures the kernels individually. Encoder changes still require the comparisons in §10.1.

Kernels in the first release:

- SAD / SATD (various block sizes), Hadamard
- 4x4 / 8x8 forward and inverse DCT, DC transforms
- Quantization / dequantization
- Luma 6-tap sub-pixel interpolation, chroma bilinear interpolation, pixel averaging
- Deblocking filter (luma/chroma, strong/weak)
- Intra prediction (all directions)
- Variance (for AQ)
- [Pixel conversion](crates/wmedia_dsp/README.md#cpu-pixel-conversion) for `wmedia_scale`. UV layout, color transforms and filtering use a common `fearless_simd` base.
- [DCT-IV](crates/wmedia_dsp/README.md#dct-iv-rotations) shared by AAC and Vorbis. The rotations, FFT and eight-lane plan use `fearless_simd`. On x86-64, the AVX2 override rotates eight complex samples at a time.
- [Audio operations](crates/wmedia_dsp/README.md#audio-kernels) for mixing, windows, gain and ordered products. The `audio` feature alone enables no codec. AAC-LC uses `aac` for folding, overlap-add and spectral processing. SILK and CELT use `opus` for prediction, band operations and the CELT transform. Codec crates own the bitstream, tables, history and decisions.
- [HE-AAC](crates/wmedia_dsp/src/he_aac/mod.rs) requires both `aac_dec` and `he_aac_dec` in the decoder and the DSP crate. QMF, spectral band replication and parametric stereo kernels stay out of AAC-LC builds. The extension feature alone selects no decoder.
- [Opus pitch correlation](crates/wmedia_dsp/README.md#opus-pitch-correlation) for SILK and CELT. The optional `opus` feature uses `fearless_simd` for dispatch and vector operations across lags. Each lag preserves sample order and separate multiplication and addition. The final one to three lags use local scalar arithmetic.

#### DSP policy for every package

Every vectorizable DSP kernel uses `fearless_simd` as its base implementation. It provides cross-platform execution, fallback without SIMD, the output reference for specializations and the internal performance baseline. **Do not maintain a separate pure scalar implementation**, including a second complete algorithm in tests. Scalar and vector code can both contain algorithm errors. Duplicating the algorithm cannot establish correctness and duplicates the library's fallback work.

Use scalar code for short inputs, partial vectors, edge handling and inherently sequential work where it is simpler or faster. These local paths belong to the same kernel. Test the transition at each vector width and require identical results regardless of grouping.

1. **Verify the base independently.** Use public specifications, official vectors, independently derived expected values and property tests. Define rounding, border and sampling rules in the package contract where standards leave choices open. Exercise fallback, short inputs, tails, alignment, crops, strides and guard bytes. Never derive expected values solely from the implementation under test.
2. **Verify specializations per platform.** Exercise supported backends on x86-64, AArch64 (including Apple M series) and wasm32. Run the same suite on native kernels and require bit-exact equality with the base on random and boundary inputs. External tolerances never relax internal equality. Prefer `std::arch` and reserve `asm!` for measured needs. Avoid nightly-only `portable_simd`.
3. **Measure before retaining a specialization.** Provide a Criterion microbenchmark per kernel. Alternate runs on the same host with identical settings and check end-to-end impact. Measure time saved relative to median base time. Reject reproducible slowdowns. Prefer the simpler base through 3% savings. Above 3% through 5%, repeat and review the kernel's share of total time and the end-to-end gain. Above 5%, prefer a beneficial specialization. External acceptance remains independent. Each point must reach 90% of the applicable industry references' throughput and meet product quality requirements.

#### DSP module boundaries

Group kernels in `wmedia_dsp` by codec or shared operation, then by backend, then by task. Keep the public names in the parent module. Codecs and converters own stream state, scheduling, format validation and sampling plans. They pass data and parameters to DSP without selecting an instruction set.

| Module | Responsibility |
|---|---|
| `mod.rs`, `types.rs` | Public exports, shared data, input contracts and constants |
| `dispatch.rs` | Validate kernel inputs, select the backend, choose common fallbacks and handle shared tails |
| `portable/` | Complete base kernels using `fearless_simd`, with no dependency on a native backend |
| `x86/avx2`, `aarch64/neon`, `wasm/simd128`, … | Only measured overrides. Each backend owns instruction-specific preconditions and memory safety. Keep unsafe operations local to that backend |
| Module tests and `tests/` | Independent expectations, forced fallback, cross-backend equality and buffer guards |

Select capabilities once per session or plan where possible. For large sets, start with the portable function table and override individual entries. Optional batch accelerators can remain absent if the caller has an equivalent path. Keep dispatch outside the inner loop. A single portable kernel can use a direct call and a small module can omit unused layers. Backends do not call one another. Shared interfaces, dispatch and portable arithmetic use safe Rust.

Separate structural moves from algorithm changes. Compare outputs and timings with the preceding revision before replacing a base or retiring a specialization. The first examples are [Opus correlation](crates/wmedia_dsp/src/opus/mod.rs) and [Scale's pixel kernels](crates/wmedia_dsp/src/pixel/mod.rs). The [H.264 tables](crates/wmedia_dsp/src/h264/dispatch.rs) share base kernels between the encoder and decoder. The rule also covers [VP8](crates/wmedia_dsp/src/vp8/mod.rs), [VP9](crates/wmedia_dsp/src/vp9/mod.rs) and [file audio](crates/wmedia_dsp/README.md#file-audio-kernels). No legacy package is exempt.

### 5.2 Memory layout

- Internal motion compensation references reserve a 32-pixel border as needed and use 64-byte row strides. Ordinary CPU input and external planes require no such border.
- Use a compact per-macroblock cache structure (pixels, MVs, non-zero coefficient counts and prediction modes of the current macroblock and its neighbours), so hot paths avoid touching whole-frame data.
- CABAC is a scalar bottleneck that cannot be vectorized: use a carefully designed state machine and lookup tables, and compensate with slice- and frame-level parallelism.

### 5.3 unsafe policy

- Safe entry points validate extents, strides, overflow and vector reads or require validated views. Prove bounds for `get_unchecked` in every build. Use `debug_assert!` only as a diagnostic.
- `unsafe` is concentrated in `wmedia_dsp` and a few internal codec modules; every `unsafe` block must carry a `// SAFETY:` comment.
- SIMD and `unsafe` inside a library we depend on (§3.2) are exempt from the previous rule. Conformance tests and tests with damaged data cover them.
- Exercise portable fallbacks and scalar tails under Miri. Fuzz decoders and demuxers with cargo-fuzz.

### 5.4 Threading model

The native H.264 encoder accepts an application-owned Rayon pool in `H264Config::threads` with the optional `rayon` feature. Scoped workers are the fallback for multiple slices. Single-slice sessions run on the caller.

The H.264 decoder takes the same `Threads` value in `H264DecoderConfig`. Each picture is one job. It parses, reconstructs and deblocks row by row and publishes finished rows. A job that needs unfinished rows of another picture is stored with that picture and scheduled again when they are ready, so it never blocks a pool thread. The buffers that grow this way are the only `unsafe` code of the crate. Output does not depend on the pool.

- Encoders and decoders never create global thread pools of their own. Applications can **supply a shared thread pool** (for example a rayon pool) to limit CPU contention across concurrent sessions.
- Without an injected pool, support single-threaded operation or a bounded pool with explicit session lifetime. After warmup at fixed dimensions and capacity, measure allocations and copied bytes separately for pixels, shared handles, packets and the entire pipeline. Frame reuse alone cannot establish zero allocations across the pipeline.
- Single-threaded wasm on stable is the baseline. Test an optional threaded artifact separately for `wasm-bindgen-rayon` toolchain, shared memory and page isolation requirements. The host selects the artifact and can always use the single-thread build without shared memory.

### 5.5 Correctness testing

- **Encoder reconstruction consistency**: the encoder's reconstructed frames must be **byte-identical** to what FFmpeg and `wmedia_h264_dec` produce when decoding the same bitstream.
- **Decoder conformance**: the official JVT / ITU-T H.264 conformance bitstreams.
- **Muxers**: output is validated with `ffprobe` and cross-checked with independent parsers such as `mp4parse`.

## 6. Core API design (`wmedia_core`)

### 6.1 Open formats and typed stream descriptions

An independent codec can use [wmedia_core](crates/wmedia_core) as its only wmedia dependency. Built-in and third-party codecs use the same public contracts. The core has no exhaustive list of codecs and no dependency on a registry, backend or application. Each format crate supplies associated types and a stable identifier.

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

- `Media` distinguishes `Video` from `Audio`. The format defines a typed `Config`, such as H.264 parameter sets. Encoder presets and backend tuning stay with the encoder.
- `CodecParameters` contains a `CodecId`, a `FramingId` and `init_data: Bytes`. Software and hardware implementations of the same H.264 format share a codec ID. The framing ID specifies packet boundaries, byte representation and the interpretation of initialization data. Qualify private names with a domain you own and assign a new framing ID for incompatible changes. These identifiers serve interoperability. Configuration uses typed options.
- Each H.264 packet contains one complete access unit. Annex B and length-prefixed samples have distinct representations. The latter also specify the length field width and decoder configuration record. Encoders and demuxers produce the same descriptors. Decoders and muxers validate support and use explicit adapters for conversion. Reject unknown representations.
- `Video` currently carries visible dimensions, and `Audio` carries sample rate and channel count. The first release also needs color information, optional nominal frame rate and channel layout. Frames describe decoded pixel or PCM storage. Use `AnyStream::{Video, Audio}` and `AnyPacket::{Video, Audio}` at dynamic boundaries and concrete types on hot paths.

### 6.2 Each packet references its effective configuration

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

The actual encoding session or demuxer produces [descriptors and packets](crates/wmedia_core/src/stream.rs). If the platform delivers configuration in its first output callback, assemble the description before exposing that packet. Stream discovery and change events are useful, but a late subscriber must be able to obtain the applicable configuration from a packet alone.

- Share one immutable description while configuration is unchanged. The first affected packet references a new snapshot. Queued packets retain their old snapshots. Consumers check content compatibility and can use pointer equality as a fast path. Accept a change, start a new segment or reject it explicitly.
- Packet clones share description and payload and own their timing and flags. Input stream indices belong to demux routing. Each mux allocates its own `TrackId` and rescales timestamps independently.
- `random_access` means decoding can start here with the attached configuration. For v1 H.264, use an IDR with valid configuration. An ordinary I-picture, periodic intra refresh or a configuration change alone provides no such guarantee. After losing reference pictures, consumers still need a recovery point.

### 6.3 Writing, sharing and borrowing frames

[CPU frames](crates/wmedia_core/src/frame.rs) carry the pixel layout as a type parameter. `AnyFrame` serves dynamic boundaries. [`PixelFormat` and `ColorTags`](crates/wmedia_core/src/format.rs) describe pictures in memory and on the GPU for every codec.

1. `FramePool<P>::try_acquire()` returns an exclusive `FrameMut<'_, P>` without blocking, or `None` on exhaustion. The current single-producer pool lends one writer at a time. Overwrite the visible pixels using the actual stride. Reused storage may retain old contents.
2. `freeze()` consumes the writer, releases its borrow of the pool and returns a shareable `Frame<P>`. Clones share pixels and have independent PTS. The pool can reuse the slot after the last reader releases it. Frames can outlive the pool.
3. `FrameRef<'a, P>` borrows external planes for synchronous processing. Construction checks plane count, stride, visible extent and arithmetic overflow. Backends that retain input asynchronously take owned frames or device resources with explicit lifetime guarantees.

Pixel layout and CPU access are independent. Platform adapters handle import, synchronization and release of CVPixelBuffer, D3D11 textures and WebVideoFrame. Pass through only with compatible formats, devices, lifetimes and synchronization. Expose readback or conversion costs. Platform handles must preserve the thread portability of ordinary CPU frames.

### 6.4 Time and audio

[Time types](crates/wmedia_core/src/time.rs) preserve integer positions in their original units. `TimeBase` is a reduced positive ratio in seconds per tick. A `Timestamp` may be negative. Packet PTS, DTS and nonnegative duration share the descriptor's time base. `None` means unknown and zero is valid. Nominal frame rate is a configuration hint. Preserve gaps in capture time.

- Rescale directly with `i128` intermediates. Choose floor, ceil or nearest with ties away from zero. Overflow returns `None`. Changing the origin is separate from changing the unit. The application establishes mappings across origins.
- [`PcmBlock`](crates/wmedia_core/src/pcm.rs) holds immutable planar 32-bit float samples with the format, frames per channel and an optional start position. It accepts planar and interleaved input. More than two channels follow the order of WAV files, listed by `Speaker`. The producer says which speakers are present. Other sample formats can follow when a codec needs them. Use accumulated sample positions with `1/sample_rate`. Subtract adjacent rescaled endpoints to avoid accumulating rounding error. Report resampler and codec delays, tail draining and trim counts.
- Regression cases include converting PTS 23110 at 30 fps directly to 69330000 at 90 kHz and preserving exactly one hour across 168750 blocks of 1024 sample frames at 48 kHz. See §11 for application clocks.

### 6.5 Synchronous send / receive and ownership

The [session contract](crates/wmedia_core/src/codec.rs) allows zero or more outputs per input. The corresponding `Decoder` consumes `Packet<Self::Media>` and produces `Self::Frame`. The backend supplies `Session::Error`.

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

| Result | Caller action |
|---|---|
| `send → Ok(())` | Input was accepted. Drain available output. The session reports subsequent failures |
| `Full(input)` | Keep the original input, drain or await capacity and retry. A synchronous backend must allow progress on at least one side |
| `Finished` / `Unsupported` / `Failed` | Recover the rejected input and handle closure, incompatible input or submission failure |
| `Ready(item)` / `NeedInput` | Consume output and keep receiving, or submit more input |
| `Pending` | Threads or a device still work on the next item. Send more input until `Full`, or wait. Register or replace a waker via `set_waker` before polling. The backend wakes it on progress, error or completion. Sessions that can be pending also have a `wait` with a time limit. Browser callers yield to the event loop |
| `End` | All accepted inputs have drained. Repeated receives return `End` |

`finish()` idempotently closes input. Continue receiving until `End` without further input requests. `reset()` discards queued data and isolates stale callbacks for seeks or restarts. Stopping one recording finishes only its mux while other consumers still use the shared encoder.

### 6.6 Dynamic selection and live controls

Registry adapters expose typed encoders through `AnyFrame`, validate layouts and restore the original value on rejection. Separate candidate enumeration, configuration-specific probing and session creation. Probes may be asynchronous and creation can still fail. Report input layouts, effective settings, live controls and zero-frame-delay guarantees. Applications choose fallbacks.

Dynamic backends should expose a queryable control interface. Report when bitrate changes take effect. An IDR request targets the next accepted input and survives backpressure. IDR takes precedence over periodic refresh. Reject unsupported combinations during configuration. Software zero-frame-delay mode excludes lookahead and parallelism that requires waiting for another frame. Callback backends declare their own latency guarantees.

### 6.7 Typed configuration

Every encoder opens the same way: a preset fills a settings value, the application edits it, and opening checks everything together. An error names the setting and what is wrong with it. Decoders learn everything else from the stream. Their settings only choose the threads, or how many frames in GPU memory the application can hold. Opening one in software cannot fail, and on a GPU it fails without a suitable device.

```rust
let rate = RateControl::Abr { bitrate: 6_000_000, vbv_size: 6_000_000 };
let mut config = H264Config::preset(EncodingMode::Live, rate);  // every field can be changed
config.slices = 8;
config.color = Some(ColorTags::BT709);
config.threads = Threads::pool(pool.clone());
let mut enc = H264Encoder::new(config, size, interval, time_base)?;

enc.set_bitrate(4_500_000)?;  // runtime adjustment
enc.request_idr();
```

- `request_idr`, `set_bitrate` and `stream` mean the same in software and hardware encoders. `set_bitrate` only changes the target, and a target above the maximum is an error. `reconfigure` applies a whole settings value.
- `Threads` in core holds the application's pool and the number of pictures scheduled at once. Codecs never create a pool.
- Settings with the same meaning have the same name in every encoder. Quality scales such as CRF and the target quality of NVENC differ and stay separate.

Options specific to a hardware backend are provided through that backend's typed extension struct, not through `set_option("rc", "vbr")`.

### 6.8 Capability queries

Report compiled backends, device availability and support for the requested configuration separately. Filter by size, frame rate, layout, rate control and latency constraints. Universal can trial-encode asynchronously after startup and retain validated settings. On creation failure, the application can select software and explain the fallback.

### 6.9 Errors and logging

- Each crate has its own error type; library code does not panic. Encoders share the forms `Invalid { setting, reason }` and `Unsupported { setting }`.
- Logging goes through the `tracing` facade, without imposing an implementation.

## 7. Container layer (`wmedia_format`)

### 7.1 sans-IO design

Muxers and demuxers never read or write files or sockets:

- **demuxer**: bytes in → packets / events out (new stream, a request to seek to an offset, etc.).
- **muxer**: packets in → byte chunks out (plus positions that need rewriting, such as mp4's `moov`).

The application owns storage and transport. It can use a file, a network stream or browser range requests with the same [reader interfaces](crates/wmedia_format/README.md#read-a-container).

- `MediaReader` is the interface for files. It recognizes video containers and standalone audio by content, tells what they contain and seeks in all of them the same way. The caller answers requests for byte ranges, so nothing is read that is not needed.
- The readers of each container also work alone, for live input such as SRT that has no size and no end.
- `Mp4Demuxer::poll` requests absolute byte ranges. A caller can skip media to find the index, keep a window for read-ahead and seek in a flat movie. `read` accepts a complete in-memory file.
- `MatroskaDemuxer`, `MpegTsDemuxer` and `FlvDemuxer` accept successive chunks with `push` and drain on `finish`. Received Cues let Matroska request a new starting position. TS reports program changes and packet loss. FLV validates each tag before delivery and keeps both tracks on a shared millisecond clock.
- An input track ID comes from the container. A track event announces a description before the first packet that uses it. Packets retain that snapshot. `AnyStream` and `AnyPacket` belong at discovery and routing boundaries. The selected codec still receives typed packets.

`MediaReader` follows these rules:

- What a file does not tell is unknown and never guessed. A duration says whether it comes from the samples, from a field of the file or from an estimate. A track that cannot be read is listed with the reason, and the others stay usable.
- Seeking is ready, needs a scan or is impossible. A scan reads through the file and never starts by itself. The start can always be reached, so any file can be looped.
- After a seek, each picture track starts with a keyframe at or before the time, and sound with what its decoder needs before that. The application resets the decoders, decodes everything and leaves out what comes before the time.
- A step that needs several places of the file sees all of them until it is done. Each request is answered once, also if the caller keeps only one range.

Expose a public mapping interface per container. [`Mp4CodecMapping`](crates/wmedia_format/src/lib.rs) converts between a track's sample entry and `StreamDesc<M>`. `MatroskaCodecMapping` reads a TrackEntry. `MpegTsCodecMapping` splits PES data into typed packets. `FlvCodecMapping` accepts a legacy codec number or an enhanced FourCC and interprets a tag body. Applications register their own adapters on individual readers. Sample payload conversion is separate from sample entries. Adapters specify supported representations and rejection conditions. Expose sequence headers and individual FLV audio and video payloads for RTMP applications.

### 7.2 Formats in the first release

| Format | mux | demux | Purpose |
|---|---|---|---|
| fMP4 | ✅ | ✅ | **Default recording format** |
| WAVE, native FLAC, MP3 | — | ✅ | Standalone sound through the file reader |
| Ogg | — | ✅ | One Opus or Vorbis stream |
| M4A | — | ✅ | AAC via the MP4 reader |
| MP4 / MOV | MP4 | ✅ | Multi-track MP4 recording and MP4/MOV import |
| FLV | ✅ | ✅ | File import and RTMP streaming |
| Raw H.264 Annex B | ✅ | ✅ | Debugging, testing |
| MKV / WebM | — | ✅ | Importing video, including the alpha channel of WebM |
| MPEG-TS | ✅ | ✅ | SRT input and output |

### 7.3 Recording defaults to fMP4

Default to fMP4, emit the initialization segment early and commit complete fragments incrementally. `finish` appends an index of keyframes and returns a patch, a few bytes to write over the start of the file, with the duration. Both are optional for playback. An interrupted file has neither, and `MediaReader` makes the index with a scan. Recovery depends on what reached storage. Test truncated tails and cancellation before the first decodable picture. Optionally remux to faststart MP4 after recording.

### 7.4 MP4 with several sound tracks

All files share `Recording`. What a container cannot do is an error, and applications can ask `Container::capabilities`. Flat MP4 can add and end sound tracks while recording, without any effect on the picture or on other tracks.

MPEG-TS has its own `MpegTsMuxer`, because live transport needs the opposite of a file. `Recording` waits for a keyframe, moves its time to zero and has an end to write. `MpegTsMuxer` also takes sound alone, keeps the source times so that several streams stay comparable, and returns each packet at once.

- The valid range of a track is `[start, end)` in absolute sample positions on the source timeline, at the sample rate of the track. The muxer only converts the origin of the recording and never subtracts preroll on its own.
- The AAC packet before the start stays for the decoder, hidden by an edit list. Without it the position stays the same and the length of the preroll is reported. An end inside a packet is cut on the sample.
- Packets follow one another. Positions count from the first packet with a tolerance of one sample, so rounding never adds up. A gap returns the expected and the actual position. The application encodes silence.
- If the chosen default track has no sound, the first track with sound becomes the default. Tracks without sound are left out, and `finish` returns the actual list.

At the end the patch turns the many small media boxes into one, so that players open long files quickly. The index is written at the end, so an interrupted recording has none. For a recovery, the recording also keeps a journal:

- The application makes the media durable first and then the journal of a checkpoint. What came after the last checkpoint is lost.
- Both files carry the session, and checksums cover the journal and the media of each checkpoint. A recovery takes the last checkpoint that agrees with the media, and never mixes two recordings.
- Replaying the journal drives the same code as a normal end, so both give the same file. A recovery only plans, and it can be repeated.
- The index can stay in the journal alone, so memory does not grow while recording.
- The journal is a binary format with a version, now 1. Unknown versions are refused.

## 8. Other components

### 8.1 `wmedia_scale`

- [CPU conversion](crates/wmedia_scale/README.md) between YUV420P, NV12, BGRA and RGBA, plus YUY2 and YUVA420P input to packed RGB. Support BT.601, BT.709 and BT.2020 non-constant luminance in full and limited range. Both bilinear and bicubic resizing work with borrowed planes and reusable plans. The camera layout stays outside hardware capability lists.
- Kernels live in `wmedia_dsp`. Evaluate `yuv`, `pic-scale` and `fast_image_resize` under §3.2. The first two are enabled only for [bench experiments](crates/wmedia_bench/research/video/scale/README.md). libyuv runs as a separate native control.

### 8.2 `wmedia_audio`

For file playback, [`wmedia_audio_file`](crates/wmedia_audio_file/README.md) accepts samples for one selected track and applies preroll, codec delay, edits and seek trimming in the actual output clock. The host receives valid PCM and owns resampling and looping.

- Resampling: reference or depend on `rubato`.
- `wmedia_opus` implements the core sessions in safe Rust. The features `opus_enc` and `opus_dec` add the encoder and the decoder. Header parsing and packet reframing also build without them.
- Both directions use mono or stereo at 48 kHz. The existing constructor keeps 20 ms CELT packets and 120 samples of delay. Configurable speech and audio use 312 samples of delay and support SILK, Hybrid and CELT. Packet duration, bitrate, loss estimates, in-band FEC and DTX are session settings. The caller controls playout and reports gaps in samples.
- AAC: a pure Rust AAC-LC encoder for 44.1 and 48 kHz, mono and stereo, is the same encoder on every platform. libxaac is the reference for tables and the psychoacoustic model.
- The AAC decoder is our own as well, because Symphonia has no HE-AAC. It decodes AAC-LC with up to eight channels. The optional `he_aac_dec` feature adds HE-AAC v1 and v2. A build without it omits the SBR and parametric stereo decoder. Both builds read stream descriptions and check decoded audio against the ISO conformance limits in tests. libxaac is the reference for the HE-AAC tools. A separate function mixes surround sound to stereo.
- Track the speed and sound quality of both encoders and the speed of both decoders. Use FFmpeg's native AAC codec for AAC. For Opus speed, compare direct calls to the pinned libopus and FFmpeg's libopus codec thread. Keep FFmpeg for interoperability checks and encoder quality.

### 8.3 `wmedia_hw`

- macOS: VideoToolbox (H.264 encoding and decoding), AudioToolbox (AAC).
- Windows encoding: call NVENC directly. `probe` lists the adapters, driver version and supported limits so an application can build its UI. Opening an encoder checks again, because a probe cannot predict a full session limit. NVENC has its own configuration type and shares only packets, timing and color tags with the software encoder.
- One NVENC binding serves interface versions 12.2, 13.0 and 13.1. The newest version that the driver has is used. A table records the first version of each setting, and an older session refuses the setting by name. Input is host memory, D3D11 textures, D3D12 resources or frames of the decoders, which stay in GPU memory. The [crate README](crates/wmedia_hw/README.md) lists the settings left out and why.
- Windows decoding: H.264, HEVC, VP9 and AV1 through D3D12 or D3D11, with the same rules as NVENC. `probe` lists for each adapter and interface which codecs, bit depths and sizes it decodes. The application picks an interface, and an unsupported stream is an error. The library never tries the other one. D3D12 is the recommended choice, because it decodes on the device that renders, so a picture needs no copy, and a fence tells when it is ready.
- H.264 with 8 bits, and HEVC, VP9 and AV1 with 8 and 10 bits, all with 4:2:0 chroma. Each has its own decoder type and the same settings. 10-bit frames are P010 textures, and HDR is not converted.
- `decode::Queue` in `wmedia_core` has what is the same for every format: pictures in work, display order, waiting and how damage spreads. A format crate adds syntax and reference management, and a backend decodes single pictures.
- A decoded frame is a texture with the same time, size, color tags and damage flag as a frame in host memory. It returns to the decoder when the application drops it. The application sets how many it can hold, and beyond that `send` returns `Full`. Copying a frame to host memory is a separate call and never happens by itself.
- Lost slices and pictures are always marked. Finding wrong data inside of a slice is an option that is off by default, because the driver's report costs speed and only Direct3D 12 has a useful one. Asking for it with Direct3D 11 is an error. The software decoder finds it at no cost and has no option.
- Drivers cannot be trusted with everything they claim. NVIDIA's reports support for sizes up to 8192×8192 in D3D12, but the whole device is lost when such an H.264 decoder is opened, an HEVC decoder below 144 or above 8192 pixels, or a VP9 or AV1 decoder below 128 or above 8192. Limits and stream features with this effect are refused before the driver sees them. NVENC lists RGBA for Direct3D 12 but does not take such textures, so `Capabilities::textures` returns a list for each interface that is based on our tests. Any other format is an error before the first picture, and nothing is converted.
- VP9 and AV1 can change the size with any picture. The textures then get the new size, and the decoder object stays, because NVIDIA's driver keeps the VP9 probabilities in it. AV1 frames always have their film grain, as the specification says. References have none, so Direct3D 12 needs a second texture for each of these frames.
- Both interfaces take the same picture parameters, so parsing and reference management are shared and only submission and textures differ. VP8 stays in software, because NVIDIA's driver offers it in neither interface.
- Never switch backends or change a setting silently. A missing driver, an old driver, an unsupported setting, a full session limit and a failure while encoding are distinct errors. The application decides what to do next.
- Codecs of the operating system: Media Foundation gives H.264 and AAC on Windows in both directions, so an application can leave the software codecs out of its build. They implement the same session traits. `mf::probe` lists what is installed and whether it runs on a GPU, and the application opens one entry. Media Foundation is loaded at run time because the N editions of Windows lack it. VideoToolbox and AudioToolbox will follow the same scheme with features such as `h264_vt_dec`.
- What Windows does not report is tested and refused. Its encoders accept a new bitrate in the modes with a variable rate and ignore it, so `set_bitrate` is an error there. The time that the decoder gives to its first frame can be made up, so our code finds that frame by its display order.
- `FileDecoder::with_decoder` in `wmedia_audio_file` takes any decoder session, so that crate does not depend on `wmedia_hw`.
- wasm: WebCodecs (`VideoEncoder`/`VideoDecoder`/`AudioEncoder`).
- Probe browser H.264 and AAC configurations asynchronously. Report unsupported configurations. Measure wasm performance directly. See §2 for the pre-release licensing review.

## 9. Reference projects

| Project | License (SPDX) | Latest version / last updated | What to reference |
|---|---|---|---|
| rav1e | BSD-2-Clause | 0.8.1 / 2025-06 | **Encoder engineering practice**: DSP dispatch, tile parallelism, organization of rate control and lookahead, consistency tests against C/asm |
| v_frame (now under the rust-av organization) | BSD-2-Clause | 0.7.0 / 2026-06 | Frame plane structure (borders, alignment) |
| rav1d | BSD-2-Clause | 1.1.0 / 2025-05 | Decoder SIMD dispatch, frame-level multithreading, lessons from catching up with the C version's performance |
| openh264 (cisco/openh264) | BSD-2-Clause | — | H.264 algorithm details |
| [rusty_h264](https://github.com/remade-with-rust/rusty_h264) | BSD-2-Clause | [0.17.4](https://github.com/remade-with-rust/rusty_h264/pull/40) | [Encoder optimization methodology](https://github.com/remade-with-rust/rusty_h264/blob/main/CHANGELOG.md) and [scroll regression tests](https://github.com/remade-with-rust/rusty_h264/commit/48405e5220eb988397bb1a3ec60c0d8c82583a58) |
| less-avc | MIT OR Apache-2.0 | 0.1.6 / 2026-12 | Introductory reference for writing H.264 bitstreams in pure Rust |
| h264-reader | MIT OR Apache-2.0 | 0.10.0 / 2026-12 | API design of a push-based NAL / SPS / PPS parser |
| [mp3dec](https://github.com/raphlinus/mp3dec/tree/cdaaedc5ddff3304b340ef2f16914cc948f32edd/src) | MIT | 0.1.0 | Layer III tables, transforms and synthesis adapted for [file playback](crates/wmedia_audio_file/README.md#source-and-notices) |
| [mp4-rust](https://github.com/alfg/mp4-rust) | MIT | Ported 0.14.0 | MP4 boxes, sample tables and fragment parsing (MIT) |
| [matroska-demuxer](https://github.com/hasenbanck/matroska-demuxer) | Zlib OR MIT OR Apache-2.0 | Ported 0.8.3 | Matroska and WebM elements, blocks and lacing (MIT) |
| [mpeg2](https://github.com/Streetblock/mpeg2-rs) | MIT OR Apache-2.0 | Ported 0.1.0 | MPEG-TS synchronization, tables, PES and timestamps (MIT) |
| scuffle (`scuffle-h264`/`-flv`/`-mp4`/`-amf0`/`-rtmp`) | Libraries: MIT OR Apache-2.0; **executables in the repo: AGPL-3.0** | 0.1–0.2 / 2025-05~06 | Zero-copy mux/demux on `bytes`, live streaming scenarios. Only reference or depend on the library crates; stay away from the executables' code |
| mp4parse (Mozilla) | MPL-2.0 | 0.17.0 / 2023-05 | Robustness and fuzzing experience in MP4 parsing (design only). No longer actively updated |
| Symphonia | MPL-2.0 | 0.6.1 / 2026-08 | Trait design of `FormatReader`/`Decoder`; decoding of further audio formats may be a dependency |
| rust-av (`av-data`/`av-format`/`av-codec`) | MIT | 2024-11 | Data type design of an early Rust-native media framework (lessons both ways). No longer actively updated |
| GStreamer core | LGPL-2.1-or-later | — | **Design only**: caps negotiation, buffer pools, GPU memory abstraction |
| gst-plugins-rs / gstreamer-rs bindings | MPL-2.0 OR Apache-2.0 OR MIT (choice of one) | 0.25.4 / 2026-09 | How plugins are written on the Rust side; usable under Apache-2.0 |
| cros-codecs | BSD-3-Clause | 0.0.6 / 2025-06 | Layered design of hardware codec backends, H.264 parser |
| pic-scale | BSD-3-Clause OR Apache-2.0 | 0.7.18 / 2026-12 | SIMD scaling |
| yuv (yuvutils-rs) | BSD-3-Clause OR Apache-2.0 | 0.8.23 / 2026-12 | SIMD YUV ↔ RGB conversion |
| fast_image_resize | MIT OR Apache-2.0 | 6.2.0 / 2026-11 | SIMD scaling |
| rubato | MIT OR Apache-2.0 | 5.1.1 / 2026-12 | Audio resampling |
| libxaac (Ittiam) | Apache-2.0 | 2026-10 | AAC-LC tables, psychoacoustics, block switching, TNS; SBR and parametric stereo for decoding |
| libavc (Ittiam) | Apache-2.0 | 2026-12 | H.264 decoding with B pictures, CABAC and High profile |
| libhevc (Ittiam) | Apache-2.0 | 2026-12 | HEVC headers and reference management for hardware decoding |
| libvpx | BSD-3-Clause | 1.17.0 | VP8 and VP9 decoding, ported in part. Its streams check the decoders. The benchmark also times its native decoders |
| libaom | BSD-2-Clause | 2026-12 | Its test streams check the AV1 decoder |
| libwebm | BSD-3-Clause | 2026-12 | MKV/WebM demuxing |
| nv-codec-headers | MIT (per header) | 13.1.15.0 / 2026-12 | NVENC API definitions, translated to Rust |
| [kodecs-opus](crates/wmedia_opus/NOTICE) | BSD-3-Clause | 0.3.1 | Rust algorithms and tables adapted into `wmedia_opus` and [`wmedia_dsp`](crates/wmedia_dsp/NOTICE) |
| [fearless_simd](https://github.com/linebender/fearless_simd) | Apache-2.0 OR MIT | 1.4.0 | DSP vectors, dispatch and fallback under Apache-2.0 |
| libopus (xiph/opus) | BSD-3-Clause | 1.6.1 | Source for Opus algorithms and codec controls. Independent reference for interoperability, speed and quality |
| `openh264` crate (openh264 binding) | BSD-2-Clause | 0.9.10 / 2026-11 | Optional benchmark baseline |
| bytes | MIT | 1.12.2 / 2026-11 | Data carrier for `Packet` |

**Projects for comparison only — never depended on, and their source code is never referenced:**

| Project | License |
|---|---|
| x264 | GPL-2.0-or-later |
| FFmpeg | LGPL-2.1-or-later (GPL-2.0-or-later with `--enable-gpl`) |
| fdk-aac | Fraunhofer FDK's own license (GPL-incompatible, with patent clauses); cannot be a dependency or a reference |
| FAAC, FAAD2 | LGPL-2.1 / GPL-2.0 |
| Rust ports of the projects above, or of unclear origin | Regardless of the stated license |

Licenses were checked on 2026-12-15 against the crates.io API (each crate's `license` field) and each repository's LICENSE file. Re-check with `cargo-deny` when adding a dependency, since a new version can change its license.

See rav1e for encoder design, [the reader source notes](crates/wmedia_format/README.md#source-and-notices) for demuxing, scuffle and h264-reader for other container work and Symphonia for trait design.

## 10. Milestones

| Phase | Scope | Done when |
|---|---|---|
| **P0** | Core contracts, H.264 bitstream writing, benchmarks and I-only CAVLC encoder | Independent crate interop, pool, time and lifecycle tests pass. External FFmpeg decodes the stream, reconstruction matches byte for byte and the harness reports fps and comparable BD-rate |
| **P1** | Scalar P-frames, motion estimation, deblocking, CBR/VBV/CRF and fMP4/MP4/FLV mux | Real H.264 and prepared AAC samples pass late recording, stopping and timestamp offset tests (§11) |
| **P2** | Scalar algorithms, coding tools, profiling, SIMD and parallelism (§10.1) | Validate each mode under §4.1 |
| **P3** | Validate software encoding with Universal, H.264 decoding, MP4/MOV import and pixel processing | Verify 1080p60 live output, import, seek, scale and re-encode. Document supported input reordering |
| **P4** | Hardware backends, audio, MKV/WebM and MPEG-TS integration, VP8/VP9 decoding, decoder performance | Validate live, recording and file import on supported platforms. Publish pure Rust, platform and optional native coverage separately |
| **P5** | Recording refinements and psy-rd | Matches x264 `medium`, for recording |

### 10.1 P2 implementation order and verification

The P1 review covers correctness, architecture and known risks. Keep P1 as a baseline and compare changes on identical inputs and settings. Early measurements detect regressions. P2.6 fixes the protocol and establishes a baseline. Repeat it for each stage and apply it to the combined encoder at P2.12.

| Phase | Work | Verification |
|---|---|---|
| P2.1 | Refine scalar motion search, accelerate P_Skip and eliminate redundant work | Test static scenes, local changes, fast scrolling, cropped edges and chroma changes. Track frame time, size and quality. See [first results](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets) and [real footage, rate convergence and allocations](crates/wmedia_bench/research/video/enc/protocols/regression_inputs.md) |
| P2.2.1 | CABAC and Main profile signalling | Keep a CAVLC control. Verify I/P slices, I_PCM, P_Skip, retries and AVC framing |
| P2.2.2 | Half- and quarter-sample motion refinement | Test six-tap luma filtering, eighth-sample chroma interpolation, edge extension and deblocking strengths |
| P2.2.3 | Mode decisions | Use rate-weighted SATD for 16×16, 16×8, 8×16 and 8×8 inter partitions versus Intra4×4. Estimate the cost of coding weak residuals |
| P2.2.4 | Variance AQ | Adjust macroblock QP using visible luma variance. Verify delta signalling, deblocking and VBV retries. Track [real input rate, quality and cost](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets) |
| P2.3 | Profile, rank hotspots and design DSP dispatch | [Profiles, microbenchmarks and byte comparisons](crates/wmedia_bench/research/video/enc/mac/kernels.md#which-kernels-matter) for candidate SAD and block prediction |
| P2.4.1 | AArch64 NEON | Verify [fractional SAD and luma prediction](crates/wmedia_bench/research/video/enc/mac/kernels.md#motion-search-and-prediction), bit equality, scalar fallback and end-to-end performance |
| P2.4.2 | x86_64 AVX2 | Verify feature detection, bit equality and encoding gains for the same kernels |
| P2.4.3 | wasm32 simd128 | Retain a portable build and compare both artifacts for output equality and speed |
| P2.4.4 | Cross-platform review | Recheck scalar fallback, instruction set selection, encoded bytes and real footage performance |
| P2.5 | Zero-delay High profile experiments | Keep Constrained Baseline for WebRTC and evaluate High separately |
| P2.6 | Pin the four baselines under §4.1 | Use OpenH264, x264 veryfast + zerolatency, veryfast VBV and medium CRF with their four operating points |
| P2.7 | Low-resolution lookahead and MB-tree | Estimate intra and inter costs and motion per block. Propagate importance backwards along reference dependencies and combine it with spatial AQ without erasing differences between pictures. Test cuts, forced IDR, rate drops, VBV retries and drain |
| P2.8 | Layered rate-distortion optimization (RDO) | Shortlist by SAD and SATD, then compare reconstructed distortion and estimated CABAC bits. Isolate coefficients, reconstruction and entropy state per trial. Commit only the winner |
| P2.9 | Prediction tools and adaptive GOP | Complete intra directions and Intra16×16. Evaluate B partitions, Direct, weighted prediction, multiple references, adaptive B counts and hierarchical GOPs |
| P2.10 | Parallel lookahead and frame threading | Overlap analysis with encoding, then extend frame threading from Recording CRF to Live VBV. Verify reference row filtering, budget reservations, rollback, boundaries, shared pools and backpressure |
| P2.11 | Quantization and coefficient optimization | Evaluate trellis and RDOQ separately against actual residual bits, reconstruction quality and CPU cost |
| P2.12 | Joint tuning and formal acceptance | Retain the §4.1 targets and P2.6 references. Publish speeds per mode, clip, resolution and operating point, all three BD-rates per curve and any remaining misses |

The three modes share coding tools. These are implementation targets. Choose defaults from controlled comparisons.

| Capability | ZeroLatency | Live | Recording |
|---|---|---|---|
| Spatial AQ and MB-tree | Optional spatial AQ, no lookahead | Spatial AQ, 10 future frames by default | Spatial AQ, 40 future frames by default |
| Mode decisions and quantization | Fast screening | Selective RDO, evaluate trellis | Deep RDO, trellis and RDOQ |
| References | No B pictures, evaluate multiple references | Adaptive B pictures, evaluate multiple references | Adaptive and hierarchical B pictures, multiple references |
| Parallelism | Independent slices | Lookahead and frame threading, optional slices | Lookahead and frame threading, optional slices |

From P2.7, keep analysis with its display-order input. Encoding jobs borrow the regions they need read-only. Reuse bounded storage for analysis and coding. Retries preserve reference state. Toggle tools individually and check reconstruction with an independent decoder. Report CPU, peak memory, queue depth and tail latency. The P2.5 experiments below follow the [original Mac protocol](crates/wmedia_bench/research/video/enc/protocols/regression_inputs.md).

| Stage | Work | Verification |
|---|---|---|
| P2.5.1 | Batch prediction and SATD across macroblocks and quadrants | Compare with the 4×4 path for all motion phases, including edges |
| P2.5.2 | Fuse residual calculation, transform, quantization and reconstruction | Require identical packets and reconstructed samples before changing coding decisions |
| P2.5.3 | Add 8×8 transform selection and CABAC syntax | Validate against an independent decoder and isolate the rate and distortion change |
| P2.5.4 | Revisit mode costs and measure the combined encoder | Repeat the original speed and quality checks |

Verify the two classes of changes separately so that algorithm changes cannot mask implementation errors.

- **Bitstream-preserving implementation changes**. Compare every encoded packet byte for byte on identical inputs, configuration and control events. Check timing, random access flags and reconstructed pictures.
- **Bitstream-changing algorithms**. Require byte-exact agreement between each reconstructed frame and independent decoding. Report speed, bitrate and quality changes together. A synthetic fixture describes only its own workload.

## 11. Application integration

### 11.1 Library and application responsibilities

| Area | wmedia provides | Application owns |
|---|---|---|
| Audio and timing | Integer rescaling, sample counting, PCM blocks and delay information | Playback clock, mixing and synchronization |
| Video | CPU plane views, frame pools, layout conversion and device import capabilities | Compositing, rendering and resource synchronization |
| Media sessions | Capability queries, configuration snapshots, muxing and demuxing | Session lifetimes, scheduling, network and file IO |
| Browser | Single-threaded wasm, optional WebCodecs adapters and readiness notifications | Event loop, permissions, cancellation and resource cleanup |

Track audio positions in samples with time base `1/sample_rate`. Rescale cumulative positions when crossing clock domains to avoid accumulating rounding errors from individual blocks. Keep project, device and network identifiers out of stream descriptions.

### 11.2 Acceptance scenarios

1. **Start recording mid-stream.** Share a running encoder. A streams continuously and B joins mid-GOP. B obtains the applicable configuration from packets, waits for or requests a decodable IDR and rebases both tracks against that picture. A retains its timeline and continues after B stops. Cover cancellation before the first IDR, full queues, loss of the first packet after reconfiguration, resolution changes and queued older samples. Applications choose queue limits and drop policy for slow consumers.
2. **Import and transcode.** Demux MP4, decode, scale and re-encode video with compatible audio passthrough. Check preview, pause, no stale frames after seek, draining, release and reopening. Test decoder reordering separately from B-frame encoding.
3. **Live controls and portability.** Force an IDR across backpressure and change bitrate without rebuilding the software encoder. Exercise delayed callbacks, hardware initialization failure and missing browser configurations. Verify fallback to a supported path and isolation of late callbacks from new sessions.

## 12. Engineering conventions

- Rust edition 2024; the MSRV is set at the first release. [rust-toolchain.toml](rust-toolchain.toml) pins one stable minor version for development and CI.
- Naming: crates, modules and files always use underscores (`wmedia_h264_enc`).
- Initial CI runs native release tests, wasm compilation, clippy, rustfmt, rustdoc and cargo-deny license checks. Add Miri for fallback paths and scalar tails, periodic cargo-fuzz and browser execution as implementations land.
- Performance regressions: `wmedia_bench` runs on fixed machines and reports fps and BD-rate changes on PRs. Decoders and encoders report their speed relative to FFmpeg, the software encoder also its bitrate for the same quality, and keep every record.
- Documentation: every public API needs rustdoc; each crate's README states its scope and non-goals.

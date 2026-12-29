# wmedia

English | [简体中文](README.zh.md)

wmedia is a Rust-native audio and video processing ecosystem, released under the [Apache-2.0](LICENSE) license.

Parts of it are already in use, and proven, in our cross-platform cloud live production software [ChiyoCast](https://chiyocast.com). The repository as a whole, however, is still at an early stage, and its APIs may change incompatibly at any time.

The [H.264 decoder](crates/wmedia_h264_dec/README.md) covers progressive Baseline, Main and High streams, matches the ITU conformance streams in that range and can decode several pictures at once on an application thread pool. The [VP8 and VP9 decoder](crates/wmedia_vpx_dec/README.md) matches libvpx on its test streams and also decodes WebM video with transparency. On Windows a GPU [decodes H.264, HEVC, VP9 and AV1](crates/wmedia_hw/README.md#decoding), including 10-bit video, through Direct3D 12 or 11. The [H.264 and AAC codecs of Windows](crates/wmedia_hw/README.md#media-foundation) can take the place of ours in both directions.

[Container input](crates/wmedia_format/README.md#read-a-container) reads MP4, fMP4, QuickTime MOV, MKV, WebM with alpha, MPEG-TS and FLV. [`MediaReader`](crates/wmedia_format/README.md#open-a-file) opens any of these files, tells its duration and tracks, and seeks. Supply byte ranges or successive chunks and receive packets with their timestamps and stream descriptions. Each container has its own feature, for example `mp4_demux`.

Enable `audio_file` with the containers and decoders you need for [audio file import](crates/wmedia_audio_file/README.md). Standalone sound and audio tracks in movies share the same probe, track selection, seek and decode interface. It returns trimmed planar PCM. Inputs include WAVE, FLAC, MP3, Ogg Opus and Vorbis, AAC in M4A/MP4 or MKV, and Opus in MKV or WebM. See the examples for [file playback](crates/wmedia/examples/audio_file.rs) and [CPU frame conversion](crates/wmedia/examples/scale.rs).

wmedia has [fine-grained features](crates/wmedia/README.md#features). By default it compiles no implementation of any codec or container, and each one has to be enabled explicitly. wmedia grants no license to any third-party patent. Make your own assessment, then enable the combination you need.

P1 provides a [pure Rust H.264 live encoder](crates/wmedia_h264_enc/README.md), [core types](crates/wmedia_core/README.md) and [fMP4, MP4 and FLV recording](crates/wmedia_format/README.md). The [benchmark harness](crates/wmedia_bench/README.md) measures intra and inter modes separately.

P2.2 adds optional Main profile CABAC, quarter-pel motion estimation, macroblock mode decisions and variance AQ. CAVLC remains the default. [Real footage measurements](crates/wmedia_bench/research/video/enc/mac/acceptance.md#before-the-presets) show improved compression. The scalar encoder still falls short of the 1080p60 live target.

P2.3 moves fractional motion search costs and prediction into [DSP kernels](crates/wmedia_dsp/README.md) based on [camera, game and screen profiles](crates/wmedia_bench/research/video/enc/mac/kernels.md#which-kernels-matter). P2.4.1 accelerates [luma interpolation and motion search](crates/wmedia_bench/research/video/enc/mac/kernels.md#motion-search-and-prediction) on little-endian AArch64 with NEON and retains scalar fallback.

P2.6 adds three encoding modes. `H264Config::mode` selects immediate output, 10 future frames in Live or 40 in Recording. `H264Config::preset` returns the recommended settings of each mode, including B pictures in Live and Recording. `H264Config::basic` codes IDR/P only. [Apple Silicon results](crates/wmedia_bench/research/video/enc/mac/acceptance.md#history) show that all three modes still have unmet targets. The [B-picture trials](crates/wmedia_bench/research/video/enc/common/b_pictures.md#one-disposable-b-picture) improved game SSIM but showed mixed VMAF results. The [P-picture search update](crates/wmedia_bench/research/video/enc/common/motion_search.md#neighbours-and-the-previous-vector-field) reduces bitrate gaps on both camera and game inputs.

P2.7 adds experimental [block-level temporal allocation](crates/wmedia_bench/research/video/enc/common/rate_allocation.md#three-thresholds) to Live and Recording. Use `Tools::temporal_aq` with spatial AQ and ABR, CBR or CRF. It adds no extra queue slots.

The default tree uses three thresholds. For the [logarithmic model](crates/wmedia_bench/research/video/enc/common/rate_allocation.md#a-logarithmic-scale), set `search.temporal_model` in the settings to `wmedia_h264_enc::tuning::TemporalModel::Logarithmic`. [Recording](crates/wmedia_bench/research/video/enc/common/rate_allocation.md#flat-areas-and-smoothing) also tracks repeated flat regions and smooths neighbouring offsets. Check actual bitrate when switching models at the same CRF.

```sh
cargo build --workspace --locked
cargo test --workspace --all-features --release --locked
```

## Vision

Make FFmpeg unnecessary for Rust developers.

Today, almost every Rust media project ends up linking FFmpeg. Cross-compiling and shipping it is painful, its LGPL/GPL licensing restricts how it can be used, Rust cannot protect you from memory-safety bugs in its C code, and it is close to unusable in WebAssembly. wmedia aims to provide FFmpeg-class media capabilities — encoding and decoding, muxing and demuxing, pixel and audio processing, platform hardware acceleration — **entirely within the Rust ecosystem**, and to be:

- **Pure Rust**: `cargo build` is all it takes. No system FFmpeg; cross-compilation and wasm work out of the box.
- **Uncompromising on performance**: core components are continuously measured against the industry's best, not stopped at "good enough".
- **Rust-friendly**: built on ownership, the type system and zero-copy, rather than a thin layer over a C-style API.
- **License-friendly**: Apache-2.0, safe to use in commercial and closed-source products.

## Goals

### Long-term goals

- Provide a pure Rust audio and video processing ecosystem that closes the loop on FFmpeg-class media processing within the Rust ecosystem.
- Make every component an independent crate that can be used on its own, or combined as needed through the `wmedia` facade crate.
- Support native platforms and WebAssembly from the same code.
- Make software implementations perform on par with the industry's best, while offering a unified interface to each platform's hardware codecs.

**How do we test whether the ecosystem is open enough?**

Suppose a third party implements a new codec in an independent crate with `wmedia_core` as its only wmedia dependency. Can it work with existing muxers, demuxers, pixel and audio processors, hardware backends, and applications?

Our goal is for third-party and built-in codecs to use the same public interfaces. Components that support the same media formats should work together directly. Independent crates should also be able to supply container mappings for new formats without changes to `wmedia_core`.

### Goals for the first release

The first release centers on a **pure Rust H.264 software encoder**. **Live is the design priority.** Preserve quality at lower bitrates within CPU, memory and latency budgets. Interactive calling does not dictate streaming latency. Three modes share one engine. Each combination of mode and profile has one fixed reference.

| Mode | Reference | Frame policy | Max GOP |
|---|---|---|---|
| ZeroLatency (`Profile::Baseline`) | OpenH264 2.7.0, real-time camera, medium complexity, Constrained Baseline, bitrate control | Immediate output, no lookahead or reordering (WebRTC fallback via `H264Config::preset_with_profile`) | 2 s |
| ZeroLatency (`Profile::High`, default) | x264 veryfast, `--tune zerolatency`, High, 1 s VBV | wmedia emits Constrained High (`640cXX`, VUI `max_num_reorder_frames = 0`) immediately, without lookahead or reordering | 2 s |
| Live (`Profile::High`, default) | x264 veryfast, High, VBV constrained | Match the 10-frame lookahead. Packet delay in frames must stay within the matching x264 veryfast run, including reordering | 2 s |
| Recording (`Profile::High`, default) | x264 medium, High, CRF | Match the 40-frame lookahead. Report longer windows separately as experiments | 4 s |

Compute the maximum IDR spacing from the exact input rate and round down to a whole frame. At 60 fps the streaming modes allow 120 frames and Recording allows 240. Scene changes can trigger earlier IDRs.

The [protocol](crates/wmedia_bench/research/video/enc/protocols/tracks_protocol.md) covers 8-bit 4:2:0 at 720p60 and 1080p60. Compare on the same machine with all available CPUs. Leave x264 threading on auto. OpenH264 uses automatic threading with four fixed slices. At every operating point, median throughput must reach at least 90% of the reference in each run. Report absolute fps separately. Require PSNR, SSIM in dB and VMAF BD-rate each at most +10% per clip using measured rates. Also report CPU time per input second, peak memory, energy where available and observed queue depth.

Every input and resolution must pass. If the control repeats or reverses, or the quality ranges are disjoint, follow the [extension and pointwise rules](crates/wmedia_bench/research/video/enc/protocols/tracks_protocol.md#quality-decisions). Retain all original points. When BD-rate remains undefined, each control point needs one measured wmedia point with all three metrics at least as high and at most 110% of the actual bitrate. Report pointwise passes separately. Measured losses above the limit, candidate defects and unresolved cases cannot pass.

On Apple M1 with the `mac-dev4` preset, quality passes on 37 of 39 Live and 36 of 39 Recording clips. Motorcycle and Zero AD still miss the speed target at some points. Against OpenH264, ZeroLatency with `mac-dev3` passed both speed and quality on 31 of 35 clips and on all seven continuous windows with four workers and four slices. See the [Mac results](crates/wmedia_bench/research/video/enc/mac/acceptance.md).

On Windows, the last Recording version measured on all 22 clips needs a median of 7.4% less bitrate than x264 medium at equal PSNR, 4.7% less at equal SSIM and 8.7% less at equal VMAF, and runs at least 10% faster on all 22 clips. That version used an earlier policy. Every platform now defaults to `mac-dev4`, so far checked on four Windows clips. Live passed quality on all four and Recording on three. ZeroLatency passed all four against OpenH264 2.6.0 under the earlier comparison. Desktop content misses it on SSIM. See the [Recording](crates/wmedia_bench/research/video/enc/windows/recording.md#在-windows-上打开-mac-dev4) and [Live and ZeroLatency](crates/wmedia_bench/research/video/enc/windows/live_and_zero_latency.md#在-windows-上打开-mac-dev4) results.

The [research notes](crates/wmedia_bench/research/README.md) explain which ideas were tried, what they achieved and which were rejected.

Around the encoder, the first release also provides what a complete application needs:

| Capability | Scope |
|---|---|
| Video decoding | Pure Rust software decoders for H.264, which shares its SIMD kernels with the encoder, and for VP8 and VP9 with transparency |
| Muxing / demuxing | Write MP4, fMP4, FLV and MPEG-TS. Read MP4/M4A, fMP4, MOV, MKV, WebM, MPEG-TS, FLV, WAVE, FLAC, MP3 and single-stream Ogg. The application handles IO. |
| Pixel processing | [CPU conversion and resizing](crates/wmedia_scale/README.md) between YUV420P, NV12, BGRA and RGBA with caller buffers or pooled frames. YUY2 and YUVA420P input to packed RGB |
| Audio | Resampling; Opus encoding and decoding; pure Rust AAC-LC encoding and decoding; optional [HE-AAC decoding](crates/wmedia_audio/README.md#decode-aac) with `he_aac_dec` |
| Hardware acceleration | NVENC encoding, D3D12 and D3D11 decoding of H.264, HEVC, VP9 and AV1, H.264 and AAC through Media Foundation (Windows), VideoToolbox (macOS), WebCodecs (browsers) |

### Supported platforms

| Platform | First release | SIMD |
|---|---|---|
| Windows x86_64 | ✅ | AVX2 |
| macOS aarch64 (Apple Silicon) | ✅ | NEON |
| WebAssembly (wasm32) | ✅ | simd128 |
| Linux, macOS x86_64, Android, iOS | Planned | — |

## Non-goals

Writing down what we will not do matters as much as writing down what we will:

- **We do not replicate FFmpeg's API.** Making migration from FFmpeg cheap is not a goal; designing APIs that fit Rust is. There are no `AVCodecContext`-style god structs and no string-typed options.
- **No filter graph.** wmedia provides composable components; how to connect them is up to you.
- **No supported command-line product.** The unpublished [wmedia CLI](crates/wmedia_cli/README.md) exercises the public library API for local visual tests. It reads supported video files through wmedia by default. Use `--input-backend wmedia` to disable the external fallback. Its interface may change at any time.
- **No network protocols.** RTMP, SRT, WebRTC, HLS and the like are outside wmedia's scope; they are better suited to independent projects built on top of wmedia.
- **No breadth of formats in the first release.** Software encoding covers 8-bit progressive H.264 in 4:2:0 only. HEVC and AV1 can be imported where the GPU decodes them. Interlaced video is out of scope. We would rather do a few formats really well than many formats that merely work.
- **No FFmpeg wrapping.** wmedia will never link or bundle FFmpeg, x264 or other (L)GPL libraries in any form.

## Design principles

- **Zero-copy**: `Packet` is built on `bytes::Bytes`; video frames come from a frame pool and are recycled automatically, so steady-state operation allocates nothing per frame.
- **Typed**: pixel formats live in the type system (`Frame<Yuv420p>`), configuration uses builders and enums, and invalid combinations are rejected when you build.
- **sans-IO**: muxers and demuxers deal only in bytes and never touch files or sockets, so the same code works for files, network streams and the browser.
- **Runtime-agnostic**: the core API is a synchronous send / receive model with no dependency on tokio or any async runtime, yet it fits easily into async code.
- **Injectable thread pools**: codecs never create global threads of their own; several encoders can share one thread pool.
- **Verifiable performance**: vectorizable DSP kernels use a common `fearless_simd` base across packages. Independent suites check correctness. Specializations must match the base bit for bit. Benchmarks track speed and quality.

See the [design document](DESIGN.md) for the architecture and trade-offs in detail.

## Roadmap

| Phase | Scope |
|---|---|
| P0 | Core types, H.264 bitstream writing, benchmark harness; an intra-only encoder |
| P1 | P-frames, motion estimation, rate control; MP4 / fMP4 / FLV muxing |
| [P2](DESIGN.md#101-p2-implementation-order-and-verification) | P2.1 scalar improvements → P2.2 coding tools → P2.3 profiling and DSP dispatch → P2.4 SIMD → P2.5 High profile → P2.6 per-mode baselines → P2.7 temporal allocation → P2.8 RDO → P2.9 prediction and GOP → P2.10 parallelism → P2.11 quantization → P2.12 acceptance |
| P3 | Validate integration with ChiyoCast; H.264 decoding, MP4/MOV import and pixel processing |
| P4 | Platform hardware backends, audio components, MKV/WebM and MPEG-TS integration, VP8 and VP9 decoding |
| P5 | Recording tuning and psy-rd |

ChiyoCast is the first real-world application we use to validate the design. The first release aims to cover everything ChiyoCast needs to remove FFmpeg.

## Special thanks

Parts of wmedia are based on or inspired by these open-source projects. Thank you to everyone who built them.

| Project | License | What wmedia takes from it |
|---|---|---|
| [OpenH264](https://github.com/cisco/openh264) (Cisco) | [BSD-2-Clause](crates/wmedia_h264_enc/LICENSE-OpenH264) | [CABAC tables](crates/wmedia_h264/LICENSE-OpenH264); motion search candidates and partition screening, rewritten in Rust |
| [libavc](https://android.googlesource.com/platform/external/libavc) (Ittiam, Android Open Source Project) | [Apache-2.0](crates/wmedia_h264/LICENSE-libavc) | Initial CABAC states of P and B slices |
| [libxaac](https://github.com/ittiam-systems/libxaac) (Ittiam, Android Open Source Project) | [Apache-2.0](crates/wmedia_audio/LICENSE-libxaac) | AAC tables, the psychoacoustic model and the HE-AAC tools, rewritten in Rust |
| [libvpx](https://chromium.googlesource.com/webm/libvpx) (WebM Project) | [BSD-3-Clause](crates/wmedia_vpx_dec/LICENSE-libvpx) | VP8 and VP9 tables, transforms, loop filters and the decoding process, rewritten in Rust |
| [mp3dec](https://github.com/raphlinus/mp3dec) | [MIT](crates/wmedia_audio_file/LICENSE-mp3dec) | MP3 tables, bit reader, transforms and synthesis |
| [mp4-rust](https://github.com/alfg/mp4-rust) | [MIT](crates/wmedia_format/LICENSE-mp4-rust) | MP4 boxes, sample tables and fragment parsing |
| [matroska-demuxer](https://github.com/hasenbanck/matroska-demuxer) | [MIT](crates/wmedia_format/LICENSE-matroska-demuxer) | Matroska and WebM elements, blocks and lacing |
| [mpeg2](https://github.com/Streetblock/mpeg2-rs) | [MIT](crates/wmedia_format/LICENSE-mpeg2) | MPEG-TS synchronization, tables, PES and timestamps |
| [nv-codec-headers](https://github.com/FFmpeg/nv-codec-headers) (NVIDIA, FFmpeg) | [MIT](crates/wmedia_hw/LICENSE-nv-codec-headers) | Declarations of the NVENC interface, translated to Rust |
| [kodecs-opus and libopus](crates/wmedia_opus/NOTICE) | BSD-3-Clause | Opus algorithms and tables in the codec and [DSP kernels](crates/wmedia_dsp/NOTICE) |
| [rusty_h264](https://github.com/remade-with-rust/rusty_h264) | BSD-2-Clause | Ideas for verifying encoder optimizations and testing screen scrolling |
| [rav1e](https://github.com/xiph/rav1e) | BSD-2-Clause | Ideas for organizing DSP dispatch and lookahead |

The [design document](DESIGN.md#9-reference-projects) lists every reference and how it may be used. This list says thanks and does not replace the license files. Keep the linked notices when you distribute wmedia in source or binary form.

## License and intellectual property

wmedia is released under the [Apache-2.0](LICENSE) license. Unless you explicitly state otherwise, any contribution you submit to this project is licensed under Apache-2.0.

To keep its licensing clean, wmedia follows a **clean-room** policy:

- We do not read or port source code from GPL / LGPL projects such as x264 and FFmpeg. Implementations are based on public specifications such as those of the ITU-T, published papers, and projects under compatible licenses.
- x264 and FFmpeg appear only as external programs in tests and benchmarks, for comparison. They are never linked or distributed.
- The H.264 crates include CABAC tables from OpenH264, and the encoder also Rust adaptations of its motion search. Include [Cisco’s BSD-2-Clause notices, terms and disclaimers](crates/wmedia_h264/LICENSE-OpenH264) in source and binary distributions.
- Other CABAC states come from libavc. Include [its Apache-2.0 notice](crates/wmedia_h264/LICENSE-libavc) as well.
- The AAC encoder and decoder include numeric tables and Rust adaptations from libxaac. Include [its Apache-2.0 notice](crates/wmedia_audio/LICENSE-libxaac) as well.
- Retain the [DSP libvpx notice](crates/wmedia_dsp/LICENSE-libvpx) when distributing the DSP crate.
- Retain the mp3dec MIT notice in the [audio file decoder](crates/wmedia_audio_file/LICENSE-mp3dec) and the [DSP synthesis kernels](crates/wmedia_dsp/LICENSE-mp3dec).
- For the container readers, include the MIT notices for [mp4-rust](crates/wmedia_format/LICENSE-mp4-rust), [matroska-demuxer](crates/wmedia_format/LICENSE-matroska-demuxer) and [mpeg2](crates/wmedia_format/LICENSE-mpeg2).
- The NVENC adapter includes declarations translated from nv-codec-headers. Include [its MIT notice](crates/wmedia_hw/LICENSE-nv-codec-headers) as well.
- For binaries that include the Opus codec, distribute the [BSD-3-Clause terms](crates/wmedia_opus/LICENSE-Opus) and [notices](crates/wmedia_opus/NOTICE) with them.
- Every dependency must use a license compatible with Apache-2.0, enforced in CI by `cargo-deny`.

**On patents**: media coding standards such as H.264, AAC and HEVC may be covered by patents. wmedia's license covers the copyright in its code only and grants no license to any third-party patent. Assess the patent risk in your jurisdiction before shipping a product that uses wmedia. Every codec has [a feature of its own](crates/wmedia/README.md#features) and is off by default.

## Contributing

Issues and pull requests are welcome. Please discuss larger changes in an issue first. Follow the [contribution guide](CONTRIBUTING.md) to work on a branch in your fork, run CI and open a pull request against `main`.

### AI usage and human in the loop

wmedia does not object to AI-assisted programming, but we do not accept pull requests generated purely by AI with no one accountable for them:

- Every pull request must be fully reviewed by a real person who takes responsibility for its contents. Submitters must be able to explain and maintain every line they submit.
- The clean-room policy applies to AI-generated code too: if you cannot be sure that AI-generated code does not derive from a GPL / LGPL project, do not submit it.
- Performance changes must come with benchmark results, not an AI's "theoretical analysis".

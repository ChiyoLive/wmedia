# wmedia Design Document

English | [简体中文](DESIGN.zh.md)

> Design draft v1. P2.8–P2.11 include opt-in RDO, prediction, concurrency and coefficient experiments. All three targets and P2.4.2–P2.4.4 remain open.
> License: Apache-2.0
> Naming convention: crate, module and file names always use underscores `_`, never hyphens `-`.

## 1. Positioning and goals

wmedia is a pure Rust audio and video processing ecosystem. Its goal is to provide FFmpeg-class capabilities entirely within the Rust ecosystem: encoding and decoding, muxing and demuxing, pixel and audio processing, and platform hardware acceleration.

wmedia is independent. The [README](README.md) defines release scope. The native and browser apps in `chiyocast_universal` are the first integration reference. Use `chiyocast_desktop` for historical cases and regression tests. Shipping wmedia and removing FFmpeg from ChiyoCast have separate acceptance criteria.

**Ecosystem acceptance criterion.** A third party can implement a codec in an independent crate with `wmedia_core` as its only wmedia dependency and connect it through public APIs to components that support the format. New container mappings can ship independently. The library has no dependency on ChiyoCast's project model, clocks, networking or renderer.

### 1.1 Core deliverable of the first release

**A pure Rust H.264 software encoder targeting x264 and OpenH264 speed and compression efficiency by mode.**

The software path covers missing hardware, driver initialization failure and use cases requiring repeatable encoding. Exercise backends with common inputs and acceptance criteria.

### 1.2 Supporting capabilities in the first release

Use an end-to-end media workflow to test how the components compose.

- H.264 decoding (WebRTC/SRT subscriptions, imported videos)
- MP4 / fMP4 / FLV muxing, MP4/MOV demuxing
- Pixel format conversion and scaling (yuv420p / nv12 / bgra / rgba)
- Audio resampling, Opus encoding and decoding, platform AAC encoding and AAC decoder integration (§8.2)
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
- No supported command-line product. The unpublished [test CLI](crates/wmedia_cli/README.md) is a local consumer of the public API.
- No network protocols (RTMP, SRT, WebRTC, HLS, etc.); they can become independent crates in the future.
- No video encoders other than H.264; no interlaced video, 10-bit, or 4:2:2/4:4:4.
- No MKV/WebM, VP8/VP9/AV1 or similar formats (chiyocast tells the user, or keeps a fallback, when it meets them).

## 2. License and intellectual property constraints

wmedia is released under **Apache-2.0**, therefore:

| Source license | As a dependency | Referencing / porting code |
|---|---|---|
| MIT / Apache-2.0 / BSD | ✅ | ✅ (keep copyright notices) |
| Unicode-3.0 | ✅ | ✅ (retain the copyright and permission notice with copies or in accompanying documentation) |
| MPL-2.0 (e.g. Symphonia, mp4parse) | ✅ | ⚠️ File-level copyleft; as a rule, borrow the design only |
| LGPL / GPL / AGPL (FFmpeg, x264, GStreamer core, scuffle's executables) | ❌ | ❌ Only as black-box references in tests |

Rules:

1. **Do not read or port x264 / FFmpeg source code** to implement codecs. Implementations are based on the ITU-T H.264 specification, published papers, and the BSD-licensed openh264.
2. x264 and FFmpeg appear only in **benchmarks and tests**, invoked as external executables; never linked or distributed.
3. Check the LICENSE file of every dependency before adding it, and enforce a license allowlist in `deny.toml` (cargo-deny). Use the same allowlist in `deny-dev.toml` to audit the graph including tests and benchmarks.
4. **H.264 patents**: patent liability for a self-developed software encoder must be assessed specifically before the first public release (some patents have expired, some are still in force). This document is not legal advice.

## 3. Overall architecture

The Rust 2024 Cargo workspace exposes `wmedia_core` by default through the `wmedia` facade. Enable other modules by feature, for example `format` or `h264_enc`. Default software implementations stay pure Rust. Platform APIs and native third-party libraries require separate opt-ins. No path links or bundles FFmpeg or x264.

Core contracts, CPU pools, time conversion, H.264 encoding with scalar and NEON kernels, [muxing](crates/wmedia_format/README.md) and the [benchmark harness](crates/wmedia_bench/README.md) are implemented. The P0 intra-only constructor remains available. P1 live encoding uses Constrained Baseline, one CAVLC slice, one short-term reference, 16×16 full-pel search, P_Skip and in-loop deblocking. Rate control includes fixed QP, an initial spatial-activity CRF heuristic and CBR/VBV refilled at the nominal frame interval. Retry over-budget pictures at higher QP and return the input if they still cannot fit. No HRD signalling or wall-clock rate guarantee is provided.

P2.2 exposes `CodingTools` through `H264Encoder::with_tools`. The original `live` constructor keeps the integer-motion CAVLC control. Selecting CABAC sets up a Main profile stream before publishing the descriptor. Subpixel search, mode decisions and variance AQ are independently selectable. The [single-threaded scalar measurements](crates/wmedia_bench/results/p22_review.md) track bitrate, quality and compute cost. The [Apple Silicon comparison](crates/wmedia_bench/results/batch_review.md) uses `H264Encoder::high` with CABAC, adaptive 4×4 and 8×8 luma transforms and independent row slices. Each frame commits only after all slices fit the VBV budget. There is no inter-frame queue. Frame parallelism and real-time acceptance remain open.

Arrows point from consumers to dependencies. The diagram expands optional facade components. The application supplies third-party adapters.

```mermaid
flowchart TD
    app["Application"] --> facade["wmedia"]
    facade --> enc["wmedia_h264_enc / wmedia_h264_dec"]
    facade --> scale["wmedia_scale"]
    facade --> fmt["wmedia_format"]
    facade --> back["wmedia_audio / wmedia_hw"]
    enc --> syntax["wmedia_h264"]
    enc --> dsp["wmedia_dsp"]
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
| `wmedia_h264` | H.264 bitstream reading and writing (bit reader/writer, Exp-Golomb), NAL, SPS/PPS/slice header, Annex B ↔ AVCC, `avcC`, CAVLC/CABAC tables | core |
| `wmedia_h264_enc` | H.264 software encoder | core, dsp, h264 |
| `wmedia_h264_dec` | H.264 software decoder | core, dsp, h264 |
| `wmedia_format` | sans-IO containers and independent mappings for MP4, fMP4, FLV and later MPEG-TS | core, h264 |
| `wmedia_scale` | Pixel format conversion and scaling | core, dsp |
| `wmedia_audio` | Resampling; adapters for Opus and platform AAC | core |
| `wmedia_hw` | Platform hardware backends: VideoToolbox, Media Foundation, WebCodecs | core |
| `wmedia` | Feature-gated facade | core, other components optional |
| `wmedia_bench` | Benchmark and quality harness against OpenH264, x264 and FFmpeg (not published) | core, h264, h264_enc |

The [downstream test crate](tests/external_codec) depends only on core. The [interoperability test](crates/wmedia_format/tests/interop.rs) writes synthetic samples to MP4 and fMP4 using an external mapping and checks retries, configuration changes and shared snapshots. The [recording test](crates/wmedia_format/tests/recording.rs) uses real H.264 and prepared AAC-LC for late joins, cancellation, audio offsets, configuration rejection and independent stopping (§11.2). It also checks playback of complete fragments after truncation.

## 4. H.264 software encoder (`wmedia_h264_enc`)

### 4.1 Measurable target

**Live is the design priority.** Preserve quality at lower bitrates within CPU, memory and latency budgets. Interactive calling does not dictate streaming latency. Three modes share one engine, each with one fixed reference.

| Mode | Reference | Frame policy | Max GOP |
|---|---|---|---|
| ZeroLatency | OpenH264 2.7.0, real-time camera, medium complexity, Constrained Baseline, bitrate control | Immediate output, no lookahead or reordering | 2 s |
| Live | x264 veryfast, High, VBV constrained | Match the 10-frame lookahead. Packet delay in frames must stay within the matching x264 veryfast run, including reordering | 2 s |
| Recording | x264 medium, High, CRF | Match the 40-frame lookahead. Report longer windows separately as experiments | 4 s |

Compute the maximum IDR spacing from the exact input rate and round down to a whole frame. At 60 fps the streaming modes allow 120 frames and Recording allows 240. Scene changes can trigger earlier IDRs.

The [protocol](crates/wmedia_bench/results/tracks_protocol.md) covers 8-bit 4:2:0 at 720p60 and 1080p60. Compare on the same machine with all available CPUs. Leave x264 threading on auto. OpenH264 uses automatic threading with four fixed slices. At every operating point, median throughput must reach at least 90% of the reference in each run. Report absolute fps separately. Require PSNR, SSIM in dB and VMAF BD-rate each at most +10% per clip using measured rates. Also report CPU time per input second, peak memory, energy where available and observed queue depth.

Use the [locked public corpus](crates/wmedia_bench/datasets/README.md) to check whether improvements generalize. Keep related content in one split. Tune on development inputs and track regressions on the fixed clips. A missing point fails its curve, including when the encoder exhausts its VBV budget. A faster result on one input cannot offset a miss on another.

Every input and resolution must pass. If the control repeats or reverses, or the quality ranges are disjoint, follow the [extension and pointwise rules](crates/wmedia_bench/results/tracks_protocol.md#quality-decisions). Retain all original points. When BD-rate remains undefined, each control point needs one measured wmedia point with all three metrics at least as high and at most 110% of the actual bitrate. Report pointwise passes separately. Measured losses above the limit, candidate defects and unresolved cases cannot pass.

The [two- and four-second baseline on Apple M1](crates/wmedia_bench/results/diagnostics/gop.md) keeps the original 35 clips separate from seven continuous 16-second excerpts of existing works. In ZeroLatency, Live and Recording order, the four-worker, four-slice CLI configuration passed all checks on 27, 15 and 9 original clips and on 6, 4 and 0 continuous clips. Eight workers and eight slices passed on 28, 19 and 6 originals and on 6, 2 and 0 continuous clips. Both schedules met the speed target on every continuous point. In Recording, all seven continuous windows exceeded the SSIM BD-rate limit. Validation and final test inputs stayed closed.

The [five ZeroLatency reruns](crates/wmedia_bench/results/diagnostics/pointwise.md) passed pointwise. With the other baseline rows unchanged, joint passes reach 31/35 at 4×4 and 32/35 at 8×8 on the original set, plus 7/7 on the continuous windows for both schedules.

The [fixed 60-frame comparison on Apple M1](crates/wmedia_bench/results/diagnostics/machine.md) covers 31 regression and development clips plus four motion clips. With [automatic threading on the controls](crates/wmedia_bench/results/diagnostics/threads.md), the CLI configuration of four workers and four slices passed all checks on 30/35 ZeroLatency, 15/35 Live and 9/35 Recording clips. Eight workers and eight slices passed on 30, 20 and 6. Both schedules passed all Live delay checks and every Recording speed check. Earlier results below use their original thread settings and acceptance rules.

The [mac-dev2 runs on Apple M1](crates/wmedia_bench/results/diagnostics/dev2.md) passed both gates on 27/31 ZeroLatency, 20/31 Live and 2/31 Recording clips, up from [23, 18 and 2](crates/wmedia_bench/results/diagnostics/m1.md). Two ZeroLatency clips missed speed and two OpenH264 curves had duplicate streams. All 11 Live quality failures missed SSIM. Median Recording SSIM BD-rate fell from +30.51% to +26.80%. On four additional motion clips the counts were 0, 1 and 0. A [single-thread I/P comparison](crates/wmedia_bench/results/diagnostics/ip-results.md) isolates coding and rate control. These comparisons used only regression and development inputs.

The [mac-v1 study](crates/wmedia_bench/results/freeze1/README.md) extended ZeroLatency and Live to the locked rates and frame counts. Each passed all six original clips and 11 of 21 development clips. On [eight validation sources](crates/wmedia_bench/results/freeze1/validation/README.md) ZeroLatency passed two and both Live presets passed one each. ZeroLatency exhausted buffer credit on five points. Live had complete encodes but only one passing quality curve. The validation comparison is complete. Keep all six final test inputs sealed until Recording iteration is complete. The [Recording development baseline](crates/wmedia_bench/results/development/README.md) remains separate.

The [Apple M1 track summary and R23 measurements](crates/wmedia_bench/results/r23/README.md) compare complete fixed sweeps through R23. ZeroLatency, Live and Recording pass all speed and quality checks on six, four and zero of six clips respectively. R23 writes CABAC output in 32-bit words and preserves all 88 stream hashes. With R22 Live settings, CDEF Dance at 16 Mbps reached 100.243% and 100.415% of x264 throughput in two targeted runs.

The [R24 Live experiment](crates/wmedia_bench/results/r24/README.md) measures RMS prediction error per 8×8 quadrant on B pictures and their future P anchors. Camera SSIM BD-rate fell to +9.852% and +9.835%. All six fixed quality curves and 24 initial speed points passed on Apple M1. The camera720 repeat at 8 Mbps reached only 91.909% of x264 throughput. Five of six fixed clips and one of four selected development clips passed every measured gate. The option remains off by default.

The [R25 Live measurements](crates/wmedia_bench/results/r25/README.md) reduce motion search and the single B picture offset at fine QPs. The separate Apple M1 candidates pass both speed and quality on six of six fixed inputs for ZeroLatency (R15), six for Live (R25) and none for Recording (R20). Live passed all 24 speed points and 12 repeats. Only EXVS passed all checks among four selected development clips. CDEF Dance at 4 Mbps reached 94.433% and 96.162% of x264 speed. The first miss stands.

On Apple M1 the frozen development baseline at `7216b5f` meets both speed checks at 46/84 Live points and 72/84 Recording points. Requiring all four points and all three quality metrics leaves 2/21 sources in Live and 1/21 in Recording.

The [motion and allocation trials](crates/wmedia_bench/results/motion/README.md) include a ZeroLatency configuration that meets all three quality limits on the six fixed inputs and the throughput limits on both screen inputs. Camera and game throughput remain below target. These experimental settings remain opt-in.

H.264 development follows two branches. `codex/h264-macos` owns product implementation and acceptance on macOS. `research/gte-h264` can redesign the encoder to study shared information and tensor geometry directly from source video. Port individual improvements after independent measurements confirm their benefit. See the [branch plan and transfer process](crates/wmedia_h264_enc/RESEARCH.md#branch-plan). The product acceptance criteria in this section remain unchanged.

On the [fixed buffered comparison](crates/wmedia_bench/results/buffered/README.md), Live passed 18 of 24 speed points and three of six quality curves. Only the two screen clips met both requirements across the ladder. Recording passed 21 speed points. All six Recording curves exceeded the SSIM limit.

The [R7 measurements](crates/wmedia_bench/results/r7/README.md) on Apple Silicon use the same fixed settings after optimizing entropy coding, chroma prediction and the 8×8 transform. All streams stayed identical. With background load checks, ZeroLatency, Live and Recording passed 9, 23 and 24 of 24 speed points respectively. Two of nine independently repeated points changed classification. Borderline results remain provisional.

The [Live motion experiment](crates/wmedia_bench/results/r8/README.md) retains the unrounded motion predictor and compares P_Skip with the coded candidate at macroblock QP 36 and above. Three of six fixed clips still pass all quality checks. Combined with the earlier buffered settings, this candidate encoded all 84 original development points. Quality passes rose from 7/21 in the historical baseline to 9/21. All twelve remaining inputs exceeded +10% SSIM BD-rate. The settings are opt-in and require separate throughput measurements.

The [R9 fixed sweep](crates/wmedia_bench/results/r9/README.md) uses one release binary on Apple M1. Live and Recording enable quarter-sample refinement and disposable B-picture deblocking. Live also adjusts AQ by contrast. ZeroLatency, Live and Recording passed 6, 4 and 0 quality curves and initially passed 9, 22 and 24 speed points respectively. Live game1080 at 16 Mbps fell to 94.585% of reference speed on repeat. Only the two screen clips retained all passes in ZeroLatency and Live. With the NEON 8×8 inverse transform the slowest Recording point exceeded 60 fps twice, while all six clips still missed the SSIM limit. These opt-in configurations remain experimental.

The [R10 slice balancing experiment](crates/wmedia_bench/results/r10/README.md) uses IDR luma texture to distribute macroblock rows across four slices with four workers. On Apple M1, Live passed 23/24 fixed speed points. Both game and both screen inputs met every speed and quality requirement. Camera SSIM BD-rate remained at +27.72% and +29.54%. Camera720 also missed the 8 Mbps speed requirement. ZeroLatency passed 11/24 speed points and retained all six quality passes, with higher game p99 latency. The policy is opt-in. Recording retains the R9 configuration.

The [R11 chroma filter](crates/wmedia_bench/results/r11/README.md) batches eight lines per edge. All 88 stream hashes matched. Two Apple M1 trials at six selected points kept Live camera720 at 8 Mbps below the speed target at 93.63% and 94.17% of x264 veryfast. Recording camera1080 at CRF 22 reached 62.40 and 61.90 fps.

The [R12 temporal direct experiment](crates/wmedia_bench/results/r12/README.md) derives disposable B motion from the following anchor. On Apple M1 the Live camera SSIM penalties fell to +18.96% and +23.81%. Live retained 4/6 fixed quality passes and 23/24 speed passes. At 8 Mbps camera720 reached 94.28% and 94.12% of x264 veryfast. Recording improved on camera clips and regressed on games. Temporal direct remains opt-in.

The [R13 throughput comparison](crates/wmedia_bench/results/r13/README.md) checks whole-block chroma prediction, NEON luma interpolation and residual handling on Apple M1. All 88 candidate hashes matched. ZeroLatency, Live and Recording passed 13, 24 and 24 of the 24 fixed speed points respectively. All 30 repeat decisions held across fixed and selected development inputs. On the six fixed clips, 2, 4 and 0 passed both quality and speed.

The [R14 ZeroLatency comparison](crates/wmedia_bench/results/r14/README.md) adjusts CAVLC search effort by slice QP and filters full luma edges. The Apple M1 fixed sweep passed all six quality curves and 20/24 speed points. Repeating all 16 camera and game points changed two decisions, leaving 19/24 consistent passes. Both screens and the 1080p camera met all requirements on this set. Camera1080 SSIM BD-rate reached +9.778%. The search policy is opt-in.

The [R15 comparison](crates/wmedia_bench/results/r15/README.md) keeps chroma in byte rows and reuses motion search scores. All 88 streams matched the verified candidates. On Apple M1, all three configurations passed 24/24 fixed speed points. ZeroLatency passed all six clips in two full sweeps. Live passed four clips and missed SSIM on both cameras. Recording missed SSIM on all six. These results apply to the explicit benchmark configurations. Windows runtime verification remains open.

The [R16 Live experiment](crates/wmedia_bench/results/r16/README.md) shortens prediction intervals and adjusts bit allocation during abrupt motion. Apple M1 retained 24/24 fixed speed passes, 4/6 fixed quality passes and 10/21 development quality passes. Zero AD SSIM BD-rate fell from +51.99% to +27.53%, but at 2 Mbps throughput reached only 84.97% and 86.14% of x264 in two trials. The option defaults to off.

The [R17 Live experiment](crates/wmedia_bench/results/r17/README.md) relaxes the stationary-band test during sustained stills at 65% buffer credit or less. Three of 109 streams changed from R16. Zero AD at 2 Mbps reached 110.72% and 112.10% of x264 speed on Apple M1. All 24 fixed and 16 selected development speed points passed. Quality still passes on 4/6 fixed and 2/4 selected clips, with 10/21 quality passes on the full development set. The option defaults to off.

The [R18 intra prediction experiment](crates/wmedia_bench/results/r18/README.md) scores directions using 4×4 and 8×8 Hadamard transforms. Live camera SSIM BD-rate improved to +17.589% and +22.091%, still above +10%. All 40 Live speed points and 18 repeats passed on Apple M1. Fixed quality passes remained at 4/6 for Live and 0/6 for Recording. Both Recording screen clips regressed on SSIM and VMAF. The option defaults to off.

The [R19 two-reference experiment](crates/wmedia_bench/results/r19/README.md) separates the older P reference search threshold from the intra decision. Recording improved all 18 fixed quality measures, including game720 SSIM BD-rate from +42.958% to +39.637%. No clip passes all three quality limits. On Apple M1, Recording passed all 24 speed points and 9 repeats. Live retained R18 because CDEF Dance at 16 Mbps fell below 95% of x264 speed twice.

The [R20 B direct prediction experiment](crates/wmedia_bench/results/r20/README.md) selects the slice prediction rule using local motion coverage and checks the spatial prediction separately. Both Recording camera clips now meet the VMAF limit, with camera720 moving from +12.045% to +9.481%. All six fixed SSIM curves remain above +10%. Apple M1 passed all 40 fixed and selected development speed points and 13 repeats. Ananta regressed on all three quality measures. Live retained R18.

The [R21 Live search experiment](crates/wmedia_bench/results/r21/README.md) tightens early exits for P pictures serving as future B-group anchors at slice QP 34 and above. Camera SSIM BD-rate fell to +15.652% at 720p and +19.832% at 1080p. Four of six fixed clips pass. All 40 fixed and selected development speed points and 20 repeats passed on Apple M1. Applying the change to every P picture failed both speed runs on Zero AD at 2 Mbps.

The [R22 Live experiment](crates/wmedia_bench/results/r22/README.md) allocates more bits to disposable midpoint B pictures. Camera SSIM BD-rate fell to +14.529% and +16.711%. Four of six fixed clips passed. On Apple M1, CDEF Dance at 16 Mbps reached 97.024% of x264 throughput on the first run and 94.961% on repeat. The option stays off and R21 remains the Live baseline.

Measurement requirements:

- A fixed set of test sequences (game footage, webcam portraits, screen/text content — covering the main live streaming scenarios).
- At least 4 bitrate points per sequence, producing fps and BD-rate curves.
- Must be tested on both Windows x86_64 (AVX2) and Apple Silicon (NEON) machines.
- The harness is built in the first week (see §10 P0), so that every PR shows its effect on speed and quality.

Pin the reference binary, command, input hashes, GOP, VBV, thread budget, timing window and repetitions. In P2, publish the speed tolerance, candidate selection, aggregation and pass rules for all three metrics, quality interval and interpolation method before comparisons. Extend disjoint quality ranges before applying §4.1. Report p95/p99 submission latency, deadline misses, in-flight frames, forced IDR spikes, bitrate convergence and concurrent load on a shared pool separately.

The [P0 measurements](crates/wmedia_bench/results/README.md) compare two intra-only modes and report observed throughput and quality curves without speed matching. [P1 measurements](crates/wmedia_bench/results/README.md#p1-inter-prediction) enable inter prediction and filtering. Matched-speed tests on real footage are still needed.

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

[P2.6 implementation and validation](crates/wmedia_bench/results/tracks_review.md) cover `EncodingMode`. Constructors default to `ZeroLatency`. Choose a mode with `set_encoding_mode`. Live and Recording hold at most 11 and 41 inputs respectively. Both default to display-order IDR/P. High sessions can enable [adaptive B pictures](crates/wmedia_h264_enc/README.md#adaptive-b-pictures) with `set_b_frames(true)` before sharing the stream description. This uses two short-term references, explicit display order and at most one reordered picture. Skip pairing across cuts, flashes, control boundaries and periods of tight buffer credit. A non-reference P picture preserves the pre-flash anchor. The preset enum remains planned.

The [M1 B-picture comparison](crates/wmedia_bench/results/b_review.md) keeps the original x264 references and reports the optional path separately. Each 16×16 block compares list 0, list 1 and their average. Motion cost includes the vector differences and the prediction direction, with a preference for spatial direct motion when errors are close. Each slice allocates a third picture when it first needs to preserve an older anchor. Subsequent groups reuse that storage. On 1080p game recording the SSIM gap narrowed while VMAF regressed, so IDR/P remains the default.

[High P-picture search](crates/wmedia_bench/results/anchor_review.md) uses neighbouring motion from the current picture and the previous reference to initialize the search. A partition can reuse a candidate that lost on the whole block. This preserves the syntax predictor and queue bounds. Keep the B comparison separate from the default acceptance results.

[P2.7 temporal allocation](crates/wmedia_bench/results/tree_review.md) is opt-in via `set_mb_tree(true)` after selecting Live or Recording with variance AQ and ABR, CBR or CRF. A quarter-resolution luma search estimates how much independent coding cost is saved by prediction. The encoder propagates that saving backwards along motion paths, accounts for detail already supplied by the preceding picture and combines the resulting QP reduction with spatial AQ. It preserves differences in mean importance between pictures. A batch covers the first quarter of the available future span, rounded up. Cuts, IDRs and rate changes bound propagation. The queue depth stays fixed. The first model uses adjacent display pictures, including when B pictures are enabled. Only references receive temporal offsets. This estimate still applies beyond the scheduled group.

[P2.8 layered RDO](crates/wmedia_bench/results/rdo_review.md) is opt-in via `set_rdo(true)` on High sessions with mode decision and Live or Recording buffering. SAD and SATD shortlist predictors and partitions. Close candidates compete on visible reconstructed YUV squared error and fractional CABAC cost. Trials read committed neighbours and overwrite only the current macroblock, rolling back the bitstream and entropy state on rejection. Recording also compares transform sizes for expensive whole-block inter predictions.

In P2.9, `set_directional_intra(true)` adds six directions each for Intra4×4 and Intra8×8. RDO considers Intra16×16 on smooth regions. The [P-picture experiments](crates/wmedia_bench/results/anchor_rdo_review.md) extend the residual correlation test to simple and partitioned predictions under RDO. With AQ enabled, P blocks retain the last signalled QP for one-step changes. When RDO and B pictures are enabled, coded B macroblocks can use spatial Direct if inferred motion matches. IDR/P remains the default. Use `set_max_b_frames` to allow zero to three consecutive disposable B pictures. Each group encodes one future anchor early and then emits the B pictures in display order.

[Two-reference and cross-picture decisions](crates/wmedia_bench/results/dual_review.md) use the two short-term slots already advertised for reordered streams. In reordered Recording RDO, a whole-block prediction from the older anchor can challenge the recent prediction on reconstructed distortion and CABAC cost including reference signalling. Both anchors survive the last B picture. Each slice lazily allocates a fourth picture when both references and the last successful output need protection. IDR resets reference eligibility. Retries do not rotate references. Input limits remain 11 and 41, with an initial DTS lead of one nominal frame.

In reordered RDO a preview difference above 8 from an IDR to its first successor marks a moving GOP, subject to scene, IDR and rate boundaries. Live ABR lowers that IDR's QP by three and permits small-motion pairing with at least half the buffer credit and controller QP at most 40. In a quiet GOP, a non-flash P picture with preview distance at most one can use static band detection in multi-slice Live. Each skip still checks all three planes. Recording CRF lowers a moving IDR's QP by five and alternates the quality of paired P anchors. With temporal AQ and a B limit above one, Recording CRF uses dynamic programming to compare group costs over at most 12 frames.

[Decision policies and measurements](crates/wmedia_bench/results/policy_review.md) separate P reference depth from B reordering. High sessions can select `Auto`, `One` or `Two` with `set_p_references`. By default only reordered Recording RDO searches both references. `Two` can advertise two short-term slots even with display-order output and no B pictures. Obtain the stream snapshot after configuring capacity and reordering. Changing search costs, RDO or timing budgets preserves that snapshot.

The decoded picture buffer (DPB) identifies two anchors by display position within a GOP. Slices own the pixels. Only a complete picture accepted by VBV can advance the slots. Lookahead, encoding and temporal AQ share the scheduled B group. Optional `b_dependency_strength` adds protection to the future P anchor based on B matches against the reconstructed past and the future source. The default is zero. By default B pictures remain disposable.

Group empirical weights in the H.264-specific `Tuning` API and preserve measured defaults. The encoder enforces syntax, memory and timestamp constraints. Replace the policy atomically before input or after reset. Prioritize game motion for Live experiments and check camera and desktop independently. Optional `Tuning::live_game()` slightly increases zero-motion cost. On native platforms `set_live_search_budget` uses elapsed receive time per emitted picture to adjust subsequent search depth while preserving match and partition thresholds. This is off by default. Enabling it makes output sensitive to machine load.

The [B-picture offset trials](crates/wmedia_bench/results/policy_review.md) found no consistent benefit from alternating offsets by P anchor parity. Use `qp.disposable_b` for all disposable B pictures and `qp.outer_b_delta` for the two outer positions in a three-B group. The reference midpoint retains its own offset. ZeroLatency keeps fixed slice boundaries because the [adaptive split](crates/wmedia_bench/results/motion/README.md#zerolatency-slice-balancing) did not repeat its throughput gains.

[Partition, hierarchy and concurrency trials](crates/wmedia_bench/results/partition_review.md) retain all three acceptance targets. B defaults to 16×16. Setting `b_prediction.partition_cost` adds 16×8, 8×16 and 8×8. Each partition reuses the two whole-block motion winners and selects forward, backward or averaged prediction. P already supports 16×16 through 8×8. With `motion.subpartition_cost`, High RDO can challenge the coarse choice with 8×4, 4×8 and 4×4 partitions. RDO compares reconstructed YUV distortion and CABAC cost for the whole macroblock. Both options default to off.

[Long vertical motion](crates/wmedia_bench/results/scroll_review.md) is opt-in for High via `motion.scroll`. Buffered sessions detect common vertical translations between adjacent inputs before reserving extra reference rows. Live can also recognize a still window. The P search validates strip hints against reconstructed pixels and caps local effort only in quiet bands or when neighbouring strips agree. The reference extends into at most one neighbouring slice on each side. Lookahead depth, ownership and packet timing stay unchanged.

An optional [P-picture intra probe](crates/wmedia_bench/results/intra_probe_review.md) uses the ratio of frame change to local spatial detail to activate a cheaper intra comparison in High RDO. Above the low-QP guard, it prices the SATD around four local means against the inter winner. Only reconstructed neighbours supply the final prediction. `motion.intra_probe` controls the bit price, edge threshold and activation thresholds. The probe stays off by default.

The opt-in [Live motion policies](crates/wmedia_bench/results/cadence_review.md) reuse the existing ten-frame lookahead. `motion.intra_probe.cadence_min_change` lets two motion transitions each followed by a near-repeat activate the P-picture probe. Every input still receives its own coding decision. In Live ABR with High RDO, `live_startup` reserves credit for sustained motion by raising the first nominal QP before temporary IDR offsets. Count large changes relative to local detail or followed by immediate reuse. Stop at scene cuts, IDRs and bitrate changes. Later IDRs retain normal feedback. With `repeat_feedback`, the controller can compare a changing P and its near-repeat to a combined goal. Each packet must fit its own VBV credit before its refill. A pair cannot span a cut, IDR, rate change or reordered group. All three options default to off and preserve the decoder contract and queue bound.

Buffered High sessions may call `set_b_pyramid(true)` after `set_max_b_frames(3)`. Full groups encode P4, reference B2, B1, B3. Short groups remain flat. The SPS advertises four short-term reference slots and two frames of reordering. The encoder allocates one extra midpoint picture on demand. P prediction lists skip intervening B references. Only P anchors advance the alternating P quantizer policy. With temporal AQ and B dependency analysis, propagate both leaves to the midpoint before crediting the future P anchor for its descendants. More distant groups still use display-order estimates.

Reordered sessions require strictly increasing rescaled PTS. Flat groups start DTS one nominal period early. Pyramids reserve two initial decode slots even on short tails. Subsequent decode slots use input PTS in order, preserving capture gaps. Packets arrive in decode order. MP4, fMP4 and FLV carry nonnegative presentation offsets, with audio measured from the same decode epoch. A consumer joins on an IDR and discards earlier audio by presentation time.

Native Rayon sessions have two independent opt-in policies on the application pool. `set_parallel_lookahead` overlaps analysis of the newest input with encoding only when the current decision is independent of that analysis. `set_parallel_b_frames` can encode two disposable B pictures sharing committed references, using one extra work picture and slice output. Recheck QP and VBV in decode order and encode again when necessary. Timing feedback disables both policies. All tasks join before receive returns. Input limits remain 11 or 41. Overlap across partially filtered reference rows remains open.

The [P2.11 coefficient experiment](crates/wmedia_bench/results/coeff_review.md) adds a two-state trellis for High RDO P-picture 8×8 luma. `Tuning::inter8_rate` controls rate weighting. Its default of zero preserves existing quantization. The search estimates coefficient and scan termination costs using the current CABAC contexts. The optional `residual-stats` feature counts only committed residuals, excluding losing candidates, failed VBV attempts and discarded speculative work. Other transforms and picture types remain open.

## 5. Performance architecture

### 5.1 DSP kernels and runtime dispatch (`wmedia_dsp`)

In the [P2.3 profiles](crates/wmedia_bench/results/p23_review.md), interpolation and sample reads accounted for 62–80% of encoder samples with all coding tools enabled. Each encoder session calls `wmedia_dsp::h264::DspFns::detect()` once. Little-endian AArch64 selects the accelerated table when NEON is available. Other platforms use `DspFns::scalar()`, which remains independently accessible for bit-exact verification.

The [first NEON kernels](crates/wmedia_bench/results/p241_review.md) handle 4×4 luma prediction and full or staggered SAD at width 16. Blocks need two samples above and to the left and three below and to the right. If any margin is missing, scalar code handles the block without requiring external padding. Diagonal interpolation preserves signed 16-bit first-pass values, widens the second pass to 32 bits and rounds and clips only at the end.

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
- Pixel format conversion (used by `wmedia_scale`)

Every kernel must have:

1. A **scalar reference implementation**, the single source of truth for correctness.
2. `std::arch` intrinsics implementations: AVX2 (x86_64), NEON (aarch64), simd128 (wasm32).
3. A **proptest** asserting that, on random inputs, the SIMD implementation is **bit-exact** with the scalar one.
4. Its own micro-benchmark (criterion).

Start with intrinsics everywhere. Use `asm!` for individual kernels only when profiling proves it necessary. Do not use `portable_simd` (it requires nightly).

### 5.2 Memory layout

- Internal motion compensation references reserve a 32-pixel border as needed and use 64-byte row strides. Ordinary CPU input and external planes require no such border.
- Use a compact per-macroblock cache structure (pixels, MVs, non-zero coefficient counts and prediction modes of the current macroblock and its neighbours), so hot paths avoid touching whole-frame data.
- CABAC is a scalar bottleneck that cannot be vectorized: use a carefully designed state machine and lookup tables, and compensate with slice- and frame-level parallelism.

### 5.3 unsafe policy

- Safe entry points validate extents, strides, overflow and vector reads or require validated views. Prove bounds for `get_unchecked` in every build. Use `debug_assert!` only as a diagnostic.
- `unsafe` is concentrated in `wmedia_dsp` and a few internal codec modules; every `unsafe` block must carry a `// SAFETY:` comment.
- CI runs the scalar paths under Miri, and fuzzes decoders and demuxers with cargo-fuzz.

### 5.4 Threading model

The native H.264 encoder accepts an application-owned Rayon pool through `set_slice_pool` with the optional `rayon` feature. Scoped workers are the fallback for multiple slices. Single-slice sessions run on the caller.

- Encoders and decoders never create global thread pools of their own. A thread pool can be **injected from outside** (for example a shared rayon pool), so that multiple encoders in chiyocast do not each spawn their own threads and fight over the CPU.
- Without an injected pool, support single-threaded operation or a bounded pool with explicit session lifetime. After warmup at fixed dimensions and capacity, measure allocations and copied bytes separately for pixels, shared handles, packets and the entire pipeline. Frame reuse alone cannot establish zero allocations across the pipeline.
- Single-threaded wasm on stable is the baseline. Test an optional threaded artifact separately for `wasm-bindgen-rayon` toolchain, shared memory and page isolation requirements. The host selects the artifact and can always use the single-thread build without shared memory.

### 5.5 Correctness testing

- **Encoder reconstruction consistency**: the encoder's reconstructed frames must be **byte-identical** to what FFmpeg (and later `wmedia_h264_dec`) produces when decoding the same bitstream.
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

[CPU frames](crates/wmedia_core/src/frame.rs) carry the pixel layout as a type parameter. Initial layouts are `Yuv420p`, `Nv12`, `Bgra` and `Rgba`, with `AnyFrame` at dynamic boundaries.

1. `FramePool<P>::try_acquire()` returns an exclusive `FrameMut<'_, P>` without blocking, or `None` on exhaustion. The current single-producer pool lends one writer at a time. Overwrite the visible pixels using the actual stride. Reused storage may retain old contents.
2. `freeze()` consumes the writer, releases its borrow of the pool and returns a shareable `Frame<P>`. Clones share pixels and have independent PTS. The pool can reuse the slot after the last reader releases it. Frames can outlive the pool.
3. `FrameRef<'a, P>` borrows external planes for synchronous processing. Construction checks plane count, stride, visible extent and arithmetic overflow. Backends that retain input asynchronously take owned frames or device resources with explicit lifetime guarantees.

Pixel layout and CPU access are independent. Platform adapters handle import, synchronization and release of CVPixelBuffer, D3D11 textures and WebVideoFrame. Pass through only with compatible formats, devices, lifetimes and synchronization. Expose readback or conversion costs. Platform handles must preserve the thread portability of ordinary CPU frames.

### 6.4 Time and audio

[Time types](crates/wmedia_core/src/time.rs) preserve integer positions in their original units. `TimeBase` is a reduced positive ratio in seconds per tick. A `Timestamp` may be negative. Packet PTS, DTS and nonnegative duration share the descriptor's time base. `None` means unknown and zero is valid. Nominal frame rate is a configuration hint. Preserve gaps in capture time.

- Rescale directly with `i128` intermediates. Choose floor, ceil or nearest with ties away from zero. Overflow returns `None`. Changing the origin is separate from changing the unit. The application establishes mappings across origins.
- Planned PCM blocks describe planar or interleaved storage, sample format, channel order, frames per channel and start position. Use accumulated sample positions with `1/sample_rate`. Subtract adjacent rescaled endpoints to avoid accumulating rounding error. Report resampler and codec delays, tail draining and trim counts.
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
| `Pending` | Wait for an external callback. Register or replace a waker via `set_waker` before polling. The backend wakes it on progress, error or completion. Browser callers yield to the event loop |
| `End` | All accepted inputs have drained. Repeated receives return `End` |

`finish()` idempotently closes input. Continue receiving until `End` without further input requests. `reset()` discards queued data and isolates stale callbacks for seeks or restarts. Stopping one recording finishes only its mux while other consumers still use the shared encoder.

### 6.6 Dynamic selection and live controls

Registry adapters expose typed encoders through `AnyFrame`, validate layouts and restore the original value on rejection. Separate candidate enumeration, configuration-specific probing and session creation. Probes may be asynchronous and creation can still fail. Report input layouts, effective settings, live controls and zero-frame-delay guarantees. Applications choose fallbacks.

Dynamic backends should expose a queryable control interface. Report when bitrate changes take effect. An IDR request targets the next accepted input and survives backpressure. IDR takes precedence over periodic refresh. Reject unsupported combinations during configuration. Software zero-frame-delay mode excludes lookahead and parallelism that requires waiting for another frame. Callback backends declare their own latency guarantees.

### 6.7 Typed configuration

Planned builders and enums reject incompatible settings at `build()` time. The following illustrates the intended interface.

```rust
let mut enc = H264Encoder::builder()
    .size(1920, 1080)
    .frame_rate(FrameRate::new(60, 1)?)
    .profile(Profile::High)
    .mode(EncodingMode::Live)
    .preset(Preset::Balanced)
    .rate_control(RateControl::Cbr { bitrate: 6_000_000, vbv_buffer: 6_000_000 })
    .keyframe_interval(120)
    .thread_pool(pool.clone())
    .build()?;

enc.set_bitrate(4_500_000)?;  // runtime adjustment
enc.request_idr()?;
```

Options specific to a hardware backend are provided through that backend's typed extension struct, not through `set_option("rc", "vbr")`.

### 6.8 Capability queries

Report compiled backends, device availability and support for the requested configuration separately. Filter by size, frame rate, layout, rate control and latency constraints. Universal can trial-encode asynchronously after startup and retain validated settings. On creation failure, the application can select software and explain the fallback.

### 6.9 Errors and logging

- Each crate has its own error type (`thiserror`); library code does not panic.
- Logging goes through the `tracing` facade, without imposing an implementation.

## 7. Container layer (`wmedia_format`)

### 7.1 sans-IO design

Muxers and demuxers never read or write files or sockets:

- **demuxer**: bytes in → packets / events out (new stream, a request to seek to an offset, etc.).
- **muxer**: packets in → byte chunks out (plus positions that need rewriting, such as mp4's `moov`).

The same code thus works for local files, SRT/RTMP network streams and `fetch` in wasm, and fits both synchronous and async code without binding to a runtime. Convenience adapters for `std::io::Read/Write/Seek` are provided.

Expose a public mapping interface per container. [`Mp4CodecMapping`](crates/wmedia_format/src/lib.rs) converts between a track's sample entry and `StreamDesc<M>`. Third parties implement it on their own adapter type and applications supply mappings explicitly. Sample payload conversion is separate from sample entries. Adapters specify supported representations and rejection conditions. Expose sequence headers and individual FLV audio and video payloads for RTMP applications.

### 7.2 Formats in the first release

| Format | mux | demux | Purpose |
|---|---|---|---|
| fMP4 | ✅ | ✅ | **Default recording format** |
| MP4 / MOV | ✅ | ✅ | Recording, importing user videos |
| FLV | ✅ | — | RTMP streaming |
| Raw H.264 Annex B | ✅ | ✅ | Debugging, testing |
| MPEG-TS | — | v1.x | SRT input |

### 7.3 Recording defaults to fMP4

Default to fMP4, emit the initialization segment early and commit complete fragments incrementally. Recovery depends on what reached storage. Test truncated tails and cancellation before the first decodable picture. Optionally remux to faststart MP4 after recording.

## 8. Other components

### 8.1 `wmedia_scale`

- First release: conversion between yuv420p / nv12 / bgra / rgba, BT.601 / BT.709, full / limited range; bilinear and bicubic scaling.
- Kernels live in `wmedia_dsp`. `yuvutils-rs` (BSD-3-Clause OR Apache-2.0) and `fast_image_resize` (MIT OR Apache-2.0) may be referenced or depended on.

### 8.2 `wmedia_audio`

- Resampling: reference or depend on `rubato`.
- Opus encoding and decoding are first-release goals. Validate a pure Rust implementation independently. An optional `libopus` binding is a native third-party backend requiring explicit opt-in and does not count toward pure Rust coverage.
- Use platform AAC encoders (AudioToolbox, Media Foundation, WebCodecs AudioEncoder). Evaluate Symphonia for decoding. The audio layer owns data and resampling contracts. Platform calls belong to `wmedia_hw`.

### 8.3 `wmedia_hw`

- macOS: VideoToolbox (H.264 encoding and decoding), AudioToolbox (AAC).
- Windows: Media Foundation (H.264 encoding and decoding; NVENC/QSV/AMF go through MF first, with direct vendor SDK integration later if needed).
- wasm: WebCodecs (`VideoEncoder`/`VideoDecoder`/`AudioEncoder`).
- Probe browser H.264 and AAC configurations asynchronously. Fall back to available software or report unsupported configurations. Measure wasm performance directly. See §2 for the pre-release licensing review.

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
| `openh264` crate (openh264 binding) | BSD-2-Clause | 0.9.10 / 2026-11 | Optional benchmark baseline |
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
| **P0** | Core contracts, H.264 bitstream writing, benchmarks and I-only CAVLC encoder | Independent crate interop, pool, time and lifecycle tests pass. External FFmpeg decodes the stream, reconstruction matches byte for byte and the harness reports fps and comparable BD-rate |
| **P1** | Scalar P-frames, motion estimation, deblocking, CBR/VBV/CRF and fMP4/MP4/FLV mux | Real H.264 and prepared AAC samples pass late recording, stopping and timestamp offset tests (§11) |
| **P2** | Scalar algorithms, coding tools, profiling, SIMD and parallelism (§10.1) | Validate each mode under §4.1 |
| **P3** | Validate software encoding with Universal, H.264 decoding, MP4/MOV demux and pixel processing | Verify 1080p60 live output, import, seek, scale and re-encode. Document supported input reordering |
| **P4** | Hardware backends, audio and decoder performance | Validate live, recording and H.264/AAC file paths on supported platforms. Publish pure Rust, platform and optional native coverage separately |
| **P5** | Recording refinements, psy-rd and MPEG-TS demuxing | Matches x264 `medium`, for recording |

### 10.1 P2 implementation order and verification

The P1 review covers correctness, architecture and known risks. Keep P1 as a baseline and compare changes on identical inputs and settings. Early measurements detect regressions. P2.6 fixes the protocol and establishes a baseline. Repeat it for each stage and apply it to the combined encoder at P2.12.

| Phase | Work | Verification |
|---|---|---|
| P2.1 | Refine scalar motion search, accelerate P_Skip and eliminate redundant work | Test static scenes, local changes, fast scrolling, cropped edges and chroma changes. Track frame time, size and quality. See [first results](crates/wmedia_bench/results/README.md#p21-scalar-search-and-skip) and [real footage, rate convergence and allocations](crates/wmedia_bench/results/p21_review.md) |
| P2.2.1 | CABAC and Main profile signalling | Keep a CAVLC control. Verify I/P slices, I_PCM, P_Skip, retries and AVC framing |
| P2.2.2 | Half- and quarter-sample motion refinement | Test six-tap luma filtering, eighth-sample chroma interpolation, edge extension and deblocking strengths |
| P2.2.3 | Mode decisions | Use rate-weighted SATD for 16×16, 16×8, 8×16 and 8×8 inter partitions versus Intra4×4. Estimate the cost of coding weak residuals |
| P2.2.4 | Variance AQ | Adjust macroblock QP using visible luma variance. Verify delta signalling, deblocking and VBV retries. Track [real input rate, quality and cost](crates/wmedia_bench/results/p22_review.md) |
| P2.3 | Profile, rank hotspots and design DSP dispatch | [Profiles, microbenchmarks and byte comparisons](crates/wmedia_bench/results/p23_review.md) for candidate SAD and block prediction |
| P2.4.1 | AArch64 NEON | Verify [fractional SAD and luma prediction](crates/wmedia_bench/results/p241_review.md), bit equality, scalar fallback and end-to-end performance |
| P2.4.2 | x86_64 AVX2 | Verify feature detection, bit equality and encoding gains for the same kernels |
| P2.4.3 | wasm32 simd128 | Retain a portable build and compare both artifacts for output equality and speed |
| P2.4.4 | Cross-platform review | Recheck scalar fallback, instruction set selection, encoded bytes and real footage performance |
| P2.5 | Zero-delay High profile experiments | Keep x264 veryfast + zerolatency as a historical regression control |
| P2.6 | Pin the three baselines under §4.1 | Keep OpenH264, x264 veryfast VBV and x264 medium CRF with their four operating points |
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

From P2.7, keep analysis with its display-order input. Encoding jobs borrow the regions they need read-only. Reuse bounded storage for analysis and coding. Retries preserve reference state. Toggle tools individually and check reconstruction with an independent decoder. Report CPU, peak memory, queue depth and tail latency. The P2.5 experiments below follow the [original Mac protocol](crates/wmedia_bench/results/mac_protocol.md).

| Stage | Work | Verification |
|---|---|---|
| P2.5.1 | Batch prediction and SATD across macroblocks and quadrants | Compare with the 4×4 path for all motion phases, including edges |
| P2.5.2 | Fuse residual calculation, transform, quantization and reconstruction | Require identical packets and reconstructed samples before changing coding decisions |
| P2.5.3 | Add 8×8 transform selection and CABAC syntax | Validate against an independent decoder and isolate the rate and distortion change |
| P2.5.4 | Revisit mode costs and measure the combined encoder | Repeat the original speed and quality checks |

Verify the two classes of changes separately so that algorithm changes cannot mask implementation errors.

- **Bitstream-preserving implementation changes**. Compare every encoded packet byte for byte on identical inputs, configuration and control events. Check timing, random access flags and reconstructed pictures.
- **Bitstream-changing algorithms**. Require byte-exact agreement between each reconstructed frame and independent decoding. Report speed, bitrate and quality changes together. A synthetic fixture describes only its own workload.

## 11. Integration with chiyocast_universal

### 11.1 Library and application responsibilities

| Universal component | wmedia provides | Application owns |
|---|---|---|
| `chiyocast_core`, `chiyocast_audio` | Integer rescaling, sample counting, PCM blocks and delay information | Monotonic clock, global Audio Sample Time (AST), clock offset estimation, drift correction, mixing and synchronization policy |
| `chiyocast_compositor` | CPU plane views, pools, layout conversion and device import capabilities | wgpu composition, resource and synchronization management, readback choices |
| `chiyocast_media`, `apps/desktop` | Sessions, capability queries, snapshots, mux and demux | Device and session lifetimes, encoder sharing, broadcast queues, congestion policy, networking and file IO |
| `apps/web` | Single-threaded wasm, optional WebCodecs adapters and readiness notifications | Event loop, browser permissions, cancellation and resource cleanup |

Use the AST `sample_index` as the media position after range checking, with time base `1/sample_rate`. Keep `origin_us` as an application clock anchor to avoid rounding each block through microseconds. The application handles RTP wraparound, network clock mapping and playback catch-up. Keep project, device and network identifiers out of stream descriptions.

### 11.2 Acceptance scenarios

1. **Start recording mid-stream.** Share a running encoder. A streams continuously and B joins mid-GOP. B obtains the applicable configuration from packets, waits for or requests a decodable IDR and rebases both tracks against that picture. A retains its timeline and continues after B stops. Cover cancellation before the first IDR, full queues, loss of the first packet after reconfiguration, resolution changes and queued older samples. Applications choose queue limits and drop policy for slow consumers.
2. **Import and transcode.** Demux MP4, decode, scale and re-encode video with compatible audio passthrough. Check preview, pause, no stale frames after seek, draining, release and reopening. Test decoder reordering separately from B-frame encoding.
3. **Live controls and portability.** Force an IDR across backpressure and change bitrate without rebuilding the software encoder. Exercise delayed callbacks, hardware initialization failure and missing browser configurations. Verify fallback to a supported path and isolation of late callbacks from new sessions.

### 11.3 Separate application migration criteria

Universal can migrate session by session. Track MPEG-TS demux for SRT input, additional import formats and alpha, audio files, virtual cameras, container duration, build and distribution dependencies in the application. Other Rust components may fill gaps. Verify complete FFmpeg removal with a clean build without FFmpeg development files and an artifact dependency check. This list does not expand the first wmedia release.

## 12. Engineering conventions

- Rust edition 2024; the MSRV is set at the first release; stable toolchain.
- Naming: crates, modules and files always use underscores (`wmedia_h264_enc`).
- Initial CI runs native release tests, wasm compilation, clippy, rustfmt, rustdoc and cargo-deny license checks. Add Miri for scalar paths, periodic cargo-fuzz and browser execution as implementations land.
- Performance regressions: `wmedia_bench` runs on fixed machines and reports fps and BD-rate changes on PRs.
- Documentation: every public API needs rustdoc; each crate's README states its scope and non-goals.

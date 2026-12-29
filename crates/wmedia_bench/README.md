# wmedia_bench

Use [bench.py](tools/bench.py) to check correctness, measure performance, compare revisions and evaluate H.264 product requirements. The harness is private. Reference encoders run as external programs. No reference codec is linked into the Rust libraries.

- [Datasets](datasets/README.md) · [中文](datasets/README.zh.md) covers preparing and locking clips, encoded streams and [complete files](datasets/README.md#complete-files).
- [Research notes](research/README.md) · [中文](research/README.zh.md) records the experiments and the conclusions.
- [Product protocol](research/video/enc/protocols/tracks_protocol.md) defines the four H.264 comparisons and the complete pass criteria.
- [Changelog](CHANGELOG.md) records changes to commands, files and measurement rules.

## Run a benchmark

Use Python 3.14 from the workspace root. Run the Rust build once before measuring. Install only the external tools for the selected operation. Set `WMEDIA_CORPUS_DIR` or pass `--root DIR` to use a prepared cache elsewhere.

```sh
cargo build --release --locked -p wmedia_bench --features rayon \
  --bin wmedia_bench --example audio_quality --example track_bd --example opus_reference
B=crates/wmedia_bench
bench() { python3 "$B/tools/bench.py" "$@"; }
bench --help
bench video enc h264 --help
bench video enc h264 accept --help
```

Use the `bench` function above for the examples below. The runner verifies the selected bytes against the lock **before** timing. It never prepares or downloads media. An empty selection starts no measurement. Repeated `--input ID` selects named inputs in lock order. Combining names with a group restricts the names to that group. Unknown or out-of-group inputs fail.

| Component | Input | Actions |
|---|---|---|
| `references` | `libopus`, `libvpx`, `libyuv` or all by default | [`sync`, `status`](#manage-native-references) |
| `file` | [Original files](#file-playback) from `av.file.csv` | `check`, `speed`, `report` |
| `video scale` | [Generated 1080p patterns](#cpu-pixel-conversion) | `check`, `speed`, `report` |
| `video enc h264` | Video from `av.enc.csv`, or H.264 streams for NVENC. `--backend mf-software` and `mf-hardware` run the encoders of Windows | `check`, `speed`, `quality`, `report`, [product runs and diagnostics](#compare-against-the-reference-encoders) |
| `video dec h264` | H.264 streams from `av.dec.csv` | `check`, `speed`, `report` |
| `video dec vp8`, `video dec vp9` | Streams of the format from `av.dec.csv` | `check`, `speed`, `report` |
| `video dec h265`, `video dec av1` | Streams of the format from `av.dec.csv`, only with `--backend d3d12` or `d3d11` | `check`, `speed`, `report` |
| `audio enc aac`, `audio enc opus` | Audio from `av.enc.csv`, `--input synthetic`, or an unsaved local file | `check`, `speed`, `quality`, `report` |
| `audio dec aac`, `audio dec opus` | Streams of the format from `av.dec.csv` | `check`, `speed`, `report` |
| `mux mp4`, `mux fmp4`, `mux flv`, `mux ts` | H.264 streams from `av.dec.csv` | `check`, `speed`, `report` |
| `demux mp4`, `demux fmp4`, `demux flv`, `demux mkv`, `demux ts` | H.264 streams from `av.dec.csv`, from which it makes the file | `check`, `speed`, `report` |

- For raw clips select `--split dev` or `--split regression`. Repeat the option to combine both. `--manifest PATH` requires a matching `.lock.csv`. Holdout media stay closed, including when a clip is named directly.
- For encoded streams select `--set speed` or `--set conformance`. The latter exercises decoder support and rejection. Use the speed set for timing and muxing. Opus uses its conformance set for both.
- `speed` checks correctness, then takes the median of three rounds by default. A single control allows `--rounds 1` for a smoke test. [Dual speed comparisons](#dual-speed-comparisons) require complete rotations. Run one job at a time. Linux, macOS and Windows monitor other CPU activity. Linux respects affinity and counts stolen VM time.
- `quality` measures fidelity and actual bitrate outside speed trials. H.264 product decisions use [separate, fully verified measurements](#compare-against-the-reference-encoders).
- `report` reads measurements without a media cache. Use `--machine "CPU name"` for a different processor. H.264 curve reports need the Rust driver for BD-rate integration. A regression returns a nonzero status.

## File playback

Use the [complete-file lock](datasets/README.md#complete-files) for content recognition, range reads and individual audio tracks. The `file_audio` example hosts the public reader and file decoder. Prepare inputs explicitly before a run.

```sh
cargo build --release --locked -p wmedia_bench --example file_audio --features he_aac_dec
python3 "$B/tools/common/files.py" sync --split dev
bench file check --split dev --evidence target/file-check
bench file check --media audio --codec flac --input hires-flac --window 262144
bench file speed --split dev --media audio --rounds 3 --save
bench file report --codec flac
```

- A check validates the selected files, the container, track identity and codec. Probe evidence includes duration precision, original codec tags, unsupported-track reasons and the declared audio clock when known. It checks every selected sound track independently. A video-only input is probe only. It compares the frame count and all f32 bytes of lossless tracks with the locked reference, then replays twice with a larger read window. Lossy sound without a locked reference is identified separately. The sequential output of that run is the local reference for seek structure, positions, format changes, peak and RMS errors. Checks include the first sample, a mid-block position, the last sample, the end and past the end. The generated marker suite covers absolute lossy alignment.
- Supply an empty directory to `--evidence` to save JSON results and per-phase CSV range traces. The end offsets are exclusive. Supplied bytes include read-ahead and repeated reads. Probe, first PCM, scan and seek phases have separate counters. A zero-byte increment means the last window sufficed. Each isolated operation also reports process peak RSS in MiB and the maximum live heap in bytes on the Rust host thread since startup of that operation, including its prerequisite phases and buffers. Process RSS can include launcher memory.
- `file/v1/process-audio` compares one complete application invocation per track with a single-thread FFmpeg invocation selecting the same stream ordinal and producing float PCM to the null muxer. Both include launch, discovery, file IO and shutdown. The wmedia sink consumes planar blocks. Neither side writes PCM to disk. The speed multiplier divides the same valid presentation duration by each wall time. For short clips launch can dominate. This end-to-end protocol has no codec throughput gate. The separate Opus and AAC decoder tracks still measure the codecs. Timing uses the shared quiet-host checks and alternating order. A report reads history offline.
- Repeat `--input` or select an explicit development split. Filters include `--provider`, `--content-id`, `--container`, `--media`, `--codec` and `--tag`. The input SHA-256, stream ordinal, window size and build including HE-AAC support distinguish speed records. No measurement opens a holdout or downloads a missing file.

### Generated file checks

Run both feature configurations on the same revision. Use a fresh evidence directory. The two ISO development vectors need the complete-file cache. The generator uses the FFmpeg executables with libmp3lame, libopus and libvorbis enabled, and writes only temporary fixtures. The library itself needs none of those tools.

```sh
cargo build --release --locked -p wmedia_bench --example file_audio
cp target/release/examples/file_audio target/file_audio_lc
cargo build --release --locked -p wmedia_bench --example file_audio --features he_aac_dec
python3 "$B/tools/common/files.py" sync --file iso-ps --file iso-sbr
python3 "$B/tools/file/interop.py" --lc-bin target/file_audio_lc --evidence target/file-interop
```

- The expected WAVE and FLAC samples come from integer extrema and a fixed sequence converted separately to f32. Forty 1,003-frame passes must deliver 40,120 frames. The 48,013-frame Opus case checks the input-rate hint, one application of gain, pre-skip, end granule and a seek at 24,007.
- For CBR and VBR MP3, Vorbis, Opus and AAC-LC, independent noise bursts on each channel must peak at lag zero in a ±64-sample search with correlation at least 0.80. Check every valid frame against the source length. An external decode can differ by up to one 1,024-frame block in length. On the common span require relative RMS below 0.001 (Opus 0.02). Compare packet hashes and PCM across an M4A, an MP4 with unsupported video, a cover and an empty edit. Try selecting a second audio track next to ALAC.
- The MP3 marker cases must deliver exactly 144,113 source frames. Two extra cases end just 13 samples into the last source frame. The required padding can span two packets. FFmpeg 7.1.1 wrote an edit retaining 144,047 frames and the Linux build retained 144,013. Cross-check both against the skip and discard counts reported by ffprobe and the external PCM. The decoder cannot infer the original source length from a rounded edit.
- Two AAC-LC files isolate perceptual noise substitution (PNS). With PNS off compare waveform RMS as above. With PNS on, different generators produce different samples. Record external RMS, require per-channel energy within 0.5 dB of the external decoder and check all six marker positions. Both inputs must pass the same seek and replay checks. An empty edit must preserve every PCM byte, including the synthesized noise. A separate synthetic one-band test in `wmedia_audio` forces the noise tool independently of the external encoder.
- For the two ISO vectors, remove the SBR sync extension from a temporary copy without changing any packet and check both builds. Compare positions one output sample either side of the expected 962-frame delay. The sampled relative RMS limit is 0.001 before parametric stereo and 0.10 during it. The existing baseline PS decoder ignores phase differences. Report this separately from seek precision. All generated or ISO test seeks require RMS below 0.00001 against sequential PCM, including at the PS format change. Replacing just the first access unit in the implicit copy with LC silence also tests delayed detection. Check the samples on both sides of the rate change with timestamps in the active clock. These tolerances apply to these inputs only.
- Three-minute MP3 inputs isolate direct access and an explicit scan. The damage cases check the error class and whether a valid prefix has been delivered. CSV traces and JSON contain no PCM.

## CPU pixel conversion

```sh
cargo build --release --locked -p wmedia_bench --example scale_cpu
bench video scale check --input rgba-i420 --input nv12-rgba --input i420-nv12 --input nv12-i420
bench video scale speed --input rgba-i420 --input nv12-rgba --input i420-nv12 --input nv12-i420
```

The [generator](examples/scale_cpu.rs) uses 1920×1080 full-range RGBA and BT.709 limited YUV, NV12 strides of 2048 and no trailing padding on the last row. Each run checks padding and visible bytes against a second conversion outside the timer. The default `--reference portable` compares detected dispatch with the `fearless_simd` base, which can still use SIMD. Paths without a specialization share the same implementation. Their timing ratio measures repeatability only. Independent tests establish correctness. New measurements use v3. Read v1 with `report --reference scalar` and v2 with `report --reference libyuv`. Reports group native protocols by version. Wmedia must match exactly and have zero allocations in three warm calls. See the [public API tests](../wmedia_scale/tests/conversion.rs) for independent checks.

For a native control and optional, bench-only Rust candidates, run the following from the workspace root. Omit both `--features scale_candidates` and `--candidates` for the libyuv pair alone.

```sh
bench references sync libyuv
cargo build --release --locked -p wmedia_bench --example scale_cpu --features scale_candidates
bench video scale check --reference libyuv --candidates --input rgba-i420 --input i420-half --input nv12-rgba --input i420-nv12 --input nv12-i420
bench video scale speed --reference libyuv --candidates --rounds 6 --frames 60 --input rgba-i420 --input i420-half --input nv12-rgba --input i420-nv12 --input nv12-i420 --csv scale.csv
bench video scale report --reference libyuv --candidates --results scale.csv
```

| Input | Native control | Rust candidate |
|---|---|---|
| `rgba-i420` | `ARGBToI420Matrix` with ABGR register order and H709 coefficients | `yuv` Balanced, discard alpha |
| `i420-half` | Bilinear `I420Scale` to 960×540 | `pic-scale` Bilinear, reusable plane plans and scratch |
| `nv12-rgba` | Bilinear `NV12Scale` to 640×360, then matrix conversion | `pic-scale` luma and UV plans followed by `yuv` Balanced |
| `i420-nv12`, `nv12-i420` | Direct layout conversion, exact bytes required | None |

The [private driver](tools/common/yuv_reference.cc) receives the same planes through pipes. Only the library calls are timed. Setup, IPC, warm-up, output checks and allocation counting are outside that interval. Each implementation runs on one thread. Two sides alternate and three rotate in groups of three under the load guard. Report the median of each metric and divide median throughput by libyuv throughput. The protocol includes the native build ID and candidate versions. Candidate runs have a separate history selection. `--csv` writes a new local file even from a working snapshot. `--save` still requires a clean commit.

Rust workspace bytes are peak setup allocations excluding caller buffers. A dash means unmeasured, including native allocations. Errors are absolute differences in visible byte codes against the portable base, including alpha. Historical v1 and v2 errors used the old scalar control. `check` validates the harness and reports candidate incompatibilities. A flat asymmetric color checks UV order independently of filtering. The stride probe compares identical RGBA input with and without last-row padding. `--require-target` on speed rejects a stride mismatch, warm Rust allocation, incompatible sampling, error above one code or any throughput below 90%. The two-stage preview changes chroma placement and intermediate rounding, so its timing is diagnostic only. A speed label alone never qualifies a dependency. See the [results and limitations](research/video/scale/README.md).

## Keep a history

Use `--save` on `speed` or `quality` from a clean checkout. Rebuild the binaries from that checkout first. Each component writes a version 2 `history.csv` next to its archived `results.csv` under [research](research/). Use `--results PATH` to select another file. Old results stay read-only. Without a history file, `report` reads the archive. To inspect an archive explicitly, run e.g. `bench video enc h264 report --results "$B/research/video/enc/results.csv" --machine "AMD Ryzen 7 3700X 8-Core Processor"`.

After collecting independent runs on a remote host, use e.g. `bench video dec h264 report --results run1/history.csv --results run2/history.csv --machine "AMD EPYC 7B13"`. The report orders independent runs by time, rejects duplicate runs and keeps the files unchanged. Read each schema separately.

Each metric has a row. The UTC run ID separates runs on the same date and commit. The platform records the OS, architecture, available CPU count and a digest of the host name. A comparison requires the same input hash, host, build settings, reference version and executable digest, protocol, round count and component settings. The candidate commit and executable digest identify the measured build and can change across runs. A point without a comparable predecessor is reported as new. A partial run covers only the points it contains. Filter by `--input` to inspect a particular series.

## Where things are

Code, scripts, presets and notes share one order: audio or video, then `enc` or `dec`, then the format. A folder appears with its first file. Changes that break commands or file formats are in the [changelog](CHANGELOG.md).

| Path | Contents |
|---|---|
| `src/video/enc/h264` | `wmedia_bench enc h264 track` and `compare` to tune the software encoder, `run` for the presets and a GPU |
| `src/video/dec` | `wmedia_bench dec FORMAT run`, `compare` and `damage`. A format or backend adds only its packets and settings |
| `src/audio` | `wmedia_bench enc aac run`, `enc opus run`, `enc opus measure`, `dec aac` and `dec opus` with `run` and `compare`, and the ear model |
| [`examples/opus_reference`](examples/opus_reference/main.rs) | Standalone Rust timer for libopus calls |
| [`tools/common/references.py`](tools/common/references.py) | Source pins, private builds and offline verification, including the standalone [libvpx driver](tools/common/vpx_reference.c) |
| [`tools/common/dual.py`](tools/common/dual.py) | Scheduling, thresholds and history for two simultaneous speed targets |
| `src/mux.rs` | `wmedia_bench mux`, which records a raw stream into a container |
| `src/demux.rs` | `wmedia_bench demux`, which opens a file, seeks in it and reads it |
| `tools/common` | Corpus, streams, process measurement and the records of results |
| `tools/video/enc`, `tools/video/dec`, `tools/audio/enc`, `tools/audio/dec` | Comparisons with other codecs |
| `tools/mux` | Check and timing of the MP4, FLV and MPEG-TS writers and of the readers of all containers |
| `datasets` | [Clips and encoded streams](datasets/README.md) |
| `research` | [Results and what we learned](research/README.md) |

## External references

The [project rules](../../DESIGN.md#2-license-and-intellectual-property-constraints) allow FFmpeg and x264 as external executables only. The distinction matters when comparing time spent in codec calls with time spent moving packets through a pipeline.

| Component | What the speed comparison times |
|---|---|
| [CPU pixels](#cpu-pixel-conversion) | Pinned libyuv, with optional Rust candidates. Scalar checks remain available. |
| [Opus](#follow-the-opus-codec) | Both direct libopus calls and FFmpeg's libopus codec thread. The wrapper may use a different library build. |
| AAC-LC and optional HE-AAC decoding | FFmpeg's native AAC decoder thread. AAC-LC encoding uses FFmpeg's elapsed time with startup removed. |
| [VP8 and VP9 software decoding](#follow-the-decoders) | Both direct libvpx calls and FFmpeg's built-in `vp8` or `vp9` decoder. |
| Other [video decoding](tools/video/dec/decode.py) | The FFmpeg command with the selected software or hardware backend. |
| [H.264 encoding](tools/video/enc/encode.py) | FFmpeg with libx264 or NVENC for ongoing measurements. [Product comparisons](tools/video/enc/tracks.py) and the [encoder study](tools/video/enc/study.py) also use standalone controls. |
| [MP4, fMP4, FLV and MPEG-TS](tools/mux/mux.py) | FFmpeg remuxing encoded packets with stream copy. |

Input preparation, probing, independent decoding and quality scoring can also require FFmpeg or ffprobe outside the timed region.

## Manage native references

Run setup on each measurement host. Use Python 3.14, a native C compiler, a POSIX shell, make and curl. Install NASM or Yasm for x86-64 libvpx. For libyuv use CMake 3.16+ and a C++17 compiler (optionally set `CXX`). Use macOS 11 or later for libvpx and a native arm64 shell on Apple Silicon. On Windows use a MinGW-w64 environment with its shell and build tools on PATH. Set `CC` to a compiler executable if needed.

```sh
bench references sync                      # all three libraries
bench references sync libvpx --jobs 4      # or just one
bench references status                    # offline check
bench references sync --archive-dir /path/to/archives
```

The [manager](tools/common/references.py) pins [libyuv 1991](https://deb.debian.org/debian/pool/main/liby/libyuv/libyuv_0.0.1991.20261209.orig.tar.xz), [opus-1.6.1.tar.gz](https://www.opus-codec.org/release/stable/2026/01/14/libopus-1_6_1.html) and [libvpx-1.17.0.tar.gz](https://storage.googleapis.com/downloads.webmproject.org/releases/webm/libvpx-1.17.0.tar.gz) by SHA-256. It verifies a source before extraction, including when `--archive-dir` supplies the requested files offline. The default cache is `~/.cache/wmedia/references`. Use `WMEDIA_REFERENCE_DIR` for all commands, or `--root` on `references` only. The media cache is independent.

Each host builds Opus and VPX with their configure scripts. For libyuv, CMake builds the static Release library without JPEG. `LIBYUV_UNLIMITED_BT709` keeps the blue coefficient at 135/64 instead of clipping it to 128/64. The standalone timer verifies AVX2 or NEON at build time and on the host. Setup checks for AVX2 on x86-64 or NEON on Arm and requires both decoders, threading and VP9 high bit depth in libvpx. The Opus example loads the verified shared library by absolute path. A separate program compiled with libvpx's own headers links its static library. None of the native libraries enter the product or the Cargo dependency graph. Nothing is installed system-wide.

The build directory contains `build.json`, the configuration header, notices, a build log and the library or executable. The identity covers the source digest, OS, architecture, compiler, recipe, native driver, configuration and artifact digests. A repeat sync reuses a matching build. A failed build leaves the previous selection intact. `status` and `speed` check the selected files without downloading or compiling. After changing a pin, review the license and rebuild, recheck output and establish a fresh baseline. Keep the build metadata with the results.

Supply **FFmpeg separately on PATH**. Keep it fixed within a series. For Opus choose a build with libopus and named encoder and decoder threads. The tool fails if it cannot measure the selected thread. The historical row records the executable version and SHA-256. On systems with dynamic linking, also record the system library versions when publishing results.

## Dual speed comparisons

Opus encoding and decoding and software VP8 and VP9 decoding default to `--reference both`. On the same host, run wmedia, the native control and FFmpeg **serially**, rotating the first program each round. In three rounds each program runs first, second and last once. Use `--rounds 3`, `6` or another positive multiple of three. Apply the same background-load guard to all sides.

Calculate one median per side. With throughputs W, N and F, an input passes when **W/N ≥ 0.90 and W/F ≥ 0.90**, before rounding. Check each bitrate, output layout and worker count separately. The table gives both ratios, pass counts and descriptive geometric means. A miss on one input remains a miss. A failed correctness check, missing control, duplicate metric or mismatched measurement context stops evaluation. A single-control trial cannot pass the dual target.

- `speed` records a complete measurement even if a target is missed. Add `--require-target` to `speed` or `report` to return a failure on any miss. Independently, `report` fails if **either** ratio dropped by more than 5% against the previous compatible run. Select the same inputs and thread counts to check coverage.
- `--save` requires a clean checkout and publishes the selection only after all points finish. Use `--csv PATH` for a new local evidence file, including on a dirty checkout. Read it with `report --results PATH` without the reference cache. Keep these local files outside Git.
- All three sides share one run ID, input hash and protocol at each point. Schema 2 stores the native build ID and artifact hash in `CODEC/both/…`, alongside the FFmpeg identity and candidate digest. The Opus protocol also identifies its Rust helper. A sweep cannot switch binaries between inputs. Single-control comparisons use distinct histories within the schema. Select `--reference ffmpeg` to read earlier FFmpeg measurements or `--reference libopus` or `--reference libvpx` for direct trials.

For example, record all VP8 speed streams on a development build and evaluate them offline. The second command below can fail even when the first one succeeded. Use a fresh path each time. To check for regressions, give `report` both the earlier and the new file with separate `--results` options.

```sh
bench video dec vp8 speed --set speed --threads 1,4,8 --csv target/vp8-run.csv
bench video dec vp8 report --set speed --threads 1,4,8 --results target/vp8-run.csv --require-target
```

See the [three-host baseline](research/README.md#dual-speed-baseline) for input coverage and the separate six-round checks near the threshold.

## Add a component

Register its command in [bench.py](tools/bench.py). Keep Rust work in `src` and external process orchestration in `tools`, organized by medium, direction and format. New Python drivers use [driver.py](tools/common/driver.py) for shared arguments, [selection.py](tools/common/selection.py) for locked inputs and [records.py](tools/common/records.py) for measurements. The component defines its correctness check, reference, point key, units and comparison rules. Include every setting that changes the work in the key or protocol. Tests should cover bad input, a failed check, timing order and an incompatible older record. Keep microbenchmarks of individual functions in `wmedia_dsp`.

## Follow the decoders

Compare the [same streams](datasets/README.md#encoded-streams) against FFmpeg and, for VP8 and VP9 software, libvpx. The optional D3D11 and D3D12 backends require Windows.

```sh
python3 "$B/tools/common/streams.py" sync --stream bunny-60
bench video dec h264 check --input bunny-60
bench video dec h264 check --input bunny-60 --damage 7
bench video dec h264 speed --input bunny-60 --threads 1,8 --save
bench video dec h264 report --threads 8
bench references sync libvpx
for codec in vp8 vp9; do
  python3 "$B/tools/common/streams.py" sync --codec "$codec" --set speed
  bench video dec "$codec" speed --set speed --threads 1,4,8 --save
  bench video dec "$codec" report --backend software --set speed --threads 1,4,8
done
# On a Windows machine with the appropriate device
bench video dec h264 speed --input bunny-60 --backend d3d12 --save
bench video dec h265 check --set conformance --backend d3d12
bench video dec h265 speed --set speed --backend d3d12 --save
```

- **Correctness comes first.** `speed` starts with `check` and stops if a sample is wrong. A stream with a feature outside our decoder must be refused by name.
- **VP8 and VP9 software.** Check the SHA-256 of visible Y, U and V planes for all three programs at every requested worker count. The native timer includes decoder creation, reading IVF packets as needed, packet submission, collecting displayed frames and draining. Pixel verification runs separately. VP9 uses row multithreading above one worker. FFmpeg uses its built-in decoder with an explicit thread count. Every timed run must return the expected number of pictures.
- **Compare ratios.** The software target is 90% of FFmpeg and, for VP8 and VP9, [90% of libvpx too](#dual-speed-comparisons). `report` checks the 5% regression limit separately at each stream, backend and thread count on one processor.
- **Starting does not count.** Each round decodes a stream once and five times in a row. `fps` and `cpu` come from the difference between the two. With many threads a stream takes half a second, so the start would move the ratio by up to ten points, and on a GPU creating a decoder takes as long as many pictures. Only one software thread decodes each stream just once. That takes seconds, so the start hardly matters.
- **Other programs.** For eight CPUs the preflight limit is 0.8 busy cores and the trial limit is one. The limits scale with the CPU count. On macOS a rolling one-second window detects quiet intervals. After interference the tool cools down for ten seconds, discards the measurement without looking at its speed and retries up to ten trials. Single-control `--save` keeps each finished point. Dual comparisons save the whole selection together.
- **Formats.** Each format is a component of its own with its own reports. H.265 and AV1 have no decoder in software, so `check` and `speed` require a `--backend`. VP8 has only one in software.
- **On a GPU** the pictures of both programs stay in its memory. The goal is the same speed, because both wait for the same hardware.
- **The decoder of Windows** is the backend `mf` of H.264. FFmpeg cannot call it, so its own decoder in software stands next to it. This tells what an application gives up or gains when it uses the codec of the system. It runs with its low latency, and Windows chooses the threads.
- **Records.** The [decoder archive](research/video/dec/results.csv) retains earlier measurements. Use `--save` for a new measurement series.

| Metric | Meaning |
|---|---|
| `fps` | Pictures per second while decoding, without starting the process. Except with one software thread also without creating the decoder. Nothing is written |
| `cpu` | CPU time per picture. With one software thread it contains starting and ending the process. On a GPU it is rough, because the CPU time to start varies by hundreds of milliseconds |
| `memory` | Peak memory of the whole process. Video decoders read packets as needed |
| `delay` | Most packets that went in after the one of a picture before it came out. Includes reordering |
| `latency_p95`, `latency_p99` | From submitting a packet to receiving its picture when packets arrive as fast as possible |
| `live_p50`, `live_p95`, `live_p99` | The same when 60 packets arrive per second, as from a live source. A late packet counts from when it was due. Measured with eight software threads and on a GPU. FFmpeg has no such number, so compare it with earlier records |
| `download_p50`, `download_p95` | Only on a GPU: time to copy a picture to memory, for a program that needs it there. Measured in a run of its own with 60 packets per second. Compare it with earlier records |
| `first_frame` | From opening our decoder to receiving the first picture. The device is there before. FFmpeg has no such number, so compare it with earlier records |

If `check` finds wrong pictures, `wmedia_bench dec h264 compare STREAM PICTURES.yuv` names the first wrong sample. `dec h265`, `dec vp8`, `dec vp9` and `dec av1` do it for the other formats. Pictures with 10 bits are `yuv420p10le`.

## Follow the encoders

The CPU backend uses the library's High presets with pictures supplied by a separate thread. It compares with FFmpeg's `libx264`. Quality also needs the `libvmaf` filter. If the FFmpeg on PATH has VMAF and a separate executable has libx264, use `--ffmpeg-encoder /path/to/ffmpeg`. The record identifies both executables. NVENC needs FFmpeg's `h264_nvenc`, 64-bit Windows and an NVIDIA GPU.

```sh
python3 "$B/tools/common/corpus.py" sync --media video --clip csgo-turn --clip mini-metro
bench video enc h264 check --input csgo-turn --mode zero
bench video enc h264 speed --input csgo-turn --mode zero --rounds 1
bench video enc h264 quality --input mini-metro --mode live --save
bench video enc h264 report --input mini-metro
```

### Software

- **Settings.** The default is `--backend software`. Repeat `--mode` to choose modes, or omit it for all three. With `--threads auto` the controls choose their own thread count and wmedia uses the available CPU count up to 255. A numeric value sets both. The candidate uses one slice per worker up to 16 unless `--slices N` overrides it.
- **Inputs.** Each clip uses its locked dimensions, rational frame rate and full frame count once. The encoder refuses a short file. Use long clips for steady-state comparisons. Short clips include proportionally more startup and drain time.

| Settings | x264 | Rate for `speed` | Rates for `quality` | Longest GOP |
|---|---|---|---|---:|
| `zero` | veryfast, `zerolatency` | 8 Mbit/s, at 720p 4 | 2, 4, 8, 16 Mbit/s, at 720p half | 2 s |
| `live` | veryfast | 8 Mbit/s, at 720p 4 | 2, 4, 8, 16 Mbit/s, at 720p half | 2 s |
| `recording` | medium | CRF 27 | CRF 22, 27, 32, 37 | 4 s |

- **Correctness comes first.** FFmpeg must decode each picture to exactly the samples that our encoder has as its reference.
- **CRF.** The two scales differ. Use the ratio for `recording` to follow speed over time. Compare quality at measured bitrates.
- **Quality** is the extra bitrate for the same PSNR, SSIM or VMAF over the whole curve (BD-rate). Below zero is better. VMAF samples every fifth picture by default. Set `--vmaf-step 1` to score every frame. Our encoder repeats its streams exactly. x264 does so only for `recording`, elsewhere its curve moves by about 0.2%. Each matching history series reuses its verified reference points. See the [notes](research/video/enc/windows/h264.md).
- **What counts as worse.** `report` fails if the speed relative to x264 fell by more than 5%, or if a curve needs over 1% more bitrate than our last record for the same quality.

This follows the encoder from commit to commit. The [full comparison](#compare-against-the-reference-encoders) with many more clips decides about a new preset.

### NVENC

- **Inputs.** Encoded streams stay on the GPU from decoding through encoding. Select e.g. `bench video enc h264 speed --backend nvenc-d3d12 --input bunny-60 --mode live`. Raw clips in CPU memory require `--backend nvenc-d3d11`.
- **Settings.** `live` is preset P4 tuned for low latency without B pictures, `recording` P4 tuned for quality with two. Both use QP 28 for all pictures and a keyframe every 120, so that both programs have the same work.
- **Correctness comes first.** FFmpeg must decode all pictures of each stream. The stream may differ from FFmpeg's by at most 1% in size and 0.1 dB in PSNR. More means that the settings differ and a speed would say nothing.
- **The reference is always FFmpeg with Direct3D 11**, because its `h264_nvenc` takes no pictures from Direct3D 12. With Direct3D 11 the goal is the same speed. Direct3D 12 is slower in the driver of NVIDIA, see the [notes](research/video/enc/windows/nvenc.md).
- **Speed and CPU time** are measured as for decoders on a GPU, from one full input and five repetitions. Stream trials include decoding.
- **Driver updates** share the same GPU series, so `report` shows if it made us slower. The [results](research/video/enc/results.csv) name the GPU and its driver.

### Encoders of Windows

- **Backends.** `mf-software` is the encoder of Windows on the processor, `mf-hardware` the first one that a GPU vendor has registered. They take raw clips from memory. Run `bench video enc h264 check --backend mf-software --backend mf-hardware --input mini-metro-long`.
- **Settings.** `live` has no B pictures and low latency. `recording` has two on the processor and none on the GPU, because NVIDIA's encoder has no such setting. Both use the quality 70 and a keyframe every 120 pictures. The scale of the quality is different in each encoder.
- **The reference is the same encoder in FFmpeg**, `h264_mf`. On the GPU the streams may differ by 1% in size and 0.1 dB in PSNR. On the processor FFmpeg can switch on neither CABAC nor low latency, so there the size may be 20% smaller to 5% larger, and the speeds are not of quite the same work.
- **Speed** is measured as for NVENC.

### What is measured

| Metric | Meaning |
|---|---|
| `fps`, `cpu`, `memory` | As for the [decoders](#follow-the-decoders). `cpu` contains the time to start for software |
| `latency_p50`, `latency_p95`, `latency_p99` | From submitting a picture to receiving its packet when pictures arrive at the locked rate. Encoded stream trials use 60 Hz. It includes the lookahead and waiting for a later reference. FFmpeg has no such number, so compare it with earlier records |
| `first_packet` | From opening the encoder to receiving the first packet. A GPU is open before |
| `kbps`, `psnr`, `ssim`, `vmaf` | One point of a quality curve. SSIM is in decibels |

A speed counts only while other programs are quiet. The tool waits for that, repeats a disturbed run and gives up after ten. The limit is an eighth of the processor. What was measured before stays in the results, so go on with the missing inputs.

## Compare against the reference encoders

The three modes have four acceptance tracks. Use the same profile in the [wmedia CLI](../wmedia_cli/README.md) and the benchmark drivers.

| Track | Reference | Reference lookahead | Longest GOP |
|---|---|---:|---:|
| `zero` (`--profile baseline`) | OpenH264 2.7.0 (Constrained Baseline) | 0 | 2 s |
| `zero` (`--profile high`, default) | x264 veryfast `--tune zerolatency` (High, 1 s VBV) | 0 | 2 s |
| `live` (default `high`) | x264 veryfast | 10 | 2 s |
| `recording` (default `high`) | x264 medium | 40 | 4 s |

The product runs use the pinned native reference executable and the frozen Rust track driver. Keep one profile, mode and preset per directory. A screen measures all four nominal quality points, plans paired extensions, checks Live delay and times the third streaming rate or CRF 27. Acceptance times **every** point and runs every required independent repeat. Both write measured CSVs and an `outcome.json`. Only `accept` emits `scorecard.csv` and an acceptance verdict. A miss returns nonzero and keeps the evidence. The verdict covers exactly the selected inputs.

```sh
python3 "$B/tools/common/corpus.py" sync --media video --clip camera720
bench video enc h264 screen --mode zero --input camera720 --output target/zero-screen
bench video enc h264 accept --mode zero --input camera720 --output target/zero-check \
  --reference-run target/zero-screen
bench video enc h264 accept --mode live --input camera720 --output target/live-check
bench video enc h264 score target/live-check
bench video enc h264 headroom target/live-check
```

Use `--resume` with the original arguments and an interrupted output directory. The run pins inputs, tools, control, preset, thread policy and candidate binary. A completed run cannot be overwritten. `--reference-run` can reuse nominal points from a completed compatible run. Extensions, delay and timing are evaluated separately for the new candidate.

Use `score` to recompute the scorecard offline from a completed acceptance directory. It verifies the evidence digests and requires the same input selection and product mode. For older directories without `run.json`, specify `--mode` and `--split` explicitly. Use `--bd PATH` to locate the local `track_bd` executable. Only the CSVs and metadata are needed, no cached media.

Every point needs at least 90% of the reference throughput on the same machine, including repeats. Each input needs BD-rate ≤ +10% separately for PSNR, SSIM and VMAF. The [quality rules](research/video/enc/protocols/tracks_protocol.md#quality-decisions) specify the only permitted pointwise fallback for unusable curves. Live delay must stay within the measured reference delay at each point. The protocol also requires correct reconstruction, queue depths, GOPs and rate control. See [complete development comparison](research/video/enc/protocols/tracks_protocol.md#complete-a-development-comparison) for audit commands.

* **Threads.** By default both sides may use the whole machine. `--workers N`, `--slices N` and `--x264-threads auto|N` change one setting at a time. The drivers pass the first two to the Rust driver as `WMEDIA_BENCH_WORKERS` and `WMEDIA_BENCH_SLICES`. The diagnostic `sweep --execution fixed4` selects the older protocol with four workers and a 60-frame GOP.
* **Presets.** `--preset NAME` loads a file from [presets](presets/video/enc/h264). The drivers reject other `WMEDIA_BENCH_*` settings while a preset is active. [mac-dev4](presets/video/enc/h264/mac-dev4.json) is the frozen default of the library and the CLI in all three modes. A test keeps the file equal to `SearchTuning::preset`.
* **Inputs.** `--split dev` or `--split regression` selects locked clips. Repeat `--input NAME` to [run only some of them](datasets/README.md#pick-clips-for-a-run). Keep the six final test clips sealed.
* **Other formats.** `bench video enc h264 sweep live quality FILE --format WIDTHxHEIGHT@FPS` accepts exact rates such as `24000/1001`. The Rust driver takes them directly, for example `wmedia_bench enc h264 track live aq 8000000 1280x720@24000/1001 120 input.yuv`. Bare `720` and `1080` mean 60 Hz. Each run replaces the stream and timing files, so use a scratch directory.

The comparison with [rusty_h264](research/video/enc/protocols/single_slice.md#compare-all-three-tracks-to-rusty_h264) and the [single-slice test](research/video/enc/protocols/single_slice.md) are separate diagnostics.

### Compare four software encoders

Use [the public comparison protocol](research/video/enc/protocols/encoder_comparison.md) to build the three drivers in `target/study-bin`, put the pinned x264 executable on `PATH` and prepare the selected clips. The example measures one input with the full CPU budget, including a separate paced output probe.

```sh
bench video enc h264 study --bin target/study-bin --output target/study-zero \
  --split comparison --input deadcore --mode zero --latency
bench video enc h264 study-report target/study-zero --output target/study-tables
```

Choose `baseline`, `zero`, `live` or `recording` for a product configuration. Use `ip-base-qp`, `ip-high-qp`, `ip-base-abr` or `ip-high-abr` for single-worker controls. The study keeps actual rates, near-equal-quality runs, preset sweeps and multi-stream results separate. It does not write history or issue acceptance decisions. Among the measurement commands in `bench.py`, only `study` accepts `--split comparison`. Neither it nor routine benchmarks can select validation or final test clips.

`study-report` normally works offline from the checkpoints. On the same Linux host, add `--memory-bin target/study-bin` to replay verified single-session timing points under GNU time. This needs the original inputs and binaries. Set `--root` for a custom media cache. The extra pass records `isolated_rss_mib` without changing any throughput or quality result.

## Follow the AAC encoder

Encode selected [sound clips](datasets/README.md#pictures-and-sound) with wmedia and FFmpeg's AAC encoder. Decode both with FFmpeg, check the priming and sample count, and measure noise.

```sh
python3 "$B/tools/common/corpus.py" sync --media audio --split dev --clip triangle-roll
bench audio enc aac check --input triangle-roll
bench audio enc aac speed --input triangle-roll --save
bench audio enc aac quality --input triangle-roll --save
bench audio enc aac quality --input synthetic --bitrate 128000
bench audio enc aac quality --file sample.wav --encoder aac_mf --bitrate 128000
bench audio enc aac speed --input triangle-roll --backend mf --save
bench audio enc aac report
```

- **Speed.** Only the selected clips, concatenated in lock order, once and five times at 128 kbit/s by default. The combined input ID and byte hash identify the exact selection. As for the decoders, the difference leaves out the start and only a quiet machine counts. `realtime` is seconds of sound per second, `cpu` the CPU time in ms per second of sound. `report` fails when the speed relative to FFmpeg drops by more than 5%.
- **Quality.** Each selected clip runs separately at 96, 128 and 192 kbit/s by default. `--input synthetic` generates clicks and plucked strings. The [ear model](src/audio/ear.rs) reports noise-to-mask ratios in decibels. Lower is better. `typical` is the usual frame, `worst5` the level that 5% of the frames exceed, `disturbed` the percentage of frames with a clearly audible band, and the `transient` metrics use short windows to expose pre-echo. `report` fails when one of the ratios is more than 0.1 dB higher than in our last record.
- **Limits.** The model follows parts of BS.1387 but is not PEAQ and was not checked against listeners. Use it to compare encoders and versions, then listen. The version 1 archive includes validation audio. Use development inputs for new trials. Only the reference that belongs to the backend and reproducible inputs can be saved.

With `--backend mf` our side runs the encoder of Windows, and FFmpeg calls the same one as `aac_mf`. Its records have a report of their own. It takes 96, 128, 160 or 192 kbit/s.

The [AAC notes](research/audio/enc/aac.md) have the results, and [results.csv](research/audio/enc/results.csv) holds the original records.

## Follow the AAC decoder

The standard build measures AAC-LC against FFmpeg. Use explicit LC inputs, for example the 5.1 stream below. Decoder thread timing supports Linux, Windows and macOS.

```sh
python3 "$B/tools/common/streams.py" sync --stream al07_48
bench audio dec aac check --input al07_48
bench audio dec aac speed --input al07_48
```

Both full sets also include HE-AAC. Build with `he_aac_dec` for these commands. The driver checks every selected input, including extensions.

```sh
cargo build --release --locked -p wmedia_bench --features rayon,he_aac_dec --bin wmedia_bench
python3 "$B/tools/common/streams.py" sync --codec aac
bench audio dec aac check --set conformance
bench audio dec aac speed --set speed --save
bench audio dec aac report
```

- **Correctness comes first.** 232 ISO streams must match the waves of the suite within the limits of the standard: noise of at most 2^-15/√12 of full scale and no sample further away than 2^-14. Our output may start with up to 2048 samples more, because the waves leave out the delay of the decoder. The two recordings in the speed set are compared with what FFmpeg decodes, with the same limits.
- **Streams with substituted noise** cannot match sample by sample, because every decoder makes up its own noise. For those, `check` compares the energy in each octave and allows 0.1 dB.
- **The goal is 90% of the speed of FFmpeg.**
- **Speed** compares time inside our session calls with CPU time on FFmpeg's AAC decoder thread. Our driver resets the session between repetitions, because HE-AAC data does not continue from the end of a stream to its start. FFmpeg gets one long Matroska file.
- **The decoder of Windows** runs with `--backend mf` and has a report of its own. FFmpeg cannot call it, so its own `aac` stands next to it. `check` counts the streams that Windows refuses and allows 32 dB for the six HE-AAC streams where it is less exact. `speed` needs inputs that it takes, for example `openarena-aac-48k`.

See the [notes](research/audio/dec/aac.md).

## Follow the Opus codec

Build the [Opus timer](examples/opus_reference/main.rs) and [prepare libopus](#manage-native-references) on each host. The default [dual comparison](#dual-speed-comparisons) requires FFmpeg with libopus as well.

```sh
cargo build --release --locked -p wmedia_bench --features rayon --bin wmedia_bench --example opus_reference
bench references sync libopus
python3 "$B/tools/common/corpus.py" sync --media audio --clip triangle-roll --clip harpsichord
python3 "$B/tools/common/streams.py" sync --codec opus
bench audio enc opus speed --input triangle-roll --input harpsichord --save
bench audio dec opus speed --set conformance --save
bench audio dec opus speed --set conformance --channels 1 --save
bench audio enc opus report
bench audio dec opus report --set conformance
bench audio dec opus report --set conformance --channels 1
```

- **Correctness comes first.** The decoder must match all samples of the 12 vectors within one 16-bit step for stereo and two for mono. The suite supplies separate stereo and mono references. The mono reference has two rounded sides that the check averages. The encoder must produce packets that libopus can decode with the expected length and final entropy ranges.
- **Timing.** Repeat each input to at least 300 seconds. Compare wall time in wmedia session calls, including copies, with time in `opus_encode_float` or `opus_decode_float` and CPU time of FFmpeg's named codec thread. File access, resets and final range checks stay outside the two call timers. FFmpeg's thread includes passing packets and samples. CPU time and peak memory in the resource columns cover each whole process.
- **Encoding.** All three use low delay, 48 kHz stereo, 20 ms packets, constrained VBR, complexity 10 and 96 kbit/s by default. Choose one target with `--bitrate` in bit/s. Dual speed measures each selected clip separately and reports all three payload rates, including the drain. Local `--file` trials use the first 30 seconds and may write a local `--csv`. They cannot enter history with `--save`.
- **Reusing local audio.** For comparisons across hosts, prepare uncompressed 48 kHz stereo float WAV files once and copy the same files to each host. Compare the recorded `input_sha256` values of the PCM before combining results. Decoding compressed audio separately can [change the samples](research/audio/enc/opus.md#dual-speed-baseline).
- **Decoding.** Check both layouts before timing the requested output, stereo by default. The direct decoders reset between copies of the vector. FFmpeg sees one continuous Ogg stream with the same packets and the requested channel count in OpusHead. Check the length and output layout. The two reference paths therefore include different work.
- **Single controls.** `--reference libopus` uses the managed library by default. For a local experiment, add `--libopus PATH` to load a trusted shared library instead. The direct protocol identifies the library and helper by SHA-256. `--reference ffmpeg` selects the earlier wrapper comparison and its `opus/libopus/` history. The single-control encoder retains the combined-input timing protocol. Reports work offline with the same layout and reference selection.
- **Thread timing.** Linux reads scheduler time, macOS reads per-thread user and system time through libproc, and Windows measures thread cycles. The sampled clocks can miss the last few milliseconds. Use long trials. A missing thread is an error.

```sh
bench audio enc opus report --reference ffmpeg
bench audio dec opus report --reference libopus
bench audio enc opus check --input triangle-roll
bench audio enc opus quality --input triangle-roll --save
bench audio dec opus check --set conformance
```

The standalone encoder `check`, encoder `quality` and local `--file` conversion use FFmpeg. Direct-only timing on prepared inputs does not require it. The encoder report includes available quality measurements independently of the speed reference.

**Quality** works [as for AAC](#follow-the-aac-encoder), at 64, 96 and 128 kbit/s. libopus uses a different rate for the same target, so read the ratios next to the actual bitrate. Only the packets count for it, without a container.

### Measure a call

With a release build of `wmedia_bench`, feed the Rust command interleaved little-endian f32 PCM at 48 kHz. Use the same input for every comparison. Here `mic.wav` is a local voice recording.

```sh
ffmpeg -i mic.wav -ar 48000 -ac 1 -f f32le mic.f32
B=target/release/wmedia_bench
"$B" enc opus measure mic.f32 --application voip --channels 1 --bitrate 24000 --rounds 3 --header-bytes 40
"$B" enc opus measure mic.f32 --application voip --channels 1 --bitrate 24000 --expected-loss 10 --fec --simulate-loss 10 --seed 6716 --decoded recovered.f32
"$B" enc opus measure mic.f32 --application voip --channels 1 --bitrate 24000 --expected-loss 10 --fec --simulate-loss 10 --seed 6716 --plc-only --decoded concealed.f32
```

- `--expected-loss` informs the encoder. `--simulate-loss` drops packets after encoding with a seeded schedule. `--burst 3` chooses groups of three consecutive packets. Adjacent groups can touch and the last group can be short. Check the reported loss rate. Repeat with different seeds.
- To compare recovery with immediate concealment on the same stream, keep `--fec` and toggle `--plc-only`. To measure the cost of sending redundancy on a clean link, keep the loss estimate and toggle `--fec` with simulated loss at zero. `fec_packets` counts packets signalling a copy.
- `snr_db` is 10 log10 of input energy over squared error across all channels. Trim the advertised lookahead and final padding, with no gain correction or search for a more favorable delay. `active_p05_db` is the nearest-rank fifth percentile over complete 20 ms windows above −45 dBFS RMS. A silent input has no SNR. Higher values indicate closer waveform reproduction. Use `--decoded` to write aligned f32 to a new path for listening or an independent intelligibility metric.
- `received_fec_after_loss` counts packets carrying an LBRR flag just after a loss, even if immediate playout already used PLC. `fec_attempts` counts the frames where the decoder actually used the FEC path. `fec_attempt_samples` and `plc_samples` count missing samples per channel before trimming. A FEC frame can still conceal individual channels or subframes.
- `payload_kbps` and `pcm16_ratio` count encoded bytes before loss, including the flush and short packets. The ratio compares against 16-bit PCM at the same rate and channel count. `estimated_kbps` adds the optional overhead in `--header-bytes` to every packet. Use `p95_payload_bytes` and `max_payload_bytes` to check packet size. For a total transport budget allow separately for any retransmissions.
- `encode_realtime` and `decode_realtime` divide the input duration by the median time in each session's data calls. Timing excludes file I/O, initial PCM construction, computing scores and writing results. A value of 100 means one second of audio takes 10 ms of work. These local measurements do not run the CPU load guard or update benchmark history.
- `enc opus run` accepts the same encoding options and `--output FILE` writes packets with length and actual final range in big-endian order. `dec opus run FILE --check-final-range` and `dec opus compare` can check the range exactly, including zero. `bench audio dec opus check` enables this for the official vectors. Leave it off for files with placeholder ranges.

See the notes on the [encoder](research/audio/enc/opus.md) and the [decoder](research/audio/dec/opus.md).

## Follow the muxers

Record a selected H.264 stream and generated AAC into one container at a time. The clock covers muxing only. Install FFmpeg and FFprobe on PATH.

```sh
python3 "$B/tools/common/streams.py" sync --stream jellyfish-10m
bench mux mp4 check --input jellyfish-10m
bench mux mp4 speed --input jellyfish-10m --tracks 33 --save
bench mux mp4 speed --input jellyfish-10m --journal release --save
bench mux fmp4 speed --input jellyfish-10m --seconds 60 --save
bench mux flv speed --input jellyfish-10m --save
bench mux ts speed --input jellyfish-10m --save
bench mux fmp4 report
```

- **Correctness.** FFmpeg reads each file back. All packets must be there with the same content, times and keyframes. FLV stores whole milliseconds, so there a time may be off by one. MPEG-TS has a clock of 90 kHz, and our writer adds access unit delimiters, which the comparison leaves out.
- **Speed.** The default is one hour at 60 pictures per second. Each trial uses whole repetitions of the stream. The record includes the actual frame count. `fps` is how many pictures with the sound of all tracks we write per second, and `finish` how many milliseconds the end of the file takes. `--tracks` sets the number of sound tracks, 1 by default and the only choice for FLV and MPEG-TS. All get the same sound. The output goes nowhere, so the disk does not matter.
- **Memory.** `memory` is the peak of the process over that hour and the end of the file. `memory_recording` is the peak of a second run that stops before the end. Plain MP4 keeps its index in memory until the end, so it grows with the length.
- **Journal.** `--journal keep` also writes a journal with a checkpoint for each second of video, and `--journal release` keeps the index only there. Then `finish` is the time of a recovery, with reading the journal. `journal` is its size in bytes per picture. The clock contains writing it to a file, but not waiting for the disk.
- **Size.** `overhead` is what the container adds to the packets, in bytes per picture. The parameter sets count as part of the container.
- **FFmpeg is only for orientation.** It copies the same hour with `-c copy`, but it also has to read an MP4 file, and its values contain that. `report` therefore compares with our own last record and fails with 10% less speed, 5% more memory or 0.5% more overhead or journal.

The [notes](research/mux/mux.md) have the results, and [results.csv](research/mux/results.csv) holds the original records.

## Follow the readers

Open, seek in and read a file with the same content in each container. Our own writer makes MP4, fMP4 and FLV, and FFmpeg makes MKV and TS from our MP4. Install FFmpeg and FFprobe on PATH.

```sh
bench demux mp4 check --input bunny-60
bench demux mp4 speed --input bunny-60 --save
bench demux mp4 speed --input bunny-60 --seconds 7200 --tracks 33 --save
bench demux ts report
```

- **Correctness.** All packets of a file of 20 seconds must have the same times and keyframes as FFprobe finds. After each of 200 seeks the first picture must be the last keyframe up to the time.
- **File.** The default is 10 minutes at 60 pictures per second, which is about 600 MB for bunny-60. It is deleted after the run. Choose another folder with `--temp`. MKV and TS need twice the space for a moment.
- **Open and seek.** `open` is the time until duration, tracks and seek state are known, and `scan` that of making an index, which only our FLV needs. `seek` is the mean of 200 seeks all over the file, each until the first picture is there, without decoding it. `*_reads` and `*_bytes` count what the reader asks for. The file was just written, so the disk hardly matters.
- **Reading.** `fps` is how many pictures with their sound we deliver per second, reading at least 256 KiB at once.
- **Memory.** `memory_seek` is the peak of a process that opens the file and seeks, `memory` that of one that reads everything.
- **FFmpeg is only for orientation.** It reads the file with `-c copy -f null`. `report` compares with our own last record and fails with 10% less reading speed, 5% more memory, or 0.5% more reads or bytes. The short times of `open`, `scan` and `seek` are shown without a limit.

The [notes](research/demux/demux.md) have the first results.

## Choose the coding tools

`--tools` selects a set by name.

| Name | Track | Contents |
|---|---|---|
| `modes` | zero | CAVLC, subpixel search and mode decision. Append `-angles` for six more intra directions |
| `zero-realtime` | zero | A [motion policy with less search](research/video/enc/windows/live_and_zero_latency.md#zero-realtime) |
| `zero-fast` | zero | [Faster search](research/video/enc/windows/live_and_zero_latency.md#zero-fast) and slice scheduling |
| `aq` | live, recording | High profile with adaptive quantization. Append in this order `-tree`, then `-b`, `-b2` or `-b3`, then `-rdo`, then `-angles` |
| `live-balanced` | live | An [experimental ABR policy](research/video/enc/windows/live_and_zero_latency.md#live-balanced) |
| `live-refined` | live | `live-balanced` with [finer motion search](research/video/enc/windows/live_and_zero_latency.md#更准的亚像素搜索) |

For example, `aq-tree-b-rdo-angles` combines both quantization stages, one B picture, RDO and directional intra search.

## Compare two builds

`bench video enc h264 compare CONTROL CANDIDATE --input csgo-turn --mode zero` times two release binaries on one machine. Build each with the `rayon` feature. Every point runs three rounds in forward, reverse and forward order, with the matching reference in the same rounds. Use the ratios repeated at the end of stderr to compare the two builds in one session. For ZeroLatency High, x264 runs veryfast with `--tune zerolatency`, as in the [comparison below](#compare-zerolatency-with-x264). The driver writes each run to stdout as CSV.

It uses the `mac-dev4` preset file of the current checkout and the explicit inputs at the screening point. Change these with `--preset`, `--split dev`, `--input`, `--mode` and `--all-points`. A build older than the preset can reject its options. Choose an earlier `--preset` that both builds accept. Each ratio line says whether the two builds wrote the same stream. Add `--identical` for a pure speedup so that any difference fails. When the streams differ, compare quality separately before reading the speed ratio as a gain. `--no-reference` skips the external encoder.

## Compare ZeroLatency with x264

From the workspace root, run `bench video enc h264 sweep zero quality --split regression --preset mac-dev4`. The default reference is x264 veryfast with `--tune zerolatency`, High profile, one second of VBV and the same bitrate ladder and maximum GOP as wmedia. The driver checks for zero B pictures, lookahead and MB-tree, and slice threading when multithreaded. The `mac-dev4` zero preset emits Constrained High with immediate output.

For the WebRTC fallback, add `--profile baseline --openh264 PATH` to `screen`, `accept`, `sweep`, `confirm` and `compare --mode zero`. Use the [OpenH264 wrapper](research/video/enc/protocols/tracks_protocol.md#openh264-comparison-for-zerolatency). This selects `zero_baseline` in `mac-dev4`. For candidate-only runs use `--profile baseline` alone. Use a separate directory per profile. Both profiles keep the mode name `zero`. The driver verifies the candidate SPS and the scorecard exports `profile` and `control`. Old ZeroLatency tables without a verified profile cannot certify either track.

Use `tools/video/enc/tool_cost.py` to time two tool sets on the same binary. Use `tools/video/enc/picture_cost.py` to split the bytes by picture type, with `--mb-tree` and `--b-frames` where the streams used them. `bench video enc h264 summary --point-deltas` adds the bitrate and score differences at each paired setting. The report checks execution settings for every encoder and stream hashes for wmedia and OpenH264. Threaded x264 can produce different bytes across runs.

The last column in `latency.csv` is `slice_qp`, the slice QP after any VBV retries and before macroblock offsets. Use `pts` to join packets to the source pictures.

## Tuning variables

These overrides apply only to the `track` command, which logs them to stderr and rejects unknown `WMEDIA_BENCH_*` names. Set them for a single command so a later baseline starts from the defaults. Keep them identical for quality and timing runs.

| Variable | Value |
|---|---|
| `WMEDIA_BENCH_DISPOSABLE_REPEAT` | Recording CRF with reordered RDO. Use non-reference P pictures for [intermittent repeats](research/video/enc/common/rate_allocation.md#repeated-pictures). Try `4,9` for minimum motion and QP increase. Off when unset |
| `WMEDIA_BENCH_LIVE_MOTION_RUN` | Reconsider the moving-scene thresholds inside a quiet Live GOP after 1–10 consecutive preview changes above the motion floor. Requires reordered RDO. Off when unset |
| `WMEDIA_BENCH_MOTION_FLOOR` | Exclusive lower bound on mean preview change on both sides of a B picture in Recording and moving Live GOPs, default 1 |
| `WMEDIA_BENCH_REPEAT_FEEDBACK` | `min_change,repeat_qp,recovery_frames[,disposable]` for Live ABR with RDO. With B pictures, `6,6,60,disposable` keeps near-repeats out of the reference chain. Unset disables it |
| `WMEDIA_BENCH_LIVE_STARTUP` | `min_change,max_qp_delta[,detail_percent]` for initial Live ABR allocation with RDO. Try `12,16,200`. Unset disables it |
| `WMEDIA_BENCH_LIVE_RESIDUAL` | `1` also estimates the initial QP increase from compensated prediction error. Requires `WMEDIA_BENCH_LIVE_STARTUP` and temporal AQ. |
| `WMEDIA_BENCH_LIVE_IDR_BUDGET` | `1` adjusts the trial QP of each Live ABR IDR using detail, likely reuse and current buffer credit. Requires RDO. See the [quality comparison](research/video/enc/common/rate_allocation.md#bits-for-the-idr). |
| `WMEDIA_BENCH_LIVE_TRANSITIONS` | `1` enables settled scene cuts, shorter prediction intervals and motion-dependent QP changes with Live RDO. `credit` also suppresses the motion increase if more than 65% credit would remain after an IDR-sized packet. Unset disables it |
| `WMEDIA_BENCH_LIVE_STILL_MISSES` | Allowed changed samples per 256-sample band after four near-static steps at low buffer credit. Requires reordered Live RDO. Try `40`. Unset preserves the usual threshold |
| `WMEDIA_BENCH_INTRA_SATD` | Set to `1` with `-angles` to score Intra4×4 and Intra8×8 directions with Hadamard costs. |
| `WMEDIA_BENCH_INTRA_PROBE` | `bits[,change_percent[,cadence_min_change]][,rdo]` for the P-picture intra probe. Use `12,0` for unconditional probing with CAVLC mode decision or High RDO. Adaptive activation (`12`) requires High RDO. Live can use `12,250,6` to also detect recurring motion followed by near-repeats. Append `,rdo` (e.g. `12,0,rdo`) to let Intra8×8 compete with the High RDO shortlist and charge actual CABAC bits. Unset disables it |
| `WMEDIA_BENCH_SCROLL` | High profile screen captures. Long vertical search distance in pixels, 49–256. Unset disables the search |
| `WMEDIA_BENCH_VBV_SKIP` | Live only. Credit threshold in percent, initial QP and peak RMSE, e.g. `25,46,96`. Append `,retry` to wait for a P picture to exceed the budget at QP 51. Unset disables the relaxation |
| `WMEDIA_BENCH_P_VECTOR_RATE` | Recent-reference P vector price in sixteenths of the SATD bit price, 0–16, default 16 |
| `WMEDIA_BENCH_OLDER_SEARCH` | `threshold,bits` selects two P references for buffered RDO. Try `64,1` for the SATD price multiplier and the older reference overhead. |
| `WMEDIA_BENCH_INTER8_RATE` | P-picture 8×8 luma trellis weight in sixteenths of the RDO price. Zero disables the trellis. Append `,local` to a nonzero weight to reduce it in low-variance 8×8 regions for both transform sizes. Requires RDO. |
| `WMEDIA_BENCH_INTRA_TRELLIS` | Set to `1` for local CABAC pricing on 4×4 and 8×8 intra luma in High RDO. The final mode comparison retains the normal bit price. |
| `WMEDIA_BENCH_B_TRELLIS` | Set to `1` to apply inter luma trellis pricing to B pictures with RDO and a nonzero `INTER8_RATE`. Includes 4×4 blocks when `INTER4_TRELLIS=1`. |
| `WMEDIA_BENCH_INTER4_TRELLIS` | `1` also prices nonempty 4×4 P inter blocks with the same nonzero `INTER8_RATE`. See [Recording results](research/video/enc/common/mode_decision.md#trellis-on-p-pictures). |
| `WMEDIA_BENCH_CAVLC_I16` | ZeroLatency with mode decision. Try `2` to select Intra16x16 on smooth blocks. Unset keeps Intra4x4 |
| `WMEDIA_BENCH_INTER_PRICES` | Baseline/Main early skip QP discount, vector bit price cap and 4×4 residual price in sixteenths. Defaults to `0,12,16` |
| `WMEDIA_BENCH_ABR` | Soft feedback QP ceiling, release credit percentage, percentage points per QP step and recovery frames. Append `,overshoot` to `43,60,6,60` for a larger response to heavy packets or `,qstep` for a smoothed inter rate estimate |
| `WMEDIA_BENCH_COARSE` | ZeroLatency coarse-QP vector price cap and quadratic skip growth. Try `24,6` |
| `WMEDIA_BENCH_SPARSE_HINTS` | Set to `1` to screen strip translations with a 16-sample subset before the 256-sample comparison. Off by default. |
| `WMEDIA_BENCH_PARTITION_NEIGHBORS` | Set to `1` to share unrounded neighbouring motion vectors across detailed P partitions. Already active in High. |
| `WMEDIA_BENCH_PROJECTED` | Set to `1` to verify the combined axial subpixel minima, best axis and predictor with full SAD. Use `gradient` to add a [joint gradient estimate](research/video/enc/windows/live_and_zero_latency.md#更准的亚像素搜索) when the best axis wins. |
| `WMEDIA_BENCH_DC_PENALTY` | Set to `1` to penalize 8×8 luma bias in the P motion shortlist or `0` to disable it. The [live-refined preset](research/video/enc/windows/live_and_zero_latency.md#更准的亚像素搜索) combines this with gradient refinement on top of `live-balanced`. |
| `WMEDIA_BENCH_PARTITION_PROBE` | Local 8×8 motion search thresholds, e.g. `16,6,2`. Probe above 16 estimated bits or above 6 bits and twice the cheapest quadrant SATD. Unset probes all detailed quadrants |
| `WMEDIA_BENCH_MOVING_SKIP` | ZeroLatency nonzero P_Skip checks. Use `80,6,145,64` for the default luma MSE scale, 4×4 peak, energy and chroma MSE scale. See `MovingSkip` for units. Off when unset |
| `WMEDIA_BENCH_RESIDUAL_SKIP` | Set to `1` to check quantized residuals before motion search in a stationary run of ZeroLatency skips. Applies only to uncropped blocks with inferred zero motion at QP below 46 |
| `WMEDIA_BENCH_QUIET` | ZeroLatency quiet-band search. Require this many exact matches out of 256 luma probes in addition to the motion check. Try `96`, range 1–256, off when unset |
| `WMEDIA_BENCH_SKIP_RDO` | Additional P_Skip comparison after motion search. Try `8,256` for half the standard bit price and a per-plane MSE screen of one squared SATD bit price. An optional third field sets the minimum macroblock QP (0–51, default 0). Requires RDO. Off when unset |
| `WMEDIA_BENCH_ZERO_MVD_QP` | Minimum macroblock QP (0–51) to include the original whole-block predictor in High P mode decision when the inferred P_Skip vector is zero. Off when unset |
| `WMEDIA_BENCH_STRUCTURAL_RDO` | Contrast normalization of reconstructed luma AC error, 0 (default) to 16 (full weight). Requires RDO |
| `WMEDIA_BENCH_TEMPORAL_SEED` | Trace P search seeds through the queued motion fields. `1` follows the current block. `3` also tries the right and lower neighbours on unresolved blocks. Requires temporal AQ. |
| `WMEDIA_BENCH_TREE_ALLOCATION` | Set to `log` for [logarithmic allocation](research/video/enc/common/rate_allocation.md#a-logarithmic-scale) with two QP steps per doubling of effective dependency. [Recording](research/video/enc/common/rate_allocation.md#flat-areas-and-smoothing) also tracks colocated flat blocks and smooths the offsets across neighbours. Recording CRF weighs prediction errors against the nominal quantization step. Adds three to picture offsets in Recording CRF and two elsewhere. Set to `visibility` to weight both local and inherited demand with 8×8 contrast and use 2.5 QP steps per doubling. Live prices 87% of that demand. Requires temporal AQ. Unset keeps the original three thresholds. |
| `WMEDIA_BENCH_BALANCE_SLICES` | Set to `1` to choose row boundaries by sampled IDR texture. Keeps the configured number of worker bands. Off when unset |
| `WMEDIA_BENCH_MERGE_SKIPPED_SLICES` | Set to `1` to combine adjacent all-skip P bands into one slice at packet assembly. The configured number of slices still determines the parallel work partition. Off when unset |
| `WMEDIA_BENCH_CONTRAST_AQ` | Set to `1` for larger spatial QP offsets on slices with sustained contrast. Requires variance AQ |
| `WMEDIA_BENCH_SATD_REFINEMENT` | Test axial quarter samples when whole-block SATD exceeds this multiple of the bit price. Zero tests every nonzero cost after early exits. Requires High profile, subpixel search and mode decision |
| `WMEDIA_BENCH_B_DEBLOCK` | Set to `1` to filter B pictures inside each slice, including reference midpoints. Requires B pictures |
| `WMEDIA_BENCH_B_TEMPORAL` | Minimum slice QP for temporal direct prediction at an eligible midpoint, 0–51. Requires B pictures and RDO. Unset keeps spatial direct prediction |
| `WMEDIA_BENCH_B_TEMPORAL_8X8` | Set to `1` to project separate vector pairs per 8×8 quadrant. Requires `WMEDIA_BENCH_B_TEMPORAL` |
| `WMEDIA_BENCH_B_TEMPORAL_COVERAGE` | Minimum percentage of local non-skipped projections in the future band, 1–100. Requires `WMEDIA_BENCH_B_TEMPORAL`. |
| `WMEDIA_BENCH_B_SPATIAL_PROBE` | Maximum spatial direct SAD as a percentage of selected motion cost, 1–100. Requires B pictures and RDO. |
| `WMEDIA_BENCH_B_INTRA` | Set to `1` for an Intra8×8 comparison on B pictures, including reference midpoints. Requires B pictures and RDO. |
| `WMEDIA_BENCH_B_CHALLENGERS` | `intra` compares a split, Intra8×8 and Intra16×16 on expensive B blocks. `all` adds Intra4×4, the other direction and the inferred motion without residual. Requires B pictures and RDO. Unset keeps one alternative. |
| `WMEDIA_BENCH_B_PAIR_QP` | Maximum controller QP for conventional and moving Live pairs, e.g. `32,44`. Defaults to `32,40`. Requires Live with B pictures |
| `WMEDIA_BENCH_B_PARTITION` | Estimated price per additional B partition, requires B pictures |
| `WMEDIA_BENCH_B_PAN` | One percentage limits motion over eight pixels per step. One `percent,pixels` pair checks composed anchor paths. Two pairs such as `6,24,12,48` check each step against the first pair and the complete path against the second. Requires temporal AQ and B pictures. Unset disables both checks |
| `WMEDIA_BENCH_INTER_SEARCH` | `independent` searches both B reference lists separately. `projected` combines regional P search with fractional proposals and early mode decisions. `coupled` shares motion between lists on disposable B pictures when predictions agree. `hierarchical` adds a quarter-resolution P and B motion field and trajectory checks. `thorough` adds motion search on the older P reference and tests Intra16×16 on contested blocks with RDO. These strategies widen the anchor search and require High profile, subpixel motion and mode decision. Unset uses the local search. |
| `WMEDIA_BENCH_INTRA_CLUSTERS` | `neighbours,qp,percent`, for example `2,36,60`. Runs the additional P trials of `thorough` where at least this many neighbours are intra, up to this block QP and until this share of the slice is intra. Requires RDO. |
| `WMEDIA_BENCH_P_SUB` | Estimated price per P subdivision below 8×8, requires RDO |
| `WMEDIA_BENCH_B_PYRAMID` | Reference B QP offset, requires `-b3` and reserves two initial DTS slots. Append `,adaptive` to shorten groups on unreliable motion and use B2 as a reference in two-B groups. Requires temporal AQ for the adaptive option |
| `WMEDIA_BENCH_B_SPARSE_GROUPS` | Set to `1` to allow small local changes to bridge repeated pictures and adapt Recording CRF picture offsets. Requires temporal AQ and B pictures |
| `WMEDIA_BENCH_B_FULL_SPAN` | Set to `1` to select the longest eligible B group. Requires B pictures |
| `WMEDIA_BENCH_B_ANCHORS` | Four relative anchor costs in tenths for Recording with `aq-tree-b3-rdo`, default `10,11,16,23` |
| `WMEDIA_BENCH_FRAME_DEPTH` | Schedule up to this many pictures on the shared pool within the existing lookahead, 1–10 for Live and 1–40 for Recording. Requires B pictures and fixed slice boundaries. Takes precedence over both overlap switches |
| `WMEDIA_BENCH_OVERLAP` | `1` overlaps independent lookahead analysis on the injected Rayon pool, requires temporal AQ |
| `WMEDIA_BENCH_PARALLEL_B` | `1` prepares the first B picture's spatial AQ and forward hints during anchor coding. Requires `-b`, `-b2` or `-b3`. Also allows independent disposable B pairs to run together |
| `WMEDIA_BENCH_B_QP` | Disposable B offset and extra outer offset in a three-B group, e.g. `6,4`. Defaults to `9,0` |
| `WMEDIA_BENCH_B_DEPENDENCY` | Future anchor protection in sixteenths of a QP step, requires temporal AQ and B pictures |
| `WMEDIA_BENCH_ZERO_PENALTY` | Signed zero displacement penalty in estimated bits, `3` selects the current game weighting |
| `WMEDIA_BENCH_SEARCH` | Diamond iterations, early exit divisor and partition threshold, default `4,5,180` |
| `WMEDIA_BENCH_PARTITION_FLOW` | Optional P partition refinement. Use `10,4,0` for gain in eighths, correction limit in quarter pixels and minimum quadrant SATD in bit-price units |
| `WMEDIA_BENCH_LIVE_BUDGET_US` | Positive Live receive budget in microseconds, off by default |

Timed feedback is diagnostic only. `reduced_search_pictures` counts outputs under a smaller search cap, including pictures that might never need a diamond search. Timing can change the bitstream. Keep these runs separate from fixed-policy hash checks.

## Run

Every command explains its arguments with `--help`. Options can stand before or after the other arguments.

From the repository root, pass a new directory, even width and height, a positive frame rate (integer or ratio such as `30000/1001`) and a frame count. An optional final argument supplies a packed, planar 8-bit I420 file. The harness reads exactly the requested number of frames from the beginning. Otherwise it generates deterministic moving edges, gradients and texture.

```sh
cargo run --release --locked -p wmedia_bench -- enc h264 compare target/p0_720 1280 720 60 60
cargo run --release --locked -p wmedia_bench -- enc h264 compare target/p0_1080 1920 1080 60 60
```

The output directory must not already exist. Retained data includes the input, two elementary streams per QP, the latest reconstruction and decode scratch files, command and version logs, per-frame timing CSVs, `points.csv` and `bd_rate.csv`. Reserve disk space for at least three uncompressed sequences plus all streams. The log includes an FNV-1a 64-bit input fingerprint for reproducibility.

## Inter mode

Use `--inter` to enable filtered IDR/P coding with a 60-frame GOP. In this mode x264 uses `--keyint 60 --no-scenecut` and its default loop filter. The other settings, verification, measurements and output files follow the protocol below.

```sh
cargo run --release --locked -p wmedia_bench -- enc h264 compare --inter target/p1_720 1280 720 60 60
cargo run --release --locked -p wmedia_bench -- enc h264 compare --inter target/p1_1080 1920 1080 60 60
```

For a supplementary sweep, use `--qps 18,22,26,30,34`. Supply at least four strictly increasing integers from 1 through 51. Keep the default sweep alongside any narrower comparison.

## Default intra-only measurement protocol

1. Run QP 18, 24, 30, 36 and 42 once each. Both encoders use one thread, Baseline, all IDR, CAVLC and no loop filter. Reference arguments include `--preset veryfast --tune zerolatency --profile baseline --keyint 1 --threads 1 --ipratio 1 --no-deblock`. No VBV. Count all Annex B bytes, including headers.
2. Report wmedia throughput as frames divided by total send/receive time, excluding input fill, file IO and verification. Record elapsed nanoseconds and packet size per frame. The x264 speed comes from its own summary and has a different timing boundary. Shared CI runner speeds are diagnostic only.
3. Decode both streams in an external FFmpeg process. Require the expected number of bytes and compare every visible Y, U and V byte of wmedia reconstruction with the decode. Compare each decode to the original with FFmpeg's aggregate PSNR, SSIM and optional default libvmaf model.
4. Fit PCHIP to natural log bitrate as a function of quality. Use PSNR directly, -10 log10(1 − SSIM) and -10 log10(1 − VMAF/100). Integrate analytically over the intersection of the two quality ranges. A positive BD-rate means extra bitrate for wmedia. Report `n/a` for missing, non-finite, duplicate, non-monotone, disjoint or insufficient points. Saturated metrics can make small differences unstable.

This tests intra-only correctness and establishes a repeatable baseline. P2 will require speed matching, realistic sequences, High profile and inter prediction. A single synthetic run cannot establish that release target.

## Local motion and live control

Run the [standalone example](examples/live.rs) with a new output directory. Each case writes an Annex B stream, the encoder's visible I420 reconstruction and rows in a shared CSV. It uses the public encoder API and checks timestamps, keyframe placement and a separate integer VBV budget including filler. The example needs no external executable. The comparison below uses an external FFmpeg process.

```sh
cargo run --release --locked -p wmedia_bench --example live -- target/live
for case in local cut idr drop; do
  ffmpeg -v error -xerror -err_detect explode -i "target/live/$case.264" -fps_mode passthrough -pix_fmt yuv420p -f rawvideo pipe:1 | cmp - "target/live/$case.yuv"
done
```

Append a slice count after the directory to exercise High with all coding tools, for example `--example live -- target/high-live 4`. All four synthetic inputs are 640×360, 30 fps, 30 frames, GOP 60. Frame indices start at zero. Timing covers synchronous send and receive. Input generation, reconstruction checks and file writes are outside this window.

- `local` moves a textured rectangle diagonally by 11 and 7 pixels, then reverses it. CQP 26.
- `cut` switches from flat grey to a high-contrast texture at frame 20. CBR 3 Mbit/s with a 480 kbit buffer.
- `idr` scrolls by three rows per frame and forces an IDR at frame 12. CBR 2 Mbit/s with a 2 Mbit buffer.
- `drop` repeats `idr` and lowers the target to 1 Mbit/s immediately before submitting frame 12. Buffer capacity stays unchanged.

## Quality at common bitrates

A change to rate control can shift the measured bitrate range and therefore the quality interval used for BD-rate. Compare two builds directly as a second check. Start with two complete [track quality CSVs](research/video/enc/protocols/tracks_protocol.md) that use the same clips, windows, ladder, metric versions and pinned control rows.

For ZeroLatency and Live, check quality at the same requested bitrate first. Each row reports the percentage of target used by the control and both builds, followed by new minus old PSNR, SSIM in dB and VMAF. A saturated SSIM has no finite dB difference. Use `--curves` to pair the two builds for interpolation at common measured bitrates. This labels the older stream as `reference` in a separate diagnostic file.

For Recording, the same CRF can produce very different file sizes. Use `--rates` to check the change in stream bitrate at each CRF, expressed as a percentage of the old bitrate. Positive values mean larger files for the same duration. Measure compression efficiency separately with `--curves`. The rate check also works at fixed bitrate targets in the other two modes.

```sh
B=crates/wmedia_bench
python3 "$B/tools/bench.py" video enc h264 delta live old/quality.csv new/quality.csv > target/delivery.csv
python3 "$B/tools/bench.py" video enc h264 delta recording old-rec/quality.csv new-rec/quality.csv --rates > target/rates.csv
python3 "$B/tools/bench.py" video enc h264 delta live old/quality.csv new/quality.csv --curves > target/paired.csv
cargo run --release --locked -p wmedia_bench --example track_bd -- --quality-delta --full-precision target/paired.csv
python3 "$B/tools/bench.py" video enc h264 delta live old/quality.csv new/quality.csv --by-content target/release/examples/track_bd
python3 "$B/tools/bench.py" video enc h264 delta recording old-rec/quality.csv new-rec/quality.csv --shared-quality target/release/examples/track_bd
```

Use `--shared-quality` when the builds cover different parts of the control curve. It fits each curve on its original samples and integrates all three over the same quality interval for each clip and metric. The output includes the interval, the percentage of the control's quality span it covers, and the BD-rates for old versus control, new versus control and new versus old. For example, moving from 50% to 20% excess rate saves 20% of the old stream's bits on that interval. Missing overlap or an invalid curve yields `n/a`. Keep the original two-curve scores for the acceptance gate.

`track_bd --quality-delta` reports the candidate's mean quality change over the shared log-bitrate interval in PSNR dB, SSIM dB and VMAF points. Positive values favour the candidate. The tool interpolates quality as a function of log bitrate with shape-preserving cubics. It requires four or more strictly monotone points on each curve and reports `n/a` for invalid curves or no interval in common. Always inspect the measured rate ranges too. The [track gates](research/video/enc/protocols/tracks_protocol.md) continue to use the default BD-rate calculation.

`--by-content` gives each work one vote. It averages the measured-rate differences across the supplied windows and resolutions of each locked `content_id`, then reports the median across works. A missing metric in any window leaves that work out of that metric only. Check `valid_contents` against `contents`. The two omission columns show the range of medians after leaving out any one valid work. This measures sensitivity to individual works within the sample. It cannot estimate performance on unseen material. The clip-level gates still apply separately.

### Repeating the control

Threaded x264 can produce different Live streams at the same target. To check the effect on a borderline result, keep every decoded wmedia observation and rerun just the reference with the original inputs and options. For a development-only sweep with the four standard points, use

```sh
B=crates/wmedia_bench
python3 "$B/tools/bench.py" video enc h264 sweep live quality --split dev --side reference > target/reference-replay.csv
python3 "$B/tools/bench.py" video enc h264 delta live dev/quality.csv target/reference-replay.csv \
  --control-replay target/release/examples/track_bd
```

The first CSV must contain both sides. The second must contain exactly one new reference row for each original point, including any extensions. The output counts changed control hashes per clip, gives the largest absolute percentage change in control bitrate relative to the original and reports the two sets of full-precision BD-rates. Each comparison uses its own quality overlap. Missing metrics stay `n/a`. Keep the original scorecard and report any change of pass status separately. Normal build comparisons still require identical controls.

### Cost of disabling MB-tree in x264

Measure the reference against itself. For example, run the same locked development split at the four Recording CRFs with one extra switch in the second sweep.

```sh
B=crates/wmedia_bench
python3 "$B/tools/bench.py" video enc h264 sweep recording quality --split dev --side reference > target/medium.csv
python3 "$B/tools/bench.py" video enc h264 sweep recording quality --split dev --side reference --no-mbtree > target/medium-off.csv
python3 "$B/tools/bench.py" video enc h264 delta recording target/medium.csv target/medium-off.csv \
  --control-effect target/release/examples/track_bd
```

Positive BD-rate means disabling the tool cost bits at equal quality. The original CSV can also be a complete paired quality sweep. Only its reference observations enter the curves. The second CSV must contain exactly the corresponding reference points, with four or more per window. For Live, repeat any extra low point with `--half-rate` on the same development input and include it on both sides. Keep the ordinary reference fixed in the track scorecard. `--no-mbtree` is restricted to Live and Recording reference quality runs, excludes the validation and test splits, and keeps the preset's B settings. See [Recording tool sensitivity](research/video/enc/common/mode_decision.md#which-tools-matter-in-x264).

To compare the tool's effect in **both** encoders, integrate all four rate curves over one quality interval per metric. Use two paired tables with the same original control. The second supplies the changed wmedia observations. A third, reference-only sweep supplies the changed control.

```sh
python3 "$B/tools/bench.py" video enc h264 delta recording original/quality.csv variant/quality.csv \
  --tool-effect target/medium-off.csv target/release/examples/track_bd
```

The change columns compare each encoder with itself. The gap columns compare wmedia with the reference in each tool state. All four percentages use the intersection of the measured quality ranges, with the same interpolation as the track. Coverage is relative to the original reference span. A narrow interval may represent only the high-rate end. A nonmonotone curve or empty intersection gives `n/a` for that metric. Inspect per-clip rates before summarizing. Differences of medians do not measure the contribution of an individual tool.

### Recording at lower bitrates

For a separate development check, run each candidate at CRF 37, 42 and 47. Use the encoder, preset and inputs from its original four-point sweep. For example, with two preset names and binaries already selected, run the following from the workspace root.

```sh
B=crates/wmedia_bench
python3 "$B/tools/bench.py" video enc h264 sweep recording quality --split dev --side candidate --crf-tail \
  --encoder "$OLD_BIN" --preset "$OLD_PRESET" > target/old-tail.csv
python3 "$B/tools/bench.py" video enc h264 sweep recording quality --split dev --side candidate --crf-tail \
  --encoder "$NEW_BIN" --preset "$NEW_PRESET" > target/new-tail.csv
python3 "$B/tools/bench.py" video enc h264 delta recording old-rec/quality.csv new-rec/quality.csv \
  --shared-quality target/release/examples/track_bd \
  --crf-tail target/old-tail.csv target/new-tail.csv > target/ranges.csv
```

The two supplemental files must cover the same clips. They may cover a subset of the original sweeps. Each CRF 37 stream must match its original SHA-256 digest, bitrate and quality measurements. The output compares the selected clips with four, five and six candidate points, identified by `last_crf`. The control keeps its original four points. Inspect both the shared coverage and the change in BD-rate. Additional samples also affect interpolation near CRF 37. Keep the supplements outside the acceptance reports.

## Rate convergence and allocation checks

Both examples take 300 packed 352×288 I420 frames at 30 fps. `foreman.yuv` is one of the [regression inputs](research/video/enc/protocols/regression_inputs.md).

```sh
cargo run --release --locked -p wmedia_bench --example allocations -- foreman.yuv
cargo run --release --locked -p wmedia_bench --example soak -- target/soak foreman.yuv
ffmpeg -v error -xerror -err_detect explode -i target/soak/stream.264 -fps_mode passthrough -pix_fmt yuv420p -f rawvideo pipe:1 | cmp - target/soak/recon.yuv
```

`soak` needs a fresh directory and about 1.5 GB. It writes an elementary stream, the visible reconstruction and per-second counts. It checks timestamps, IDR placement and the VBV budget independently on every packet. The summary on stdout includes filler-free rates and ten-second windows within ±5% of the target. This tolerance is diagnostic.

`allocations` uses a development-only counting allocator on the current thread. The second pass measures input pool reuse, send, receive and two packet clones. It checks payload sharing and allocation-free input reuse, receive and subsequent cloning. The warm CQP run also checks for zero net growth and at most three allocation requests per frame on average. CBR decisions may change between passes. CI uses FFmpeg's synthetic `testsrc2` for the allocation checks.

## Frame comparisons

For each wmedia run, `latency_<qp>.csv` records the frame index, encode time in nanoseconds, packet size in bytes, PTS, DTS and IDR flag. The harness checks timestamps and random access against the configured GOP. For implementation changes, compare all fields except elapsed time along with the elementary stream and the reconstructed frames. See the [kernel notes](research/video/enc/mac/kernels.md#which-kernels-matter) for what these comparisons showed.

## Coding tool probes

Use `--probe QP --tools TOOLS` in place of `--inter` for a single wmedia measurement. The probe checks reconstruction with FFmpeg, logs the selected configuration and writes the same metrics without running x264 or fitting a curve. The cumulative settings are `baseline`, `cabac`, `subpel`, `modes` and `aq`.

Use `--inter --tools TOOLS` for a sweep. The x264 control stays on the original Baseline configuration to isolate changes in wmedia. An optional tool set after the input file selects the same configuration for `soak`.

```sh
target/release/wmedia_bench enc h264 compare --probe 30 --tools modes target/modes30 352 288 30 300 foreman.yuv
target/release/wmedia_bench enc h264 compare --inter --tools aq target/all-tools 352 288 30 300 foreman.yuv
cargo run --release --locked -p wmedia_bench --example soak -- target/soak-aq foreman.yuv aq
```

## High profile diagnostics

Combine `--inter --tools aq` or `--probe QP --tools aq` with `--high N` for N row slices and an equal x264 thread budget. For sweeps, the optional `--preset superfast|veryfast|faster` selects the external reference. The default is veryfast.

```sh
target/release/wmedia_bench enc h264 compare --high 4 --inter --tools aq --qps 22,27,32,37 target/high 1920 1080 60 120 game1080.yuv
```

### Shared pool and bitrate changes

The native `shared` example preloads 120 frames of 1280×720 or 1920×1080 I420 and compares scoped workers, one session using four pooled workers and two simultaneous sessions sharing those same four workers. All four runs must produce identical packets. Frame latency includes waiting on the pool. Each run uses QP 30 and four slices. Each pair starts at a barrier and runs without pacing.

The optional final slice count on `soak` selects High profile. The example writes `latency.csv` for individual packet times, sizes, IDR flags and rate steps in addition to the per-second summary.

```sh
cargo run --release --locked -p wmedia_bench --features rayon --example shared -- game1080.yuv 1080
cargo run --release --locked -p wmedia_bench --example soak -- target/soak-high foreman.yuv aq 4
```

## Encode-only process timing

Use `--encode-only QP` in place of `--probe QP` with a packed I420 file. This reads the specified number of frames directly, checks packet timing and flags, writes Annex B and a latency CSV, and prints send-through-receive fps. It skips source staging, reconstruction output, external tools and metrics. Check the output against a separate verified probe before interpreting the timing.

The [Mac screen driver](tools/video/enc/mac_screen.py) times both command-line processes from launch to exit, including input reads and stream writes. It requires Python 3 and x264 on PATH. Use the six [protocol inputs](research/video/enc/protocols/regression_inputs.md) named `game720.yuv`, `game1080.yuv` and likewise for `camera` and `screen`.

```sh
cargo build --release --locked -p wmedia_bench
python3 crates/wmedia_bench/tools/video/enc/mac_screen.py target/release/wmedia_bench target/inputs target/screen
```

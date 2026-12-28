# CPU frames and file audio for ChiyoCast Universal

English | [简体中文](UNIVERSAL.zh.md)

Use revision `a23521da73b3a8c9778dccbd9cc55a560153ed41` for P2-1 and P1-3. All end-to-end checks and timings used this revision on `feat/universal-media-import`. Later commits only add DSP verification and documentation. After a squash merge use the corresponding main commit. The application can point Cargo at a local checkout of `crates/wmedia`. A Git dependency needs the commit in a repository accessible to the consuming build.

Start with CPU frame conversion and audio from WAVE, MP3, FLAC, single-stream Ogg Vorbis or Opus, and AAC in M4A or MP4. HE-AAC is opt-in. Defer MKV and WebM sound tracks until the [timing limitations](#compatibility-and-follow-up) are resolved.

## First run

Run these examples from the repository root in a POSIX shell. FFmpeg only makes the two input files. To use existing files, substitute their paths and choose track IDs from the probe.

```sh
demo=$(mktemp -d)
ffmpeg -v error -nostdin -f lavfi -i "anoisesrc=r=44100:seed=47,atrim=end_sample=1003" -ac 1 -c:a pcm_s16le "$demo/short.wav"
ffmpeg -v error -nostdin -f lavfi -i "anoisesrc=r=48000:seed=47,atrim=end_sample=48013" -ac 2 -c:a aac -movie_timescale 48000 "$demo/only.m4a"
cargo run --release --locked -p wmedia --features scale --example scale
cargo run --release --locked -p wmedia --features scale,h264_enc --example scale_encode
cargo run --release --locked -p wmedia --features audio_file --example audio_file -- "$demo/short.wav" 333 1
cargo run --release --locked -p wmedia --features audio_file --example audio_file -- "$demo/only.m4a" 24007 1
```

| Example | Expected result |
|---|---|
| [scale](examples/scale.rs) | Padded 1080p NV12 → 640×360 RGBA8, 921,600 tight bytes, RGB matrix 0 and full range |
| [scale_encode](examples/scale_encode.rs) | Pool slot → BT.709 limited YUV420P → Annex B IDR. PTS 1 at 1/30 s becomes 3,000 at 1/90,000 s |
| [audio_file](examples/audio_file.rs) WAV | 1,003 frames at 44.1 kHz mono, 670 from sample 333, then 1,003 again |
| Same example, M4A | 48,013 frames at 48 kHz stereo, 24,006 from sample 24,007, then 48,013 again |

## Cargo features and ownership

The facade has no default codecs. For a sibling checkout named `wmedia`, a local dependency can look like this.

```toml
wmedia = { path = "../wmedia/crates/wmedia", default-features = false, features = ["scale", "audio_file"] }
```

| Features | Application boundary |
|---|---|
| `scale` | Core and DSP only. A reusable [plan](../wmedia_scale/README.md) borrows its input and output until the call returns. `h264_enc` is needed only for the encoder example. |
| `format` | Probe or demux, including Opus and Vorbis headers. No audio or video decoder required. The host supplies file length and byte windows. |
| `audio_file` | Includes `format`, the new [file decoder](../wmedia_audio_file/README.md) and [Vorbis decoder](../wmedia_vorbis/README.md), AAC-LC and Opus. No video decoder, device, GPU or resampler required. |
| `audio_file,he-aac` | Opt in to SBR and parametric stereo. With the feature off, declared HE-AAC fails explicitly. In-band extensions leave the LC core audible. Check the feature union of the whole build. |

1. **Analysis and encoding**. Use separate plans as needed. Rebuild on changes to size, layout or color. `Plan::passthrough` lets the host reuse a matching frame. External planes use positive byte strides. `Plan::frame` takes a pool slot, freezes it and propagates PTS, time base, damage and resolved color. Raw planes have no frame metadata. Set the encoder color from `plan.output().color`. Only discard straight alpha explicitly. Compositing, crop, orientation, tone mapping and texture synchronization stay in Universal.
2. **Playback**. In a shared `FileSession` stop at `Event::Info` for a probe. Route one stable track ID to `FileDecoder`. Send preroll, retain a rejected packet on `Full` and drain through `End` after finishing. Consume every returned sample exactly once. Inspect `pcm.media()` and `decoder.speakers(pcm.media())` before handing off each block. An unknown layout needs an application policy.
3. **Navigation**. Add the relative position to the rescaled file start once. Pass the same absolute timestamp to `seek` and the new decoder. Request `scan()` explicitly for `NeedsScan`. Clear old decoder and resampler queues on a jump. For a seamless loop preserve resampler history and round accumulated endpoints. Forty passes of the short WAV yield 40,120 source frames. Universal should obtain 43,668 at 48 kHz.
4. **Errors**. An unreadable track has a reason and, for MP4 or WAVE, its original tag. Other tracks remain selectable. A failed packet ends playback of that track until reset. A structural error or failed scan requires a new reader. Previously delivered PCM is the valid prefix. Never fill a broken packet with silence.

## Verification from 2026-12-27 – 2026-12-28 UTC

The same revision passed the P2-1 and P1-3 Release checks on GCP Linux x86-64 (C2D, AMD EPYC 7B13) and arm64 (C4A, Axion), then on an Apple M1 (macOS 27.2.1). All used Rust 1.100.1. FFmpeg was `n9.1-63-g97bfcd7fe3` on Linux and `7.1.1` on macOS. Both builds of the decoder were exercised on each host. The first-run examples above produced the listed counts.

The `wasm32-unknown-unknown` build also ran in Node 24.22.1 on the Mac. The scale example and an in-memory test using six generated 48 kHz stereo files (WAVE, FLAC, MP3, Vorbis, Opus and AAC-LC) passed. Each file yielded 48,013 frames, then 24,006 after seeking, then 48,013 on replay. This check covers WebAssembly execution without browser APIs.

### P2-1 · CPU video

- **S1–S5** passed the [public tests](../wmedia_scale/tests/conversion.rs) for padded planes, odd edges, BT.601/709 colors, the four-by-four matrix, metadata, buffer reuse and invalid inputs. The 2×2 gray average was 96. For the padded HD NV12 case the maximum and mean absolute differences from the independent reference were 1 and 0.0000022 byte levels.
- **S7** covered camera byte order and odd-width rejection, straight YUVA with transparent edges, BT.2020 NCL and Catmull–Rom. Maximum and mean errors in byte levels were 0 and 0 for the YUY2 and cubic patterns, 1 and 0.0555556 for the BT.2020 pattern. Unscaled alpha was exact.
- **S6** used one thread and three alternating rounds of 30 conversions per backend. The table shows per-frame medians for both paths and the setup cost of the automatically selected path. Every byte including padding matched the portable path. All four paths made zero warm allocations and zero extra full-frame copies. Only the resize retained filter tables. Inputs and outputs are excluded. AVX2 or NEON accelerates UV packing and splitting. Both color paths share the portable arithmetic.

Additional [DSP tests](../wmedia_dsp/README.md#cpu-pixel-conversion) exercised 2,048 randomized chroma rows per host with independent plane offsets, including rejected layouts. All 12 Criterion cases passed in test mode. These smoke checks have no speed threshold.

All inputs are 1920×1080. Only NV12 → RGBA resizes to 640×360. Plan construction is paid once per configuration.

| Host | Conversion | Setup µs | Setup allocations | Workspace B | Auto µs/frame | Scalar µs/frame |
|---|---|---:|---:|---:|---:|---:|
| x86 | RGBA → YUV420P | 7.980 | 0 | 0 | 16575.0 | 16540.2 |
| x86 | NV12 → RGBA | 22.000 | 4 | 24000 | 5230.0 | 5229.4 |
| x86 | YUV420P → NV12 | 7.640 | 0 | 0 | 98.6 | 96.9 |
| x86 | NV12 → YUV420P | 7.550 | 0 | 0 | 96.6 | 746.7 |
| Arm | RGBA → YUV420P | 1.062 | 0 | 0 | 11581.2 | 11591.3 |
| Arm | NV12 → RGBA | 10.215 | 4 | 24000 | 3952.3 | 3951.6 |
| Arm | YUV420P → NV12 | 0.968 | 0 | 0 | 118.6 | 125.4 |
| Arm | NV12 → YUV420P | 0.821 | 0 | 0 | 90.8 | 89.8 |
| M1 | RGBA → YUV420P | 2.750 | 0 | 0 | 8983.3 | 8985.2 |
| M1 | NV12 → RGBA | 9.958 | 4 | 24000 | 3093.2 | 3089.2 |
| M1 | YUV420P → NV12 | 3.209 | 0 | 0 | 94.8 | 114.2 |
| M1 | NV12 → YUV420P | 5.458 | 0 | 0 | 102.6 | 109.2 |

### P1-3 · File playback

All three machines probed 23/23 original development files. Twenty were audio only, two were MP4 with video and one WebM was probe only. Of the 22 audio tracks, 11 were `Ready` and 11 needed an explicit `scan()` for random access. Sequential playback did not require that scan. Each host checked 132 seeks. Every seek matched sequential decoding with zero PCM error, including the last sample, end and past end. Seven lossless tracks also matched the independent f32 hashes. For the other 15 tracks the sequential run checks navigation. The additional generated signals and ISO vectors below check absolute timing and output format.

| Case | Observed on all three hosts |
|---|---|
| A1.1–A1.2 | Content detection worked without a suffix and with a misleading one. Covers did not block playback. WAVE 8/16/24/32-bit integer, float32 and FLAC 16/24-bit matched independently converted samples, including asymmetric channels, peaks and short tails. |
| A1.3 | Each host located all 42 independent left/right bursts at zero lag across CBR and VBR MP3, Vorbis, two Opus files and two AAC-LC modes. Minimum correlation ≥ 0.8549. On the common span, relative RMS against FFmpeg was ≤ 1.5 × 10⁻⁶ for MP3, Vorbis and LC with PNS off, ≤ 0.00367 for Opus. |
| A1.3 HE | The declared and in-band versions matched with HE enabled. SBR gave 1,544,192 frames at 48 kHz stereo. PS gave 434,176 at 32 kHz, switching from mono to stereo at 216,126. With HE disabled, declared HE failed explicitly and implicit HE played the 24/16 kHz LC cores. |
| A2.1 | Identical AAC packets yielded 144,013 identical frames in M4A, MP4 with unsupported video, a cover, and a 12,000-sample empty edit after accounting for the shift. `bipbop-late` began at 25,313 on its 22,050 Hz clock. |
| A2.2–A2.3 | Across 204 additional seeks per host on generated files and ISO vectors, RMS error versus sequential playback stayed below 2.0 × 10⁻⁹. A 312-frame Opus pre-skip left 48,013 frames, a seek to 24,007 left 24,006 and two passes gave 96,026. A −6 dB gain applied once. Forty 1,003-frame WAV loops gave 40,120. |
| A3.2 | Malformed sizes, truncated headers, excessive ID3 tags and unsupported codecs gave distinct errors. A truncated MP3 delivered 24,192 valid frames before failure. A bad Ogg end CRC yielded none. FLAC stopped before the damaged block. An unsupported `alac` track left AAC track 2 playable with identical PCM. |

The damaged FLAC test flips the last CRC bit of a 9,893-frame file. The two Linux runs delivered 8,192 frames (2 × 4,096) and the Mac delivered 9,216 (2 × 4,608). Independent packet positions from ffprobe confirmed that the rejected final block started at exactly those offsets. The FFmpeg versions used different block lengths.

The main MP3 checks both yielded 144,113 frames. With a 13-sample tail, the Linux encoders wrote 1,186 discard samples over two packets while the Mac encoder wrote 1,152. Both decoders returned the length specified by each file (144,013 and 144,047). No fixed correction is applied.

Before revision `a23521d`, the AAC-LC seek on the Mac had RMS error 0.00765 with perceptual noise substitution (PNS). Noise generation now follows track position so the same seek reproduced sequential PCM exactly, even after a 250 ms edit. For the PNS input, synthesized noise differs by decoder. Relative RMS against FFmpeg was 0.2215–0.3146, and the largest channel energy difference was 0.00435 dB. Both are measured on the common span.

For HE-AAC, external comparison gave the best alignment at a 962-frame synthesis delay. On the stereo part of the PS vector, sampled relative RMS was about 0.05913. The baseline PS decoder omits phase differences. Report this separately from seek accuracy. Two late-SBR variants switched clocks without overlapping PCM. For example, 108,544 frames at 16 kHz ended exactly at tick 217,088 at 32 kHz.

### A3.1 · Range reads and memory

Two 180-second 48 kHz CBR MP3 files, with a seek to absolute tick 7,200,037. Each cell reports **additional bytes read / peak live heap bytes**, measured on Linux x86-64 using exact requested windows. Extra reads include repeated ranges. Each peak includes the host buffers and prerequisite steps of its isolated run. The separate scan column counts only the requested scan. Per-process RSS and every half-open interval are in the regenerated traces and JSON.

| MP3 | File bytes | Probe | First PCM | Explicit scan | First PCM after seek |
|---|---:|---:|---:|---:|---:|
| Direct | 2,880,768 | 65,539 / 80,321 | 65,536 / 104,422 | 0 / 80,322 | 65,536 / 113,089 |
| No index | 2,880,384 | 65,539 / 74,367 | 65,536 / 100,324 | 2,891,648 / 343,749 | 65,536 / 343,743 |

Both probes read [0,65536) and three bytes 128 bytes from the end. The seek reads started at byte 2,384,256 and 2,386,944 respectively. The second file required one prior scan. The 16,317,700-byte `cover-flac` probe read only 65,536 bytes. Sequential playback used 181,801 peak heap bytes.

### Whole-file timing

The unit is valid playback duration divided by wall time. Each side starts a new process, probes the file, reads one track, decodes it to a discard sink and exits. Three rounds alternate order. The table summarizes the 22 per-track medians. Process launch dominates many short inputs. These figures have no pass threshold and should only be used to track this end-to-end operation. Use the codec benchmarks for decisions about decoder performance.

| Host | wmedia median | FFmpeg median | wmedia min | wmedia max |
|---|---:|---:|---:|---:|
| x86 | 726.4× | 197.6× | 125.5× | 3146.8× |
| Arm | 757.7× | 266.4× | 153.3× | 4413.2× |
| M1 | 478.7× | 52.3× | 35.7× | 3247.1× |

## Reproduce the checks

Run the checks from the checkout containing this guide. On the runtime revision alone, skip the first two commands for the later DSP tests. Use the pinned Rust toolchain, Python 3.14, curl, FFmpeg and ffprobe with the encoders in the [generator instructions](../wmedia_bench/README.md#generated-file-checks). Use Cargo’s default target directory and choose empty evidence directories. Only `sync` downloads missing inputs. Keep media outside Git. The [23 original development files](../wmedia_bench/datasets/README.md#complete-files) total 33,664,661 bytes. No holdout is used.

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

Use the [scale](../wmedia_bench/README.md#cpu-pixel-conversion) and [file](../wmedia_bench/README.md#file-playback) speed commands on a quiet host. FFmpeg, ffprobe and the bench allocation counter are only for testing. Detailed range traces can be regenerated with the command above.

### Windows x64 handoff

Proposed PowerShell commands for the application team. These have not been executed on Windows. Use a clean checkout with curl, FFmpeg, ffprobe and the Python launcher on PATH.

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

## Compatibility and follow-up

- **API changes.** `PlaneMut` and `FrameMut::planes_mut` allow direct output. YUY2 uses its own CPU view. No hardware format was added. `MediaReader` recognizes more formats. `TrackInfo::codec_tag` preserves MP4 FourCCs and WAVE tags. A flat MP4 audio track's reported length now respects both the edit and available sample data. A rounded movie duration can therefore shorten. The existing raw AAC decoder only emits an extension tail on the new explicit drain path. Raw Opus and RTP behavior is unchanged.
- **Colors and layouts.** YUV420P, NV12, RGBA and BGRA work in all 16 directions, original size or resized. Use the [documented sampling rules](../wmedia_scale/README.md#color-and-sampling) for a GPU comparison. Same-size channel swaps preserve hidden RGB and alpha. Resizing filters premultiplied color and returns straight alpha. Premultiplied input, changing matrix or range between YUV formats, gamut conversion, HDR and tone mapping are unsupported. RGB24, BGR24, ARGB, GBRP and GBRPA require external conversion. Compatible producers and consumers may pass P010 through without scaling.
- **Sound.** [Per-format sample accounting](../wmedia_audio_file/README.md#time-and-trimming) applies to files only. No reliable MP3 edit means no guessed trimming. For low-rate MP3 the file can specify a range longer than the original signal. Ogg supports one logical stream, Opus and Vorbis mono or stereo, Vorbis floor 1 only. No ALAC, AIFF, APE, RF64, Ogg chaining or multiplexing. Multichannel AAC follows the signalled speakers, WAVE uses the supported channel mask and FLAC preserves file order with unknown speaker positions beyond stereo.
- **Mixed containers.** This handoff covers AAC audio in MP4. Other containers retain their own probing capabilities. In extra checks with FFmpeg 7.1.1 a Matroska AAC packet began at −21 ms. WebM Opus also started before zero. The reader reports a presentation start of zero while the external probe reports negative packet time. The additional `interop::matroska` comparison failed on macOS for both `ffa62c0` on main and this branch. Using those tracks directly with `FileDecoder` may deliver preroll and gaps from timestamp rounding. Keep those audio paths out of this integration. Video-only WebM probing is unaffected.
- **Seek cost.** The MP4 reader needs the movie index, including metadata, in memory. It never decodes cover art. The default index limit is 1 GiB. For a 64 MiB host window, use `MediaReader::new(size).with_mp4(|d| d.with_index_limit(64 << 20))`. In HE-enabled builds, MP4 with declared SBR or a core rate ≤24 kHz replays from the first audio packet to recover infrequent headers. Memory stays bounded, but work grows with distance even for low-rate LC. Handle cancellation between packets. For ordinary 44.1/48 kHz LC use indexed preroll.
- **Distribution.** No new third-party runtime crate. Keep the [mp3dec MIT notice](../wmedia_audio_file/LICENSE-mp3dec), [DSP notice](../wmedia_dsp/LICENSE-libvpx) and the [existing notices for enabled components](../../README.md#license-and-intellectual-property), including the container readers, Opus, AAC and H.264 as applicable. Media cache and test executables are separate from the application.
- **Universal checks still open.** Run Windows x64 on the application team's machine. Exercise real cameras, alpha edges, CPU/GPU color parity, one conversion per derived size and encoder pool reuse. In Desktop and native Offscreen, verify pause/resume, replacement, looping, seek cancellation, the 48 kHz graph and mix timing. Browser permission and playback require a separate run.

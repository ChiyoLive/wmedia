# Changelog

Changes that break commands, file formats or measuring rules of this harness. It is a private tool without compatibility code, so everybody uses the latest version. Rebuild an older encoder with the current harness when you compare against it.

## Unreleased

- New component `mux ts` with the container `ts` of `wmedia_bench mux`. It writes MPEG-TS with the live writer. Other records and commands are not affected.
- The codecs of Windows are new backends: `video dec h264 --backend mf`, `video enc h264 --backend mf-software` and `mf-hardware`, and `--backend mf` of `audio dec aac` and `audio enc aac`. `wmedia_bench` has the same names, and `enc h264 run` the option `--quality` for them. Earlier records and commands are not affected.
- `wmedia_bench dec aac` ends each repetition with the end of the stream, because a decoder can return its last block only there.
- Features now use underscores: `he-aac` is `he_aac_dec`, `residual-stats` is `residual_stats` and `scale-candidates` is `scale_candidates`. `file_audio` prints `he_aac_dec=` in its first line.
- `video scale` defaults to `--reference portable`. Version 3 compares output with the common `fearless_simd` implementation. The native control remains libyuv. `--reference scalar` is available only to read historical v1 reports. Native v2 results retain their original error reference. Rebuild `scale_cpu` before use.

- `references sync` and `status` include libyuv 1991 by default. Name individual libraries to limit setup. `video scale` gains `--reference libyuv`, `--candidates`, `--csv`, `--require-target` and `i420-half`. The v2 protocol keeps native comparisons separate from the existing scalar histories.

- The AAC-LC file generator explicitly checks both settings of perceptual noise substitution, including seek repeatability and an empty edit.
- Generated CBR and VBR MP3 checks now separate exact source length from files whose end edits span a packet boundary. Both cases retain exact frame counts.
- File checks use the active PCM clock at each seek and verify late activation of SBR without overlapping output.
- The `file_audio` probe identifies unsupported tracks with their original tag and reason and includes the declared audio clock.
- `tools/file/interop.py` checks generated audio files and ISO extensions in both feature configurations.
- `file check`, `file speed` and `file report` use the complete-file lock. Build the `file_audio` example with `he-aac` to include the extension vectors. `file/v1/process-audio` measures whole invocations separately from codec-only throughput.

- `video scale` measures generated conversions against the portable kernels, including setup, workspace, warm allocations and frame time. Build the `scale_cpu` example first.
- [Complete files](datasets/README.md#complete-files) use a third recipe and lock pair, `av.file.csv` and `av.file.lock.csv`. Each input keeps all original bytes. Clip and elementary stream protocols stay unchanged.

- Opus encoding and decoding and software VP8/VP9 decoding now default to [two speed controls](README.md#dual-speed-comparisons). Use `bench.py references sync` first. This builds libopus 1.6.1 and libvpx 1.17.0 from checked archives. Build the Rust example `opus_reference` for Opus. Three programs run in rotating order for a multiple of three rounds. Each input must reach 90% of each control. Use `--require-target` for a failing exit status on a miss. Opus encoding measures each input separately. Use `--channels 1` for mono decoding. `--reference ffmpeg` reads earlier speed comparisons. Direct and dual measurements have separate protocols in schema 2. AAC, GPUs, encoder quality and H.264 keep their existing controls.
- The audio codec thread timer now supports macOS. The Mac waits for a quiet second in a rolling window and retains the same CPU limits. The VP8 speed set gains two game streams and the VP9 set gains one. When locking IVF inputs, the selected FFmpeg decoder counts displayed frames. This also works with ffprobe versions that cannot select a decoder with `-c:v`.

- AAC decoding defaults to LC. Build `wmedia_bench` with `--features he-aac` for the full AAC speed and conformance sets, or select LC streams with `--input`.

- `video enc h264 study` compares wmedia, x264, OpenH264 and rusty_h264. It accepts a dedicated `comparison` split and the existing development inputs. It counts decoded pictures independently of the quality filters. `study-report` audits saved groups and exports point and curve tables offline. An optional `--memory-bin` replay measures peak RSS on Linux. The [public comparison](research/video/enc/protocols/encoder_comparison.md) leaves the product controls, acceptance rules and historical measurements unchanged.

- The shared AAC and Opus `enc ... run --output` writer requires a new destination so it cannot truncate an input file. Opus comparisons report the full maximum sample error before applying the tolerance.

- `enc opus measure` reports aligned SNR, payload size, PCM16 compression and encode/decode speed with optional packet loss. `enc opus run` also accepts speech settings, frame duration and rate control. Existing commands still default to 20 ms low-delay CELT.
- Opus packet files now record the true final entropy range. The official vector check verifies it. Use `--check-final-range` for local streams with genuine range values. Older local files with zero placeholders are still readable without the flag.

- [`tools/bench.py`](tools/bench.py) is the command for ongoing measurements and H.264 product runs. Choose inputs on every run. Historical reports require no cache. Corpus preparation stays in `tools/common/corpus.py` and `tools/common/streams.py`.

  | Previous entry under `tools/` | Arguments after `bench.py` |
  |---|---|
  | `video/enc/encode.py` | `video enc h264 check`, `speed`, `quality` or `report`. Use `--mode` for settings |
  | `video/dec/decode.py` | `video dec h264 ACTION --input ID` or `--set NAME` |
  | `audio/enc/aac.py` | `audio enc aac ACTION` with explicit clips or `--input synthetic` |
  | `mux/mux.py` | `mux mp4 ACTION`, `mux fmp4 ACTION` or `mux flv ACTION` |
  | `video/enc/tracks.py`, `compare_builds.py`, `rusty_tracks.py` | `video enc h264 sweep`, `compare`, `rusty`. Replace `--clip` with `--input` |
  | `join_quality.py`, `live_delay.py`, `confirm.py`, `scorecard.py` | `video enc h264 join`, `delay`, `confirm`, `score` |
  | `report.py`, `quality_delta.py`, `headroom.py` | `video enc h264 summary`, `delta`, `headroom` |

- Use `video enc h264 screen` for exploratory comparisons and `accept` for the entire [product protocol](research/video/enc/protocols/tracks_protocol.md). The existing four references, gates, extension policy and repeat rules still apply. Linux joins macOS and Windows for CPU load checks.
- Raw video uses the locked frame count and exact rate. Configure the worker count and slice count separately. Repeating raw input in the Rust driver requires `--repeat-input`. The BD-rate driver prints full precision.
- Version 2 records go into `history.csv` with a run ID, build, reference, executable hashes and protocol. Version 1 `results.csv` files remain readable and unchanged. Reports can combine independent files of the same schema with repeated `--results`. Start a new series when the settings differ.
- New component `video dec h265` and new command `wmedia_bench dec h265` for the decoders on a GPU, and the codec `h265` in `av.dec.csv` with 150 streams. The protocol of a decoder record starts with the codec.
- New components `video dec vp9` and `video dec av1` with the commands `wmedia_bench dec vp9` and `dec av1`, and the codecs `vp9` and `av1` in `av.dec.csv` with 315 and 245 streams. The prepared streams are IVF files. New providers `libvpx`, `libaom` and `jellyfin-test`.
- New component `video dec vp8` with the command `wmedia_bench dec vp8`, and the codec `vp8` in `av.dec.csv` with 62 streams. There is no stream for `speed` yet.
- `video dec vp9` has the backend `software`, which is now the default. Choose a GPU with `--backend`. A decoder in software may no longer refuse a stream because of `picture_size`.
- New option `--tracks N` of `mux mp4`, `mux fmp4` and `wmedia_bench mux` for several sound tracks, and the column `tracks` in the results of the muxers. Archived results count as one track. A log line of the driver is `audio,PTS,TRACK`.
- New metrics `memory_recording` and `finish` for the muxers, and the option `--abandon` of `wmedia_bench mux`. `memory` is still the peak of the whole run.
- New components `demux mp4`, `demux fmp4`, `demux flv`, `demux mkv` and `demux ts` with the command `wmedia_bench demux`. They open a file, seek in it and read it. The history goes to `research/demux/history.csv`.
- `wmedia_bench mux --output` also writes the patch for the start of the file, so the file is what an application keeps.
- New option `--journal keep|release` of `mux mp4` with the column `index` and the metric `journal`, and the options `--journal FILE` and `--index` of `wmedia_bench mux`.
- New components `audio enc opus` and `audio dec opus` with the commands `wmedia_bench enc opus` and `dec opus`, and the codec `opus` in `av.dec.csv` with 12 streams. `streams.py` reads tar.gz archives and keeps the right output of sound streams. New provider `opus`. The speed of Opus counts only the codec, which FFmpeg's side shows by the CPU time of its thread, so it needs Windows or Linux.
- `av.dec.lock.csv` has the new column `mono_sha256`, and `members` of a sound stream names a third file, the right output for a mono decoder. `audio dec opus check` compares mono with it. Run `streams.py sync --codec opus` again.
- New component `audio dec aac` with the command `wmedia_bench dec aac`, and the codec `aac` in `av.dec.csv` with 234 streams. A prepared stream has the length of each part as 32 bits, big-endian, before it. The first part is the AudioSpecificConfig, the others are packets. The right output has 24 bits, as `.s24`. `members` can name several waves for the channels, and only the needed files of the ISO archives are downloaded. `sync --codec aac` downloads 1.5 GB. New provider `iso`.
- `wmedia_bench dec opus run` repeats a stream with `--times N` and also prints `sample_rate` and `channels`. `decode.py` no longer writes a repeated stream for our side.
- `tools/audio/enc/aac.py` is now `encode.py` for all sound encoders. The rules and records of AAC stay the same. `wmedia_bench enc aac run` also prints `codec_seconds`.
- `streams.py` takes an MD5 file as the right output of a stream. New provider `itu-hevc` and new value `picture_size` of `needs`.

## 2026-12-26

- `tools/audio/enc/aac.py` has the actions `check`, `speed`, `quality` and `report` and keeps its results. It needs a release build and no longer calls cargo. FFmpeg's `aac` is the only reference with records.

  | Before | Now |
  |---|---|
  | `aac.py FILE...` | `aac.py quality --file FILE`, repeatable |
  | `aac.py --split dev --clip NAME` | `aac.py quality --input NAME`. Without it all sound clips |
  | `--encoder aac --encoder aac_mf` | `--encoder NAME`, one for each run |
  | `cargo run -p wmedia_audio --example encode_aac` | `wmedia_bench enc aac run` |

- New command `wmedia_bench mux` and new tool `tools/mux/mux.py` for fragmented MP4, plain MP4 and FLV.
- New metrics `download_p50` and `download_p95` for decoders on a GPU, and the option `--download` of `wmedia_bench dec h264 run`.
- `decode.py speed` measures software with several threads as it does a GPU, from two lengths of each stream. The software records of the old rule are gone, because the time to start made us look up to nine points faster next to FFmpeg.
- `decode.py speed` waits until other programs are quiet, repeats disturbed runs and saves each point when it is done.
- `decode.py report` shows the last record of every backend. Before, a record of a GPU hid the software.
- New metrics `live_p50`, `live_p95` and `live_p99`, and the option `--pace FPS` of `wmedia_bench dec h264 run`.

## 2026-12-25

- New command `wmedia_bench enc h264 run` and new tool `tools/video/enc/encode.py` for the software encoder and NVENC, with the actions `check`, `speed`, `quality` and `report`.
- New command `wmedia_bench bd-rate` for curves from stdin.
- The CPU load log of `tracks.py` also works on Windows.
- `tools/common/records.py` keeps and compares the results of all tools. The commands and the results of `decode.py` stay the same.
- ZeroLatency now defaults to Constrained High against x264 veryfast with `--tune zerolatency`. For Constrained Baseline use `--profile baseline --openh264 PATH`. Providing the wrapper selects Baseline by default. Candidate-only measurements need no wrapper.
- Machine ZeroLatency rows include the verified candidate profile before `/gopN`. The scorecard adds `profile`. Remeasure both sides and extensions in separate directories. Untagged ZeroLatency archives cannot pass the new gate. Live and Recording tables keep their execution tags.
- `decode.py report` compares each stream, backend and thread count with its own last record. Before it took the record before as a whole, which can be one of another backend. The output says how many points have an earlier record.
- `decode.py speed` measures a GPU with two lengths of each stream. `fps` and `cpu` no longer contain the time to start. The GPU records of the old rule are gone. Software is measured as before.
- New metric `first_frame`. The driver prints it as `first_frame_ms`.

## 2026-12-24

- ZeroLatency now uses x264 veryfast with `--tune zerolatency` for quality and speed. Drop `--x264-zero`. Passing `--openh264 PATH` selects a separate comparison. The scorecard adds `control` and marks OpenH264 results `COMPARISON_ONLY`. Keep historical tables separate and measure fresh x264 ladders, including any extensions.

- Commands name the direction and the format first.

  | Before | Now |
  |---|---|
  | `wmedia_bench --track MODE ...` | `wmedia_bench enc h264 track MODE ...` |
  | `wmedia_bench [--high N] ... NEW_DIR ...` | `wmedia_bench enc h264 compare [--high N] ... NEW_DIR ...` |

- Commands and examples have `--help`, and options can stand anywhere. The tool set of a probe is an option, as for `--inter`.

  | Before | Now |
  |---|---|
  | `--probe TOOLS QP` | `--probe QP --tools TOOLS` |
  | `--encode-only TOOLS QP` | `--encode-only QP --tools TOOLS` |

- Files follow the same order, media, then `enc` or `dec`, then the format.

  | Before | Now |
  |---|---|
  | `tools/corpus*.py`, `tools/cpu_load.py` | `tools/common/` |
  | the other scripts in `tools/` | `tools/video/enc/` |
  | `tools/audio/aac.py` | `tools/audio/enc/aac.py` |
  | `presets/*.json` | `presets/video/enc/h264/` |
  | `research/video/*` | `research/video/enc/` |
  | `research/audio/aac.md` | `research/audio/enc/aac.md` |
  | `datasets/wmedia-bench.csv` | `datasets/av.enc.csv` |
  | `datasets/wmedia-bench.lock.csv` | `datasets/av.enc.lock.csv` |
  | `wmedia_bench::coding_tools` | `wmedia_bench::video::enc::h264::coding_tools` |

- The harness follows decoders. The examples of `wmedia_h264_dec` moved here.

  | Before | Now |
  |---|---|
  | `--example decode -- INPUT [THREADS] [OUTPUT]` | `wmedia_bench dec h264 run INPUT [--threads N] [--output FILE]` |
  | `--example conformance -- FOLDER` | `tools/video/dec/decode.py check` |
  | `--example conformance -- FOLDER NAME THREADS SEED` | `tools/video/dec/decode.py check --damage SEED` |

- `wmedia_bench dec h264` and `decode.py` take `--backend software`, `d3d12` or `d3d11`. The tables of `decode.py` have a column for it. The file with the results already had one.
- The inputs of decoder tests are in `datasets/av.dec.csv`, written by hand, and `datasets/av.dec.lock.csv`, generated. The [rules](datasets/README.md) are the same as for the clips. `tools/common/streams.py` has the actions `check`, `process` and `sync`.
- The speed streams are downloaded instead of encoded here, so that everybody gets the same ones. Compare speeds only between records of the same streams.

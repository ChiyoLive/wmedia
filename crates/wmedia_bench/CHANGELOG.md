# Changelog

Changes that break commands, file formats or measuring rules of this harness. It is a private tool without compatibility code, so everybody uses the latest version. Rebuild an older encoder with the current harness when you compare against it.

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

- The inputs of decoder tests are in `datasets/av.dec.csv`, written by hand, and `datasets/av.dec.lock.csv`, generated. The [rules](datasets/README.md) are the same as for the clips. `tools/common/streams.py` has the actions `check`, `process` and `sync`.
- The speed streams are downloaded instead of encoded here, so that everybody gets the same ones. Compare speeds only between records of the same streams.

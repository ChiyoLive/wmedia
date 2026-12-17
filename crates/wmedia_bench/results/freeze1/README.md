# mac-v1 H.264 evaluation on Apple M1

[中文报告](README.zh.md) · [Validation results](validation/README.md) · [Original scorecard](validation/scorecard.csv) · [Lean Live scorecard](validation-lean/scorecard.csv)

On the [eight validation inputs](validation/README.md), ZeroLatency mac-v1 passed all checks on 2/8. Live mac-v1 and mac-lean each passed 1/8. The [comparison plan](validation-plan.md) was frozen at `e40db50` before accessing validation. This split has now been scored. Leave the six final test inputs sealed until Recording is ready.

The [frozen baseline](baseline/README.md) passed 6/6 fixed regressions in both modes. On the four additional platform clips ZeroLatency passed one and Live two. Each passed 11/21 development clips, with seven in common. See the [per-clip scorecard](baseline/scorecard.csv) for quality, speed, latency and incomplete inputs.

The [54 removal experiments](ablation/README.md) and [full comparison of mac-lean](lean/README.md) retained a simpler Live candidate with 21 overrides. The ZeroLatency simplification missed one fixed speed point. Its results remain in the development archive.

## A. Frozen candidate

The [versioned preset](../../presets/mac-v1.json) fixes the tools and every non-default override per mode on source commit `34657bf3ee6692b43618ff57524640093919a125`. The same unmodified R25 executable runs all variants. Keys in each options map omit the `WMEDIA_BENCH_` prefix. The [driver](../../tools/tracks.py) rejects ambient overrides and passes these settings only to the candidate. It leaves the library defaults unchanged. This is a benchmark candidate, pending product acceptance.

| Mode | Frozen settings | Control | Maximum outstanding inputs |
|---|---|---|---:|
| ZeroLatency | [R15](../r15/README.md) | OpenH264 2.7.0 | 1 |
| Live | [R25](../r25/README.md) | x264 veryfast | 11 |
| Recording | [R20](../r20/README.md) | x264 medium | 41 |

The [replay](replay.csv) matched 24 ZeroLatency, 40 Live and 24 Recording streams against [ZeroLatency](../r14/tier.csv), [Live](../r25/live.csv) and [Recording](../r20/recording.csv). The standalone OpenH264 wrapper reproduced all 24 original reference hashes. Recording remains a replay control only in this study. No Recording validation or final test evaluation is authorized here.

Run on macOS 27.2.1 arm64 with Rust 1.98.1, FFmpeg 7.1.1 and x264 0.164.3108 31e19f9. The [reference wrapper](../../tools/openh264.cpp) takes exact native dimensions and computes each input timestamp from the rational rate. Four fixed slices and the 60-picture IDR period remain unchanged. Readback checks the effective frame rate. OpenH264 warns about rate accuracy without frame skipping. Skipping remains off. Count the actual bytes.

| File | SHA-256 |
|---|---|
| wmedia_bench | `22a01c763f073cf01937b23933fb034497e427264657388c5539f5282a77ea60` |
| track_bd | `10c7bece5fcfc7f3471408eadc8d2381929e59a99e9fd21976d775f075c86ffc` |
| ohbench | `4219b2bc21b15e0ee05a834d588d35eb16a603890f2393674e504d6b7a608719` |
| libopenh264.a | `11fa625e47f51063559dcfe7a80d053d69f6df8a060f50f207c3a4651914be26` |
| x264 | `b34f4864b1f29f44a89317a88b44f0f62c094b217f1190194176149ce3539930` |
| ffmpeg | `7697b094387e2918821fe7480c73f5d44543817096e9d5b5fafe58ecd6912569` |
| [Input lock](../../datasets/wmedia-bench.lock.csv) | `b071e460dd5acf551050c8694a0ac5079f1ea2fef82d9a0ce0e5c97ab7dc039b` |
| mac-v1.json | `d4d0b92fe7e45bf68962c8b5ebb3fcfe8b0a47ef7c4523e5b254a3934813cd43` |

## Evaluation plan before measurement

1. Run both modes at all four rates on the six original 60 Hz regressions, four additional platform regressions, and 21 development clips. Preserve locked dimensions, rational rates and frame counts, including single continuous 600-frame sessions. Separate the three groups. Resolutions from one work are related. The original six remain the fixed gate.
2. Re-encode both sides with independent FFmpeg decoding. Keep the previously locked x264 quality rows from R25 and the [development baseline](../development/quality.csv) as the primary comparator where available. Archive a fresh threaded x264 sweep for sensitivity. Use fresh control rows for the four additional regressions and all new inputs. Share identical reference rows across variants. Reject missing or non-monotone curves. For disjoint quality ranges, extend both sides by a factor of two at the relevant end, retaining original points. Keep any failed operating point visible.
3. Apply the [track protocol](../tracks_protocol.md) to every clip, including the 60 fps throughput floor even at lower playback rates. Require all three full-precision BD-rates at most +10%, every speed point at least 95% of reference, correct drain, no dropped frames, verified hashes and one-second ABR credit. Run fresh AB, BA, AB process pairs, serially after builds, quality and tests. Keep all accepted results, including misses. Repeat points flagged by report.py and prior borderline cases. A miss on either sweep remains a miss.
4. Study removal of parameter groups and interactions only on regression and development data. Compare pass counts, per-clip changes, worst cases, CPU cost and latency. No per-clip settings. Only advance a simplification after confirming the original fixed gates and checking development regressions. Freeze at most two configurations per mode in Git before any validation encode.
5. Run one planned comparison on the eight validation clips. Report the entire group including any failures. No further tuning against these results. Leave the final test split sealed until Recording is ready.

## Reproduction

Build the external reference separately using the [protocol](../tracks_protocol.md#reproduction-on-apple-silicon). Point O at its extracted root. Run from the repository root in a clean environment.

```sh
B=crates/wmedia_bench
R=$(mktemp -d)
cargo build --locked --release -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
c++ -std=c++17 -O3 -I"$O/codec/api" "$B/tools/openh264.cpp" "$O/libopenh264.a" -o target/ohbench
for split in regression dev; do
  for mode in zero live; do
    out="$R/$mode-$split"
    python3 "$B/tools/tracks.py" "$mode" quality --split "$split" --preset mac-v1 \
      --openh264 target/ohbench --keep-going > "$out.csv" 2> "$out.log" || \
      grep -E '^[0-9]+ measurements failed$' "$out.log" || exit 1
  done
done
python3 "$B/tools/join_quality.py" "$R" --pin-history
```

With `--keep-going`, a nonzero exit can mean a completed sweep with failures. Verify the final error count and retain stderr. The [join](../../tools/join_quality.py) checks each side against all nominal points. Inspect any `other` in `failures.csv` before proceeding. Put range extensions in `extension.csv` with the quality header and both sides of every additional rate. A candidate-only sweep can reuse the exact reference rows via `--controls PATH/quality.csv`. Use `--validation` only for the separate predeclared validation comparison.

## Timing and audit procedure

The [confirmation driver](../../tools/confirm.py) reads a verified `quality.csv` containing both sides. It measures only points with both streams available, checks deterministic stream hashes and writes one checkpoint per complete, accepted six-process group. It keeps rejected attempts in load logs and records preflight timeouts separately. The optional retry count applies only to CPU load rejections. The first attempt and any retry use the same limits. The driver refuses to resume against changed binaries, drivers, settings, lock or quality data.

The [scorecard](../../tools/scorecard.py) obtains its denominator from the input manifest. It retains a row for a clip even when none of its points could be timed. Each clip must pass all original and extended points. A required repeat that fails or is missing fails that point. We repeat all six original fixed ladders for both modes, every point flagged by [report.py](../../tools/report.py), all Live CDEF Dance rates, Live Zero AD at 2 Mbps and the lowest relative speed per clip. The last rule also applies to validation. Gate checks use full precision. The output shows the minimum and maximum deviations of actual wmedia bitrate from target and the worst median fraction of pictures above one frame period. Buffered latencies include queue residence in an unpaced run.

Start the timing run in the same scratch directory R as the verified primary quality table. Use the selected external reference and frozen encoder executable. Rerun with the same directory after load timeouts. To audit archived measurements without encoding, set R to the archive directory and run only the last command.

```sh
B=crates/wmedia_bench
python3 "$B/tools/confirm.py" "$R" --preset mac-v1 --split regression --split dev \
  --openh264 target/ohbench --busy-retries 35
python3 "$B/tools/scorecard.py" "$R" --split regression --split dev
```

# Single-slice I/P diagnostics

Use revision `30edb48` for the original I/P comparison and `fc9e022` for instrumented replay. Later revisions include the [single-slice search fix](single-slice.md).

Use these controls to separate prediction, residual coding and rate control from buffering and worker count. Keep all product decisions on the [original tracks](../tracks_protocol.md). Select only locked regression and development inputs. Do not prepare new windows of existing held-out works.

## Controls

Each process reads the complete I420 input in display order with its native rational rate and writes Annex B. One coding worker, one slice per picture, no frame skips, one reference, no B pictures, no AQ or weighted prediction. IDR on input zero and every 60 pictures. Compare four fixed slice QPs (22, 28, 34, 40) and the four nominal ABR targets from the original tracks. Use the same targets for every encoder. The ABR mechanisms differ. Retain every output and measure the actual rate, first packet exceeding one second of credit and peak accumulated deficit in bits. A missing encode is a failure, not zero debt.

| Label | Configuration |
|---|---|
| x264 | External veryfast, explicit Baseline or High. Disable psycho-visual tuning, scenecut, rate lookahead and MB-tree. Set I/P ratio to one. Use a one-second VBV for ABR. This is the RD reference within each profile. |
| openh264 | [Cisco 2.7.0](https://github.com/cisco/openh264/releases/tag/v2.7.0), Baseline only. Same camera preset as the original control, single slice, RC off with explicit layer QP or bitrate mode. |
| rusty-fast | [rusty_h264 0.17.4](https://github.com/Remade-With-Rust/rusty_h264/tree/bc2f54e0f22ec516864c21c0177a8d426b225a89), Fast, Baseline or High. Streaming API, no delayed packets, explicit zero I offset and MB-tree off. |
| rusty-balanced | Same external Rust encoder, High, Balanced. |
| wmedia | Untuned modes tool set, one slice, immediate output. No buffered RDO or temporal analysis. |
| wmedia-v1 | Baseline only. Apply ZeroLatency mac-v1 options except slice balancing and, for fixed QP, ABR feedback. This is a single-slice diagnostic. The original encoder ties early skip and rate-weighted search to slice layout in Baseline. |

The external Rust encoder's [B-picture path](https://github.com/Remade-With-Rust/rusty_h264/blob/bc2f54e0f22ec516864c21c0177a8d426b225a89/crates/rusty_h264-encoder/src/lib.rs) uses a batch API. Do not use it to claim a matching Live delay. Likewise, its [ABR feedback](https://github.com/Remade-With-Rust/rusty_h264/blob/bc2f54e0f22ec516864c21c0177a8d426b225a89/crates/rusty_h264-encoder/src/rc.rs) does not guarantee our hard packet limit. These comparisons cannot isolate an effect of programming language.

## Build

Run from the repository root with the [original software versions](../freeze1/README.md). Set O to a locally built OpenH264 2.7.0 tree. The [BSD-2-Clause](https://github.com/Remade-With-Rust/rusty_h264/blob/bc2f54e0f22ec516864c21c0177a8d426b225a89/LICENSE) Rust control is built separately in a disposable source archive using its own lockfile and default SIMD. It adds no runtime or build dependency to wmedia. Do not redistribute its binaries with the project.

```sh
B=crates/wmedia_bench
D=$(mktemp -d)
R=$D/rusty
mkdir -p "$R" "$D/bin"
rev=bc2f54e0f22ec516864c21c0177a8d426b225a89
curl -fLSs "https://codeload.github.com/Remade-With-Rust/rusty_h264/tar.gz/$rev" -o "$D/rusty.tar.gz"
echo "2566f2023bd89c7e322db02c265ff9e55f8df952f52d8a4a9cff52d2cd74083a  $D/rusty.tar.gz" | shasum -a 256 -c -
tar -xzf "$D/rusty.tar.gz" -C "$R" --strip-components=1
mkdir -p "$R/crates/rusty_h264-cli/src/bin"
cp "$B/tools/rusty_control.rs" "$R/crates/rusty_h264-cli/src/bin/"
(cd "$R" && cargo +stable build --release --locked -p rusty_h264-cli --bin rusty_control)
cp "$R/target/release/rusty_control" "$D/bin/"
c++ -std=c++17 -O3 -I"$O/codec/api" "$B/tools/openh264.cpp" "$O/libopenh264.a" -o "$D/bin/ohbench"
cargo build --release --locked --features rayon -p wmedia_bench --bin wmedia_bench --example track_bd
cp target/release/wmedia_bench target/release/examples/track_bd "$D/bin/"
```

## Measure and audit

```sh
python3 "$B/tools/ipbench.py" "$D/quality.csv" camera720 game1080 --bin "$D/bin"
python3 "$B/tools/ipbench.py" "$D/speed.csv" camera720 game1080 --bin "$D/bin" --quality "$D/quality.csv"
python3 "$B/tools/ipreport.py" "$D/quality.csv" --timing "$D/speed.csv" --bd "$D/bin/track_bd"
```

Use one output per clip for long runs. Supply all quality paths to the report and repeat `--timing` for separate timing tables. Quality runs check FFmpeg header traces for profile, entropy, I/P structure, reference count, packet sizes and slice QPs. FFmpeg decodes every picture. wmedia additionally writes its internal reconstruction for a byte comparison. A `BufferExceeded` row preserves an incomplete curve. Require a four-point grid per side. Integrate log bitrate on each pair's overlapping quality interval using the original Rust PCHIP tool. A missing or invalid metric cannot support a relative bitrate claim. Two percentages against a common reference may cover different quality intervals.

Time separately on an idle Mac. The default timing run covers QP 34. Use `--rc abr` for the third ABR point if every encoder returned a verified stream. Each group runs all engines in the listed order for that profile, then reverse order, then forward, under the same macOS load guard. Each process must reproduce its decoded stream hash. The report gives process medians including input, startup and output. Quality checks and header parsing are outside the timed run. Keep the load records alongside local timing data. A screen does not establish four-point speed or end-to-end latency.

## Compare all three tracks to rusty_h264

The [Apple M1 results](rusty-gop.md) cover all 1,518 points across three presets, including the two Mini Metro Live extensions for each preset. See the [per-clip table](rusty-gop.csv) for coverage, rate-control diagnostics and speed ranges.

Use [rusty_tracks.py](../../tools/rusty_tracks.py) for a separate comparison of complete encoders. Keep the original OpenH264 and x264 controls for acceptance. Build the external adapter [as above](#build) in the pinned [0.17.4 checkout](https://github.com/Remade-With-Rust/rusty_h264/tree/bc2f54e0f22ec516864c21c0177a8d426b225a89). The `base` and `high` argument values retain the single-slice I/P settings. The new track arguments exercise the [encoder API](https://docs.rs/rusty_h264-encoder/0.17.4/rusty_h264_encoder/) at each of Fast, Balanced and Quality.

| Track | wmedia | rusty_h264 |
|---|---|---|
| ZeroLatency | Immediate Baseline, ABR | Baseline, streaming ABR |
| Live | High, 10 frames of lookahead, ABR | High, streaming ABR |
| Recording | High, 40 frames of lookahead, CRF | High, whole-clip batch, QP with adaptive B selection up to three |

Use I420, the original frame rate and level 5.2 on the external control. Rebuild the adapter to pass the same [GOP limit](../tracks_protocol.md#keyframe-intervals) as the verified candidate. Check the IDR gaps and tail in the bitstream. The matched I/P diagnostic and archived four-thread runs keep 60 frames. Keep the upstream configuration defaults for each profile except for the overrides in the [adapter](../../tools/rusty_control.rs). Both streaming modes require one nonempty access unit per input, no B pictures or lookahead and an empty final flush. The [streaming API](https://github.com/Remade-With-Rust/rusty_h264/blob/bc2f54e0f22ec516864c21c0177a8d426b225a89/crates/rusty_h264-encoder/src/lib.rs#L1110-L1115) enables its MB-tree queue only for constant QP without B pictures. The separate [batch ABR path](https://github.com/Remade-With-Rust/rusty_h264/blob/bc2f54e0f22ec516864c21c0177a8d426b225a89/crates/rusty_h264-encoder/src/lib.rs#L1465-L1490) can use MB-tree on a complete input. These streaming results do not measure that path.

Recording reads every input frame up front. In the [B-picture path](https://github.com/Remade-With-Rust/rusty_h264/blob/bc2f54e0f22ec516864c21c0177a8d426b225a89/crates/rusty_h264-encoder/src/lib.rs#L1755-L1811), the default 40 counts anchors in a propagation window. The encoder walks the reordered pictures sequentially. If the batch dispatch falls back to P-only constant QP, the [GOP workers](https://github.com/Remade-With-Rust/rusty_h264/blob/bc2f54e0f22ec516864c21c0177a8d426b225a89/crates/rusty_h264-encoder/src/lib.rs#L1571-L1584) can run in parallel. The driver reads wmedia's verified worker and slice counts from the quality table and sets `RUSTY_THREADS` to the same worker limit. A table from `--execution fixed4` uses the original four-worker setting for both. Record measured CPU use separately. The common worker allowance gives no guarantee of equal parallelism, memory use or buffering.

Prepare all three wmedia tables with the [whole-machine protocol](../tracks_protocol.md#complete-a-development-comparison). Put them in `$Q/$mode/quality.csv`. Include the 500 kbps Live point on each Mini Metro window. From the repository root run the following for the main inputs, then repeat with separate directories for motion and continuous windows. Only locked regression and development inputs are eligible.

```sh
for mode in zero live recording; do
  for preset in fast balanced quality; do
    python3 "$B/tools/rusty_tracks.py" "$OUT/$mode/$preset" "$Q/$mode/quality.csv" \
      "$mode" "$preset" --control "$D/bin/rusty_control" --candidate mac-dev3
  done
done
```

* For motion append `--manifest "$B/datasets/motion-dev.csv" --root "$MOTION_CACHE"`. For continuous windows use `--manifest "$B/datasets/gop-dev.csv" --root "$GOP_CACHE"`. Quality runs may run concurrently in separate directories. The driver checks the parameter sets, packet sizes and picture counts and decodes each output with FFmpeg. See `control.csv` for B and IDR counts, the first unaffordable packet (zero-based) and the maximum debt against a one-second buffer. This diagnostic budget is imposed by wmedia. Include every encoded rate even when the budget is exceeded.
* Inspect `curves.csv` for wmedia's BD-rate relative to each preset at equal PSNR, SSIM dB and VMAF. Use actual Annex B rates. A shared value of CRF and QP does not identify equal quality. Keep undefined curves, including repeated streams, non-increasing metrics and disjoint ranges, out of metric medians and report the denominators.
* For timing run the same commands serially on an idle Mac with `--time screen` or `--time all`. The screen selects the third ABR rate and CRF/QP 27 on every clip. The full run can extend a screen in place. Every timed point uses the [load guard and three alternating pairs](../tracks_protocol.md) with both hashes checked against the quality runs. Compare process medians in `pairs.csv`. Timings at different rate or quality are workload comparisons. Interpret the generic gate columns only as diagnostics.

## Trace the original four-slice tracks

Build a separate instrumented executable. Use a quality table from the **same encoder, preset and corpus**. The example reproduces the original tracks at this revision.

```sh
cargo build --release --locked --features rayon,residual-stats -p wmedia_bench --bin wmedia_bench
cp target/release/wmedia_bench "$D/bin/stats"
python3 "$B/tools/track_stats.py" "$B/results/freeze1/baseline/quality.csv" "$D/stats.csv" camera720 exvs --encoder "$D/bin/stats" --openh264 "$D/bin/ohbench"
```

The replay checks complete stream hashes and packet sizes. A budget failure records the prefix of committed pictures. The companion `.pictures.csv` reports credit after each packet in decode order, starting with a full one-second bucket. Credit uses exact fractional frame rates. Reference debt is descriptive and does not change the original gates. The encoder must never spend more credit than it has.

Search counters cover accepted attempts and full-block forward searches only. B pictures may search the past anchor. An improvement counts a strictly better cost after the integer diamond. Residual counts use units of 1/256 bit, exclude headers, PCM payload, coded block patterns, QP deltas and escaping, and are estimates for CABAC. Skip, intra and coded flags do not form a partition. Keep these traces out of Git and never use this build for speed.

### P-picture modes on the four-slice track

With `--mode zero --block-modes`, the replay asks the FFmpeg executable to print decoded macroblock maps. It checks every candidate map against encoder counts. Passing `--openh264` also produces reference per-picture rows for verified streams. Unknown glyphs, dimensions, row ordering or missing grids invalidate the diagnostic. This depends on the FFmpeg CLI diagnostic format. For intra and skip shares, sum the corresponding counts over P pictures only and divide by their total number of macroblocks.

```sh
python3 "$B/tools/track_stats.py" "$D/quality.csv" "$D/blocks.csv" exvs dream-1080 \
  --preset mac-refresh --mode zero --block-modes --encoder "$D/bin/stats" --openh264 "$D/bin/ohbench"
```

Use a combined quality table with both sides and the [refresh preset](refresh.md). The [mode comparison](modes.md) describes what this exposed in development.

### Recording on the same development inputs

Keep a separate directory for each preset. The Recording ladder uses CRF 22, 27, 32 and 37. Both sides of the BD-rate comparison use actual output bitrates. The scorecard leaves the ABR target error columns empty. Use the current relative speed threshold, clip-level quality checks and independent repeats. Reproduce historical data with `--execution fixed4` on both the quality and timing commands.

Use the [release build](../freeze1/README.md) and the executable x264 control. For the mac-v1 baseline, `--pin-history` checks the fixed candidate hashes against R20 and uses the fixed and development x264 controls where available. It keeps a copy of the fresh x264 rows. Later candidate-only runs can use `--side candidate` in tracks and `--controls BASELINE/quality.csv` in the join.

```sh
B=crates/wmedia_bench
R=$(mktemp -d)
for split in regression dev; do
  python3 "$B/tools/tracks.py" recording quality --execution fixed4 --split "$split" --preset mac-v1 \
    > "$R/recording-$split.csv" 2> "$R/recording-$split.log" || exit 1
done
python3 "$B/tools/join_quality.py" "$R" --mode recording --pin-history
python3 "$B/tools/confirm.py" "$R" --execution fixed4 --preset mac-v1 --split regression --split dev
python3 "$B/tools/scorecard.py" "$R" --mode recording --split regression --split dev
```

The [Recording baseline](recording.md) supplies all 124 x264 controls for subsequent candidate-only comparisons.

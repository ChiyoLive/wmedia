# P2.3 scalar profiling and dispatch

## Where the encoder spends time

Apple M1, macOS arm64, rustc 1.98.1. The encoder at `8bcccb3` ran all P2.2 tools at QP 30, 30 fps, one thread and GOP 60. The [P2.1 inputs](p21_review.md#reproduction) had matching I420 fingerprints. Each run used a separate process. The sampler took a two-second window starting when the latency file was created. This captures part of each clip, including startup, so the ranking is diagnostic.

| Stack group | Camera | Game | Screen |
|---|---:|---:|---:|
| Interpolation and sample reads during refinement | 755 | 779 | 748 |
| Interpolation and sample reads elsewhere | 540 | 453 | 211 |
| Remaining refinement | 48 | 79 | 112 |
| Integer search closure | 23 | 40 | 54 |
| CABAC | 49 | 37 | 21 |
| Filter | 36 | 31 | 24 |
| SATD | 12 | 20 | 20 |
| Other mode decision | 37 | 41 | 46 |
| Remaining encoder work, including inlined operations | 118 | 139 | 303 |
| Total in send | 1,618 | 1,619 | 1,539 |
| Interpolation and sample reads combined | 80.0% | 76.1% | 62.3% |

Count one sample per stack containing `Encoder::send`. In the macOS `sample` call graph, subtract immediate child counts from each node before attributing its own samples. Classify by containing frames in table order. The first two rows include `Component::sample`, its edge-clamping closure and `luma_qpel` with or without an enclosing `Component::refine`. Inlined code can remain in its caller. There were 15, 27 and 95 samples outside send respectively. Decoder verification and metric calculation happen in separate processes.

The first dispatch targets are a whole candidate's fractional SAD and 4×4 luma and chroma prediction. Keep sparse sampling, clipping and the stopping rule testable at the kernel boundary. Integer SAD uses the same validated input region. CABAC stays in the encoder.

## Reproduce a sampling window

Prepare packed I420 inputs as in the [conversion recipe](p21_review.md#reproduction). On macOS run the following from the workspace with a fresh output path. Use 1280 720 30 120 for the game and 1080 708 30 120 for the screen.

```sh
CARGO_PROFILE_RELEASE_DEBUG=1 RUSTFLAGS="-C force-frame-pointers=yes" cargo build --release --locked -p wmedia_bench --target-dir target/profile
out=target/sample-camera
target/profile/release/wmedia_bench --probe aq 30 "$out" 352 288 30 300 foreman.yuv &
pid=$!
while ! test -e "$out/latency_30.csv" && kill -0 "$pid" 2>/dev/null; do sleep 0.03; done
sample "$pid" 2 1 -mayDie -file "$out/stacks.txt"
wait "$pid"
```

For a different platform, use the same probe with a native sampling profiler and restrict attribution to encoder submission. Verify the input fingerprint in `run.log`. Time, packet size, PTS, DTS and random access are recorded per frame. A comparison between builds should ignore only the timing column, and also compare the emitted elementary streams and reconstructed planes byte for byte.

## How much is left after dispatch?

With `24f7a26`, each session selects a static function table. The scalar implementation scores one candidate or predicts one block per indirect call. Interior blocks skip per-tap edge clamping. The search keeps its candidate order, motion-vector penalties, sparse grid and full verification. Coded references include reconstructed crop padding. Only visible source pixels contribute to SAD.

Repeating the two-second samples with the same settings gave the following disjoint counts in order of attribution. The fourth row captures stacks where the compiler or unwinder omitted an enclosing kernel. Sampling windows cover different frame ranges at different speeds, so use these shares to rank the next work.

| Stack group | Camera | Game | Screen |
|---|---:|---:|---:|
| `fractional_sad` including staggered integer candidates | 538 | 548 | 397 |
| `luma_block` | 327 | 177 | 11 |
| `chroma_block` | 60 | 110 | 155 |
| Remaining `luma_qpel` | 76 | 114 | 55 |
| Other encoder work | 601 | 615 | 613 |
| Total in send | 1,602 | 1,564 | 1,231 |
| First four rows combined | 62.5% | 60.7% | 50.2% |

**P2.4 priority** is fused fractional SAD, especially the staggered shortlist. Luma prediction shares the six-tap interpolation work. Track chroma separately on screen content, where it accounts for more samples than the named luma block. Keep the scalar edge path available for differential testing.

## End-to-end comparison

[All 54 runs](p23_runs.csv) include nearest-rank p95 frame time, bitrate and quality. Each number below is the median throughput in frames per second across three separate release runs without sampling, measured around `send` and `receive`. `baseline` uses default CAVLC and integer search. `aq` includes all four optional P2.2 tools. The camera has 300 frames at 352×288, the game 120 at 1280×720 and the screen 120 at 1080×708.

| Input | Tools | Original | First dispatch | Final | Final vs original |
|---|---|---:|---:|---:|---:|
| Camera | `baseline` | 520.351 | 558.707 | 575.548 | +10.6% |
| Game | `baseline` | 71.881 | 76.350 | 80.908 | +12.6% |
| Screen | `baseline` | 196.754 | 179.301 | 194.179 | -1.3% |
| Camera | `aq` | 52.810 | 132.750 | 136.413 | +158.3% |
| Game | `aq` | 11.189 | 23.508 | 24.881 | +122.4% |
| Screen | `aq` | 46.323 | 76.929 | 80.441 | +73.7% |

The original encoder with the updated probe (`1bc8536`) and the first experimental dispatch ran in alternating order AB, BA, AB. That intermediate build also dispatched integer copies and full integer SAD. Its screen result prompted the inline fast paths in `24f7a26`. The final build ran separately. Some initial runs overlapped compilation or tests. On default screen content the original range (190.792–198.133 fps) overlaps the final range (192.916–197.128 fps). The small median drop needs monitoring. These short M1 measurements cannot establish matched-speed performance against x264. Even with the improvement, game footage with all tools still misses 30 fps and its median run p95 is 49.79 ms.

Each probe matched the encoder reconstruction against independent FFmpeg decoding. For each clip and configuration all runs also matched the original Annex B bytes, frame boundaries, PTS, DTS, IDR flags and reconstructed planes. This covers 1,080 input frames per pass across the six cases. Quality and bitrate stayed identical.

To compare builds, compile `cargo build --release --locked -p wmedia_bench` at each revision and save the binaries separately. Use a fresh output directory per run. For example, with `before` and `after` set to the two binary paths, run the following and repeat with `baseline` and the other two inputs.

```sh
"$before" --probe aq 30 target/pre 352 288 30 300 foreman.yuv
"$after" --probe aq 30 target/post 352 288 30 300 foreman.yuv
cmp target/pre/wmedia_30.264 target/post/wmedia_30.264
cmp target/pre/recon.yuv target/post/recon.yuv
cut -d, -f1,3- target/pre/latency_30.csv > target/pre/metadata.csv
cut -d, -f1,3- target/post/latency_30.csv > target/post/metadata.csv
cmp target/pre/metadata.csv target/post/metadata.csv
```

## Scalar kernel baselines

[20 Criterion measurements](p23_kernels.csv) report median nanoseconds per invocation and bootstrap 95% confidence intervals. The [fixtures](../../wmedia_dsp/benches/h264.rs) use a hot 32×32 reference. The 16×16 full SAD took 19.1 ns at integer positions and 4,779.9 ns at quarter position (1, 2) within a sample. The staggered variant took 1,239.3 ns in the interior and 2,312.4 ns at the edge. The corresponding 4×4 quarter prediction took 300.5 ns in the interior and 570.3 ns at the edge. These costs exclude candidate selection and data preparation.

```sh
cargo bench --locked -p wmedia_dsp --bench h264 -- --warm-up-time 0.3 --measurement-time 1 --sample-size 30 --nresamples 10000 --noplot
```

Run `cargo test --locked -p wmedia_dsp` to compare both scalar and detected tables against independent per-pixel formulas. The tests cover 16 luma and 64 chroma phases, replicated edges, unpadded last rows, invalid geometry, cropped sources and SAD limits. Both entry points currently select scalar code. CI smoke-tests the native benchmark cases without enforcing timing thresholds.

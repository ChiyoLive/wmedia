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

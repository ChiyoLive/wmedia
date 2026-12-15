# M1 High profile live encoder review

**The Mac target remains open.** Five of six clips miss the throughput screen. Every clip exceeds +10% BD-rate on at least one metric, even before matching speed. Averaging across content or choosing different tools per clip would hide failures.

Apple M1, macOS arm64, rustc 1.98.1, release builds, x264 0.164.3108 (31e19f9), FFmpeg 7.1.1 with libvmaf. The [protocol](mac_protocol.md) was fixed in `a76aa8a`. Both encoders signal High, 8-bit 4:2:0. Four workers, one picture in flight, GOP 60, no lookahead or B pictures. wmedia uses four independent row slices, CABAC, quarter-pel search, mode decisions and slice-local variance AQ (up to ±3 QP). Its High subset has 8×8 motion partitions and 4×4 transforms. x264 uses veryfast and zerolatency. The [superfast and faster controls](mac_presets.csv) are single QP 30 runs.

Use caution with content and timing. These are the first 120 frames of each public input, scaled and replayed at 60 Hz. Camera is enlarged from CIF. A production test still needs native full-resolution motion and detail. Timings vary between runs, especially on the two-second screen clips. Windows performance was outside this run.

## QP 30 speed screen

[Three paired runs per clip](mac_times.csv) on the encoder at `d3af8b8`, in AB, BA, AB order. Each column shows its median. Ratios divide the two medians. Encode fps covers wmedia send through receive and x264's reported throughput. Wall fps includes process startup, reading the same I420 file and writing Annex B for both. wmedia also writes timing and run logs. Each count above 16.67 ms and each nearest-rank percentile covers 120 wmedia frame times. Output bytes were stable across runs for both encoders and matched the earlier verified probes.

| Clip | Encode fps | x264 fps | Ratio | Wall fps | x264 wall fps | Wall ratio | p95 ms | p99 ms | Late |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| game1080 | 80.87 | 214.83 | 37.6% | 76.00 | 211.90 | 35.9% | 18.47 | 32.03 | 11/120 |
| camera1080 | 94.60 | 179.93 | 52.6% | 84.62 | 177.93 | 47.6% | 13.10 | 17.57 | 2/120 |
| screen1080 | 401.09 | 323.53 | 124.0% | 324.63 | 317.53 | 102.2% | 3.59 | 9.96 | 0/120 |
| game720 | 146.87 | 434.73 | 33.8% | 140.45 | 424.36 | 33.1% | 10.09 | 14.61 | 1/120 |
| camera720 | 171.32 | 443.34 | 38.6% | 163.00 | 432.48 | 37.7% | 7.74 | 8.96 | 0/120 |
| screen720 | 721.82 | 1024.31 | 70.5% | 602.49 | 977.68 | 61.6% | 2.06 | 5.16 | 0/120 |

Only screen1080 clears the preliminary 95% speed threshold under both clocks. The slowest relative case, game720, would need about 2.8× the current encode throughput to reach 95%. An average above 60 fps can still miss individual deadlines. In [separate final single runs](mac_timed_curves.csv), QP 22 also misses 60 fps on game1080 (54.58) and camera1080 (49.26).

## Diagnostic BD-rate against veryfast

Positive values indicate extra bitrate at equal measured quality. [Original points](mac_curves.csv) cover QP 22, 27, 32 and 37 without VBV. One sweep per input used the [benchmark interpolation method](../README.md#default-intra-only-measurement-protocol). FFmpeg decoded the wmedia streams and the driver compared the visible planes byte for byte. Re-encoding all 24 points with the final encoder reproduced the streams, sizes, PTS, DTS and IDR flags. Use the final timing data above for speed. The initial sweep included other machine activity.

| Clip | PSNR | SSIM | VMAF |
|---|---:|---:|---:|
| game1080 | +20.728% | +20.703% | +16.517% |
| camera1080 | +32.510% | +36.409% | +25.986% |
| screen1080 | +12.397% | +8.367% | +10.484% |
| game720 | +12.474% | +6.359% | +12.319% |
| camera720 | +34.676% | +32.140% | +29.674% |
| screen720 | +7.530% | +2.843% | +10.929% |

These curves are unmatched. The QP 30 screen failed, so the full three-pair confirmation at every point was not run. The worst cell is camera1080 SSIM at +36.409%. On screen720, PSNR and SSIM look promising but VMAF still misses. High game VMAF scores approach saturation.

## What changed

The [iteration probes](mac_iterations.csv) use QP 30. Each is a single observation, useful for choosing experiments. `idr_bytes` sums the two IDRs. The [earlier paired screen](mac_screen.csv) used the verified probe at `bc169f9`, including reconstruction output outside the encoder timer.

- `bands` (`8190896`) introduced row slices. `wide` (`e6802cf`) added a shared long-range translation hint. On game1080 the latter changed 43.93 to 60.15 fps, 23.78 to 9.53 Mbit/s and PSNR 39.61 to 40.35 dB. It recovered pans beyond the local search.
- `early` (`4fe471a`) tested inferred skip on all planes. `packed` (`eb23e52`) optimized 4×4 row access and bit writing. `priced`, `noaq` and `guarded` were exploratory search and skip thresholds, including a run without AQ. They exposed a trade-off between camera detail and speed.
- `balanced` (`2330400`) priced motion with QP and limited further search on simple blocks. `direction` (`bc169f9`) added directional chroma prediction and a signalling penalty for Intra4×4. Camera1080 IDR bytes fell from 135,061 to 111,304.
- `chroma` (`a0e63c8`) reduced the Criterion median for `chroma_eighth` from 43.56 ns scalar to 12.26 ns NEON. The six streams and reconstructions remained identical. End-to-end gains were much smaller. `native` used target-cpu=native, fat LTO and one codegen unit, with no consistent gain. `reuse` cached the source and the first luma predictor through mode selection and reconstruction. All six streams and reconstructions matched again.
- `cabac` retains integer motion. `subpel` adds fractional motion but omits mode decisions and AQ. It reached 184.84 fps on game720, still far below the reference. Its [four-point comparison](mac_subpel.csv) worsened game720 BD-rate to +27.48%, +32.65%, +20.20% and camera1080 to +31.54%, +44.91%, +14.24% respectively.

## Live controls

- The [shared worker test](mac_pool.csv) used 120 preloaded frames per session. On game1080, four scoped workers achieved 84.03 fps and a four-worker pool achieved 85.52. Two sessions sharing that pool reached 48.57 and 47.99 fps each. On camera1080 each reached 51.39 fps. All four schedules produced identical packets for each input. A shared pool bounds contention but cannot sustain two 1080p60 game streams here.
- In the [640×360 controls](mac_controls.csv), `live` is the original four-slice run. `rep1` to `rep3` use `dbd26b9`, which checks the combined payload before escaping and takes a larger QP step on substantial overshoot. Cut frame 20 took 29.12 ms in the original run and a median 17.51 ms after that change, at QP 39. With a forced IDR at frame 12, medians were 3.66 ms at 2 Mbit/s and 2.65 ms when simultaneously dropping to 1 Mbit/s. The latter used QP 44 with luma PSNR just 18.51 dB. `rep4` includes predictor reuse. All four scenarios matched the original streams and FFmpeg-verified reconstructions. These 30 Hz tests cannot establish a 1080p60 latency bound.
- [Five minutes of CBR](mac_cbr.csv) used 9,000 CIF frames at 30 Hz in four 75-second stages of 1,500, 750, 500 and 1,200 kbit/s. All 264 sliding ten-second windows wholly within a stage were within ±5% including filler. Every packet fit the simulated budget. Rate changes forced IDRs at frames 2250, 4500 and 6750, taking 1.135, 0.995 and 1.171 ms on the final encoder. The stream, visible reconstruction and per-second counts stayed identical across the retry and reuse changes. FFmpeg independently reproduced the reconstruction. No wall-clock pacing or HRD claim follows.

## Next decision

Keep the one-frame contract and test a larger change to the macroblock pipeline. Batch prediction and cost evaluation over 16×16 or 8×8 regions, share interpolation work across 4×4 blocks, and fuse residual processing. First require byte equivalence. Then measure 8×8 transform selection with the corresponding entropy coding separately. In the camera1080 QP 22 log x264 reported 76.5% intra and 54.2% inter 8×8 transform use. This motivates an experiment, without assigning a share of the gap to that tool.

Small kernel gains, removing coding tools and switching schedulers have not shown a route to the combined target. Allowing frame overlap instead would change the latency and backpressure contract. It would need a separate comparison with a stated in-flight limit. Neither approach justifies relaxing the current gate.

## Reproduction

Prepare and verify [inputs and hashes](mac_protocol.md). Scale each original packed I420 source with `ffmpeg -f rawvideo -pix_fmt yuv420p -s INPUT_SIZE -r 60 -i INPUT -vf scale=W:H:flags=lanczos -frames:v 120 -f rawvideo OUTPUT`. Use a fresh output directory for each run. The [driver](mac_screen.py) records both clocks. For other clips change the input and dimensions together. Use `--probe aq 30` to verify each timed stream independently and compare the Annex B files. For the ablation replace `--tools aq` with `--tools subpel`.

```sh
cargo build --release --locked -p wmedia_bench
python3 crates/wmedia_bench/results/mac_screen.py target/release/wmedia_bench target/inputs target/screen
target/release/wmedia_bench --high 4 --probe aq 30 target/verified 1920 1080 60 120 target/inputs/game1080.yuv
cmp target/verified/wmedia_30.264 target/screen/game1080-1/wmedia_30.264
target/release/wmedia_bench --high 4 --inter --tools aq --qps 22,27,32,37 target/curve 1920 1080 60 120 target/inputs/game1080.yuv
cargo run --release --locked -p wmedia_bench --features rayon --example shared -- target/inputs/game1080.yuv 1080
cargo run --release --locked -p wmedia_bench --example live -- target/controls 4
cargo run --release --locked -p wmedia_bench --example soak -- target/soak-high foreman.yuv aq 4
```

The [benchmark guide](../README.md#local-motion-and-live-control) includes the external decode commands. Use the original 300-frame Foreman file for the soak.

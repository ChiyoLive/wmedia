# Recording can put the first frame of a new scene in a B group

**Open issue at `ecdb5d7`.** A hard cut can change the layout of a picture while preserving its luma histogram. Recording can miss the cut, move a future P picture ahead of the new scene's first picture and code that first picture as a high-QP B picture. A clip average can hide the resulting single-frame loss. This note proposes a change to lookahead. It leaves the encoder unchanged.

## Reproduce without external media

Build with `cargo build --release --locked -p wmedia_bench --features rayon --bin wmedia_bench`. Run the following Python 3 script from the repository root. It uses the [mac-dev3 Recording preset](../presets/mac-dev3.json). The picture switches from left/right halves to top/bottom halves at zero-based frame 25. The small alternating luma offset keeps neighbouring pictures distinct without changing the histogram bins.

```python
import csv, json, os, subprocess, tempfile
from pathlib import Path

exe = Path("target/release/wmedia_bench" + (".exe" if os.name == "nt" else "")).resolve()
cfg = json.loads(Path("crates/wmedia_bench/presets/mac-dev3.json").read_bytes())["recording"]
env = {k: v for k, v in os.environ.items() if not k.startswith("WMEDIA_BENCH_")}
env.update({"WMEDIA_BENCH_" + k: v for k, v in cfg["options"].items()})
with tempfile.TemporaryDirectory() as tmp:
    with (Path(tmp) / "test.yuv").open("wb") as f:
        for t in range(60):
            a, b = (bytes([y + 6 * (t % 2)]) for y in (48, 192))
            y = (a * 160 + b * 160) * 180 if t < 25 else a * 28800 + b * 28800
            f.write(y + bytes([128]) * 28800)
    subprocess.run([exe, "--track", "recording", cfg["tools"], "27",
                    "320x180@24", "60", "test.yuv"], cwd=tmp, env=env, check=True)
    with (Path(tmp) / "latency.csv").open() as f:
        for row in csv.DictReader(f):
            if 24 <= int(row["pts"]) <= 26:
                print(*(row[k] for k in ("pts", "idr", "slice_qp")))
```

Observed output in coding order was `24 false 28`, `26 false 28`, `25 false 34`. FFprobe confirmed P, B, P in display order. The intended behaviour for this abrupt, sustained layout change is to end the old group at 24 and start a new one with an IDR at 25.

## What the preview misses

In [lookahead.rs](../../wmedia_h264_enc/src/lookahead.rs), `Preview::cut` requires **both** a 16-bin histogram L1 distance above 576 and a mean absolute luma difference above 32 on the 32×18 preview grid. The synthetic transition scores 0 and 75 respectively. The additional `settled_cut` check and the large-change guard on B grouping are gated by Live ABR transition handling. Recording uses neither guard. Enabling `settled_cut` alone would still miss cuts followed by motion because it requires a successor distance of at most 4.

On a private 719-frame film excerpt, all five transitions below failed the histogram test. The distances compare adjacent input previews in display order. FFprobe identified the coded types in the continuous Recording stream. The two B pictures had slice QP 36 at CRF 27 and 41 at CRF 32.

| Frame | Histogram L1 | Previous to current | Current to next | Type | CRF 27 frame VMAF | CRF 32 frame VMAF |
|---:|---:|---:|---:|:---:|---:|---:|
| 43 | 412 | 53 | 1 | P | 93.76 | 88.03 |
| 125 | 370 | 50 | 0 | P | 90.53 | 84.42 |
| 165 | 374 | 45 | 2 | P | 92.04 | 85.14 |
| 324 | 196 | 40 | 5 | B | 71.64 | 54.86 |
| 558 | 448 | 53 | 12 | B | 82.90 | 63.56 |

## Estimate the cost of starting a new GOP

Windows, Ryzen 7 6800H, Rust 1.95 MSVC, release, thin LTO, one codegen unit, `-C target-cpu=x86-64-v3`, four workers and four slices, affinity `0x550`. The excerpt was 1920×804 I420 at 24000/1001 fps. Use the same preset as above with `1920x804@24000/1001`, maximum GOP 95. The copyrighted input is excluded. The synthetic example reproduces the decision independently.

We compared one continuous encode to six independent encodes split before frames 43, 125, 165, 324 and 558. These positions came from an external FFmpeg/libx264 veryfast run. Concatenate the Annex B streams in order, decode with FFmpeg using `-xerror -err_detect explode` and passthrough frame timing, check all 719 frames and score against the original I420 with the default libvmaf model. The IDR count rose from 8 to 10 because restarting the GOP also moved scheduled IDRs.

| CRF | Continuous bytes | Split bytes | Rate change | Mean VMAF, continuous → split | Frame 324 | Frame 558 |
|---:|---:|---:|---:|---:|---:|---:|
| 27 | 13,557,478 | 13,704,675 | +1.09% | 93.761 → 93.911 | 71.64 → 91.74 | 82.90 → 100.00 |
| 32 | 6,962,401 | 7,017,439 | +0.79% | 86.438 → 86.746 | 54.86 → 81.91 | 63.56 → 100.00 |

This measures a single clip at fixed CRF. Splitting also resets the lookahead window, reference state and rate control. It uses known boundaries and pays for six process launches. It cannot establish the throughput, false-positive rate or equal-quality savings of an automatic detector.

## Proposed fix and acceptance tests

1. **Classify boundaries in display order.** Keep the current hard-cut path. For Recording, reuse the existing previews to flag large spatial changes even when histogram overlap is high. Compare the jump with motion immediately before and after it. Require the next picture to remain far from the old scene. Reject one-frame flashes that return to the old scene. Check for translation on ambiguous candidates to avoid treating fast pans as cuts. Tune on separate inputs.
2. **Decide before reordering.** Share the boundary decision between B-group selection, tree analysis and IDR selection. Limit the group before a confirmed cut, stop dependency propagation across it and start the new scene through the existing IDR path. For uncertain cases, try preventing a B picture at the boundary while keeping a P anchor. Preserve forced IDRs, rate changes, maximum GOP, drain behaviour and timestamp order. Keep Live and ZeroLatency unchanged during evaluation.
3. **Test decisions and cost separately.** Shift the synthetic cut through each possible B position and test a moving successor, a flash, a pan, a fade, a forced IDR, a rate change and the last queued picture. Assert no reference crosses a confirmed cut and check decoded reconstruction, PTS/DTS and frame count. Compare the original, the B-only guard and the IDR policy in a single process per clip. Measure false positives, missed cuts, per-cut VMAF, fifth-percentile and mean VMAF, equal-quality bitrate, throughput and CPU cycles on held-out clips. Include uncut sequences to expose detector overhead.

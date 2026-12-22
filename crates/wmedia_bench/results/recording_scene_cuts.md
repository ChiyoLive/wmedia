# Recording scene cuts with similar luma histograms

At `ecdb5d7`, Recording could miss a hard cut, move a future P picture ahead of the new scene's first picture and code that first picture as a high-QP B picture. A clip average can hide the resulting single-frame loss. Recording now checks for abrupt layout changes before B-group selection. Live and ZeroLatency retain their existing policies.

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

The old output in coding order was `24 false 28`, `26 false 28`, `25 false 34`. FFprobe confirmed P, B, P in display order. The updated output is `24 false 28`, `25 true 24`, `26 false 34`. The old group ends at 24 and an IDR starts the new scene at 25.

## What the preview misses

In [lookahead.rs](../../wmedia_h264_enc/src/lookahead.rs), `Preview::cut` requires **both** a 16-bin histogram L1 distance above 576 and a mean absolute luma difference above 32 on the 32×18 preview grid. The synthetic transition scores 0 and 75 respectively. The additional `settled_cut` check and the large-change guard on B grouping are gated by Live ABR transition handling. Recording uses neither guard. Enabling `settled_cut` alone would still miss cuts followed by motion because it requires a successor distance of at most 4.

On a private 719-frame film excerpt, all five transitions below failed the histogram test. The distances compare adjacent input previews in display order. FFprobe identified the coded types in the original continuous Recording stream. The two B pictures had slice QP 36 at CRF 27 and 41 at CRF 32.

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

## Recording decision

The existing histogram path stays in place. When a successor arrives, Recording checks the newest queued picture against the previous scene. A candidate needs a preview jump of at least 32, at least twice the preceding step if available and three times the following step. This rejects both edges of a single-frame flash. A large signed brightness shift or a translation of up to two preview cells that explains most of the jump vetoes the candidate.

Confirmed cuts use the forced IDR path before reordering. Temporal AQ drops the link back to the old scene and group planning retains only the new anchor as a predecessor. The check uses the existing queue and adds no buffering. It skips boundaries with a pending rate change or forced access point and needs a successor, so the last input can only trigger the original detector.

## Continuous encoding after the change

The same input, preset, build settings and affinity on a Windows Core i5-13400F produced the original stream hashes before the change. The updated encoder selected all five cuts without external hints. The other IDRs were at 0, 260, 419, 514 and 653. FFmpeg decoded all 719 pictures and the resulting I420 matched the encoder reconstruction byte for byte.

| CRF | Updated bytes | Rate change | Mean VMAF, old → new | Lowest VMAF, old → new | Frame 324 | Frame 558 |
|---:|---:|---:|---:|---:|---:|---:|
| 27 | 13,686,413 | +0.95% | 93.761 → 93.903 | 71.64 → 84.90 | 91.74 | 100.00 |
| 32 | 7,009,935 | +0.68% | 86.438 → 86.735 | 54.86 → 73.55 | 81.91 | 100.00 |

For each CRF we ran two batches with opposite starting orders, one warm-up pair and four alternating pairs per batch. All timed streams matched the corresponding verified stream. Median process throughput over eight runs, including file I/O and drain, changed from 90.60 to 90.22 fps at CRF 27 and from 106.89 to 101.93 fps at CRF 32. Median process cycles rose by 0.59% and 1.84%. Timing varied considerably on this host. These results include the change in picture types and GOP placement.

The [lookahead regression](../../wmedia_h264_enc/tests/lookahead.rs) compares automatic and forced IDRs across several group positions with one or three B pictures allowed. It checks packet contents, presentation order and decode timestamps. The six camera, game and desktop inputs at 720p and 1080p retained their previous Recording CRF 27/32, Live and ZeroLatency bitstreams. This limited sample cannot establish a general false-positive rate. Large translations, rapid edits and dissolves warrant separate testing.

## AVX2 throughput follow-up

The AVX2 path now widens whole rows for the 8×8 residual transform and inverse reconstruction, accumulates squared error for 8×8 and 16×16 blocks and filters strength-four luma and chroma edges in parallel. The strong filter uses separate masks for the two sides. The scalar and NEON kernels are unchanged. The [DSP tests](../../wmedia_dsp/src/h264/motion.rs) compare the filters with individual lines, including values exactly at the thresholds.

We reran the three builds together on each Windows host with the same film excerpt, preset, build options and affinity as above. A is the original encoder, B adds the Recording fix and C adds the AVX2 changes to B. For each CRF, warm up each build once and then run all six orderings (ABC, CBA, BAC, CAB, ACB, BCA). Report median process fps including I/O and drain, and the change in median process cycles. Keep every timed run.

| CPU | CRF | A fps | B fps | C fps | C vs B fps | C vs A fps | C vs B cycles |
|---|---:|---:|---:|---:|---:|---:|---:|
| Ryzen 7 6800H | 27 | 96.97 | 97.58 | 100.96 | +3.46% | +4.11% | −3.70% |
| Ryzen 7 6800H | 32 | 111.24 | 110.60 | 115.47 | +4.40% | +3.80% | −4.40% |
| Core i5-13400F | 27 | 87.89 | 86.79 | 88.99 | +2.52% | +1.25% | −5.17% |
| Core i5-13400F | 32 | 103.10 | 104.95 | 107.96 | +2.86% | +4.71% | −3.93% |

The earlier CRF 32 slowdown varied across runs. Use comparisons within this table for the AVX2 gain. At each CRF, C beat B in all six rounds on the Ryzen host and five of six on the Core i5. Every B and C stream matched the same verified SHA-256 at its CRF on both hosts. All five cuts, the byte counts and the VMAF scores above were preserved. The 24 standard encodes across the three modes also matched their reference hashes. Throughput here covers one film excerpt and two AVX2 CPUs.

## Live comparison

With the same input and the mac-dev3 Live preset, 2, 4 and 8 Mbps ABR all produced IDRs at 43, 125 and 165. The successor distances of 5 and 12 at frames 324 and 558 exceeded the Live limit of 4. Its large-change guard prevented B reordering at both positions. FFprobe confirmed P pictures there. Live used ten frames of lookahead, a 47-frame maximum GOP and a one-second VBV buffer.

| Target Mbps | Actual Mbps | Mean VMAF | Frame 324 VMAF | Frame 558 VMAF |
|---:|---:|---:|---:|---:|
| 2 | 1.838 | 79.73 | 88.32 | 94.92 |
| 4 | 3.756 | 90.09 | 95.27 | 100.00 |
| 8 | 7.641 | 96.03 | 97.64 | 100.00 |

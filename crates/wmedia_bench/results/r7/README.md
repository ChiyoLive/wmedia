# R7 H.264 kernel measurements on Apple M1

The control is `1df5ee8`. The candidate combines CABAC context transitions, shorter CAVLC and Exp-Golomb write paths, and NEON kernels for single-vector chroma interpolation and the High profile forward 8×8 transform. Both builds use rustc 1.98.1 in release mode with Rayon. No picture decisions, slice boundaries, thread budgets or product defaults changed.

## Repeat with CPU load checks

The repeat uses the [timing isolation rules](../tracks_protocol.md#timing-isolation) on the same binaries with no overlapping builds, checks or other benchmark jobs. The [load log](load.csv) includes rejected attempts. The [accepted runs](guarded.csv) and [point report](guarded-summary.csv) use only complete groups of six processes. The 120-second preflight timeouts produced no encoder runs. No limits were relaxed on resume.

| Mode | Points measured | Speed passes | Lowest fps | Lowest % of reference |
|---|---:|---:|---:|---:|
| ZeroLatency | 24/24 | 9 | 130.435 | 67.541 |
| Live | 24/24 | 23 | 94.338 | 94.316 |
| Recording | 24/24 | 24 | 64.662 | 132.399 |

The host stayed busy before Recording game720 at CRF 22. The last 16 Recording points were measured in a later quiet window with the original R7 binary and the same limits. The first 56 results stayed unchanged.

Five speed flags changed between the two sweeps, even though the ZeroLatency and Live pass counts stayed the same. Treat these outcomes as provisional. The load checks reduce contention but do not establish its cause.

| Input | Point | Initial | With load check |
|---|---:|---:|---:|
| ZeroLatency camera1080 | 2 Mbps | 88.528% | 97.598% |
| ZeroLatency camera1080 | 8 Mbps | 101.997% | 88.353% |
| Live camera720 | 8 Mbps | 97.207% | 94.316% |
| Live game720 | 8 Mbps | 92.401% | 95.804% |
| Recording camera1080 | CRF 22 | 58.516 fps | 64.662 fps |

The four ratios compare candidate and reference process medians. Recording camera1080 is limited by the absolute fps floor. Recheck both directions of change and any point within 90–100% of the reference or 54–66 fps before relying on a marginal pass. No new quality measurements are implied by these timing changes.

In the guarded repeat, six points had individual pairs on both sides of the gates. The [point report](guarded-summary.csv) recommends eight repeats based on pair disagreement or proximity to a limit. Also retain ZeroLatency camera1080 at 8 Mbps on the repeat list because its result changed between sweeps. For example, Live camera720 at 8 Mbps passed one pair and failed two. The three ratios ranged from 93.338% to 99.439%. Live game720 at 8 Mbps passed two pairs and failed one, spanning 94.368% to 102.681%.

An [independent repeat](repeat-timing.csv) covered all nine points with a [separate load log](repeat-load.csv). The [second guarded medians](repeat-summary.csv) confirm seven decisions, including Recording camera1080 at CRF 22 with 64.175 fps. Two points remain unstable. Live game720 at 8 Mbps fell from 95.804% to 93.880% of x264. ZeroLatency camera1080 at 4 Mbps rose from 94.930% to 95.956% of OpenH264. Neither later result replaces the original observation.

To verify the archived timing order, accepted load limits and pair counts, run the following after creating `verified.csv` below.

```sh
R=crates/wmedia_bench/results/r7
python3 crates/wmedia_bench/tools/report.py verified.csv "$R/guarded.csv" --load-log "$R/load.csv" > guarded-summary.csv
python3 crates/wmedia_bench/tools/report.py verified.csv "$R/repeat-timing.csv" --load-log "$R/repeat-load.csv" > repeat-summary.csv
```

## Initial external comparison without a load log

The [protocol](../tracks_protocol.md) uses OpenH264 2.7.0 for ZeroLatency, x264 veryfast for Live and x264 medium for Recording. Each of the six locked regression clips has 120 frames at 60 Hz. Both builds use the explicit [moving skip](../motion/README.md#zerolatency-moving-skip) or [buffered](../buffered/README.md) settings for the entire mode. See [settings](../../tools/compare_builds.py) for the exact overrides.

Outside the speed runs, all 72 encodes with reconstruction output reproduced the verified stream hashes. FFmpeg 7.1.1 decoded all 8,640 frames with strict error handling. Every I420 byte matched encoder reconstruction. The [reconstruction digests](reconstruction.csv) cover every frame in display order. To repeat, run the candidate commands with `--verify` and compare `recon.yuv` against the raw output of `ffmpeg -xerror -err_detect explode -i stream.264 -fps_mode passthrough -pix_fmt yuv420p -f rawvideo decoded.yuv` for each point.

The initial timing runs were isolated from our builds, tests and quality work. They lack measurements of other background activity. Treat differences around either threshold as provisional.

The [timing rows](timing.csv) contain three alternating pairs per point. The [point report](summary.csv) uses process medians including startup and drain. All 216 candidate streams matched the SHA-256 digests of the independently decoded quality runs. BD-rates use those archived quality measurements. Threaded x264 ABR can vary between runs. The driver also checks the packet count, byte count, peak outstanding inputs (1, 11 and 41 respectively) and Live VBV budget. Latency includes queue residence with unpaced input.

Each speed point needs at least 60 fps and 95% of the reference throughput. A curve needs PSNR, SSIM and VMAF BD-rates each at most +10%. A clip must meet both requirements across the full ladder.

| Mode | Speed points | Quality curves | Clips meeting both | Lowest fps | Lowest % of reference |
|---|---:|---:|---:|---:|---:|
| ZeroLatency | 9/24 | 6/6 | 2/6 | 129.282 | 62.514 |
| Live | 23/24 | 3/6 | 2/6 | 96.406 | 92.401 |
| Recording | 23/24 | 0/6 | 0/6 | 58.516 | 133.268 |

Only the two screen clips passed every check in ZeroLatency and Live. ZeroLatency missed 15 relative speed checks across camera and game inputs. Live reached 239.769 fps on game720 at 8 Mbps against 259.488 fps for x264. Camera SSIM excess remained +33.679% at 720p and +36.225% at 1080p. Game1080 also exceeded the SSIM limit at +12.272%. Recording fell below 60 fps on camera1080 at CRF 22. Its six SSIM gaps ranged from +14.668% to +53.413%.

These results cover fixed Mac regressions only. The [native development baseline](../development/README.md) used different settings. No validation or test inputs were used. Windows hardware, paced latency, energy, multi-stream load and long-run rate response remain outside this comparison.

## Same-machine build comparison

The [first screen](paired.csv) and [repeat](repeat.csv) each alternate control and candidate three times per clip at 4 or 8 Mbps, or CRF 27. Both builds match the verified streams. For each metric, divide the candidate median by the control median at each point, subtract one and take the median of the six percentage changes. These summaries describe the screen only. Use the external point tests above for acceptance.

| Mode | Run | Faster points | Wall fps change | CPU seconds per video second change | p99 change |
|---|---|---:|---:|---:|---:|
| ZeroLatency | First | 5/6 | +2.63% | −4.10% | −2.53% |
| ZeroLatency | Repeat | 4/6 | +5.05% | −4.99% | −9.60% |
| Live | First | 4/6 | +6.04% | −9.12% | +5.02% |
| Live | Repeat | 6/6 | +5.41% | −6.36% | −5.14% |
| Recording | First | 6/6 | +14.15% | −9.32% | −12.65% |
| Recording | Repeat | 5/6 | +6.19% | −7.04% | −4.55% |

CPU time decreased in 35 of 36 comparisons. Wall throughput decreased in six, with no point slower in both runs. Queue latency remains variable. Live game1080 had higher median p99 in both runs, from 171.07 to 187.57 ms and from 119.26 to 127.97 ms. ZeroLatency camera720 rose from 6.49 to 13.42 ms in the first screen. Each clip has only 120 frames.

## CPU counters

The [counter runs](work.csv) used macOS `/usr/bin/time -l` around the four-worker candidate command without reconstruction. Each row covers one process. Run the binaries in order `base`, `forward`, `forward`, `base`, where `base` is the control and `forward` includes all four changes. The `dev` row uses Live on native CDEF Dance with `aq-tree-b-rdo-angles` and no overrides. Other inputs use the fixed settings above. The table compares the two-run means. Coarse process clock readings in this file are excluded from acceptance.

| Mode | Input | Point | Instructions | Cycles |
|---|---|---:|---:|---:|
| Live | CDEF Dance | 16 Mbps | −9.87% | −10.66% |
| ZeroLatency | camera1080 | 16 Mbps | −2.37% | −0.13% |
| ZeroLatency | game1080 | 8 Mbps | −3.78% | −6.86% |
| Live | camera1080 | 16 Mbps | −10.50% | −7.23% |
| Live | game1080 | 8 Mbps | −9.79% | −8.53% |
| Recording | camera1080 | CRF 27 | −11.12% | −13.55% |
| Recording | game1080 | CRF 22 | −10.18% | −8.01% |

## Reproduction

The commands below reproduce the initial measurements. To apply the load check, add `--load-log` with a fresh path to each comparison, for example `--load-log paired-load.csv`. In the Python loop append `"--load-log", mode + "-load.csv"` to the command list. Keep comparison sessions separate from all other builds and checks.

From the repository root, set `OLD` to the control binary built with the same flags and `OH` to the OpenH264 harness from the [protocol](../tracks_protocol.md). Prepare the [locked corpus](../../datasets/README.md) and unset all `WMEDIA_BENCH_*` variables.

```sh
B=crates/wmedia_bench
cargo build --release --locked -p wmedia_bench --features rayon --bins --example track_bd
python3 "$B/tools/compare_builds.py" "$OLD" target/release/wmedia_bench > paired.csv
python3 "$B/tools/compare_builds.py" "$OLD" target/release/wmedia_bench > repeat.csv
PYTHONPATH="$B/tools" python3 - "$OH" <<'PY'
import os, subprocess, sys
import compare_builds as builds
import tracks

sources = tracks.locked_inputs("regression", tracks.corpus.cache_root(), builds.CLIPS)
paths = [path for path, *_ in sources]
assert {path.stem for path in paths} == builds.CLIPS
for mode, quality in builds.QUALITY.items():
    env = dict(os.environ, **{"WMEDIA_BENCH_" + k: v for k, v in builds.settings(mode).items()})
    tools = "modes" if mode == "zero" else "aq-tree-b-rdo-angles"
    with open(mode + ".csv", "w") as out:
        subprocess.run([sys.executable, tracks.__file__, mode, "confirm", *paths,
                        "--tools", tools, "--openh264", sys.argv[1]], env=env, stdout=out, check=True)
PY
awk 'FNR > 1 || NR == 1' zero.csv live.csv recording.csv > timing.csv
awk 'FNR > 1 || NR == 1' "$B/results/motion/moving_skip.csv" "$B/results/buffered/live.csv" "$B/results/buffered/recording.csv" > verified.csv
python3 "$B/tools/report.py" verified.csv timing.csv > summary.csv
```

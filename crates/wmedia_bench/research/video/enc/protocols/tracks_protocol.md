# Software encoder comparisons

Use the [six hashed inputs](regression_inputs.md) at 60 Hz for the Mac leg. Test [native captures](public_inputs.md) and Windows separately. One configuration per mode and profile across the whole corpus. Use progressive I420 and the [same maximum IDR interval](#keyframe-intervals) on both sides. Never permit drops. Reference engines run as external programs only.

| Mode | Fixed reference | Operating points |
|---|---|---|
| ZeroLatency (`Profile::Baseline`) | [Cisco OpenH264 v2.7.0](https://github.com/cisco/openh264/releases/tag/v2.7.0), CAMERA_VIDEO_REAL_TIME, MEDIUM_COMPLEXITY, RC_BITRATE_MODE, Constrained Baseline, CAVLC, one short reference and one spatial and temporal layer, four fixed slices, AQ off (effective setting with this RC mode), no load balancing, no scene detection, no frame skip | 1, 2, 4, 8 Mbps at 720p and twice those at 1080p. wmedia uses ABR with one second of buffer credit and no filler. Strict CBR with filler remains a separate control. Verify immediate output and periodic IDRs with a two-second limit. |
| ZeroLatency (`Profile::High`, default) | x264 0.165.3222 b35605a veryfast, `--tune zerolatency`, High, bitrate = VBV maxrate, one second VBV | Same ladder. wmedia writes Constrained High (`640cXX`, VUI `max_num_reorder_frames = 0`), no lookahead or reordering, immediate output, and periodic IDRs with a two-second limit. |
| Live (`Profile::High`, default) | x264 0.165.3222 b35605a veryfast, High, bitrate = VBV maxrate, one second VBV, default tune | Same ladder. Keep scene detection, B-frames, rate lookahead and frame threading. |
| Recording (`Profile::High`, default) | Same x264 binary, medium, High, default tune | CRF 22, 27, 32, 37. No VBV. |

Screen at the third bitrate or CRF 27. Rank by worst throughput ratio then tail latency. Run exploratory curves even on a miss to diagnose quality. A confirmation requires AB, BA, AB pairs per point on an idle machine with matched input and output handling. At each operating point divide the median wmedia throughput by the median control throughput on the same machine. Require at least 90% in the first group and in every repeat. Report absolute fps separately. Native frame rates describe the inputs. Include startup and drain in process time. Report encode-only timing separately, CPU seconds per second of video, peak RSS, energy when available, p95/p99 latency, fraction above a frame period, maximum queue depth, forced IDR and rate-step response. Validate packet timing, random access, full drain and reconstruction against independent decoding outside speed trials.

### ZeroLatency profiles and earlier comparisons

An exploratory Apple M1 comparison with four workers and four slices on 21 development and regression inputs found 20 quality passes against OpenH264 and one undefined curve. Against x264 veryfast with `--tune zerolatency`, only 12 passed. All nine misses exceeded the SSIM limit, particularly on games and camera footage. This makes x264 a more useful target for improving compression. The pilot measured luma PSNR and SSIM. Keep it separate from the all-plane scores below. Large gains on static content can reflect how little of the requested rate each encoder uses. Report actual rates.

That pilot used Constrained Baseline for wmedia. Keep its results separate from the default Constrained High track. Compare the WebRTC Baseline fallback to OpenH264. Keep rusty_h264 results separate from acceptance.

## Quality decisions

Every input and resolution must pass. Keep all four original points and every extension for both encoders. Count every Annex B byte, including filler. Compare actual rates and report target deviations separately. Never average away a miss across clips, schedules or modes.

1. **Standard comparison.** Fit strictly increasing [PCHIP curves](../../../../src/lib.rs) over the common quality interval for PSNR, SSIM in dB and VMAF. Each BD-rate must be ≤ +10% before rounding. Report `PASS_BD_RATE` when all three pass.
2. **Paired extension.** Use [the planner](../../../../tools/video/enc/quality_gate.py) on the original verified ladder before timing. For disjoint ranges on otherwise monotone metrics, halve the lowest streaming target or raise the largest CRF by five. For a repeated or non-monotone control, appending samples cannot restore strict monotonicity. If any control point lacks a match, double the highest target or lower the smallest CRF by five. Skip this extra encode when every point already has a match. Use one paired extension per affected ladder, prioritizing disjoint ranges. Recompute all three BD-rates on the full table.
3. **Measured point comparison.** Only a duplicate or non-monotone control or a remaining lack of overlap can explain a missing integral. For every reference point, including repeats of the same output and any extension, find a single measured wmedia output on the same clip and schedule with actual bitrate ≤ 1.10 × reference bitrate and PSNR, SSIM and VMAF **all** at least as high. Compare raw SSIM directly since the dB transform preserves order. Choose the lowest qualifying actual bitrate, breaking ties by target. Matching across targets and reusing a measured output are allowed. No interpolation, extrapolation, dropping dominated points or combining metrics across outputs. Require complete coverage for `PASS_POINTWISE`. Leave missing BD-rates as `n/a`.

A defined metric above +10% or a repeated or non-monotone wmedia curve is `FAIL_QUALITY`. Missing paired measurements or inconsistent stream data give `FAIL_CORRECTNESS`. Encoding, decoding, reconstruction, frame count, GOP and buffer checks must succeed before scoring. A rejected run cannot be certified. Unexplained missing integrals and incomplete point coverage remain `UNRESOLVED`. These cases stay in the denominator and cannot pass.

[The scorecard](../../../../tools/video/enc/scorecard.py) reports `quality_status`, the original curve diagnostic in `quality_issue`, and `pointwise_matches` as reference=candidate target pairs (bps or CRF). The overall `status` keeps the quality decision unless a quality pass fails timing (`FAIL_SPEED`) or Live delay (`FAIL_LATENCY`). Check the separate flags for simultaneous misses. For the matching control in the table above, only `PASS_BD_RATE` and `PASS_POINTWISE` count as passes. Report their counts separately and require zero unresolved clips. The lower-level `curve_ok` in `summary` continues to describe only the three integrals.

## Keyframe intervals

Use the encoded constant frame rate `num/den` and the largest whole number of pictures within the limit, `floor(seconds × num / den)`. Include the IDR itself. Do the multiplication before the division using integers. This is independent of measured encoding speed, lookahead, threading and the one-second VBV capacity.

| Input fps | ZeroLatency and Live, 2 s | Recording, 4 s |
|---|---:|---:|
| 25 | 50 | 100 |
| 30000/1001 | 59 | 119 |
| 30 | 60 | 120 |
| 50 | 100 | 200 |
| 60000/1001 | 119 | 239 |
| 60 | 120 | 240 |

The test CLI and Rust track harness use `EncodingMode::recommended_keyframe_interval`. The harness checks its settings against the Python calculation. OpenH264 returns the configured intra period. x264 receives `--keyint` and reports the value in its SEI. Quality runs read the Annex B stream independently. Count one first slice per progressive picture, require an initial IDR, bound every IDR gap and check the final partial GOP. In ZeroLatency, wmedia and OpenH264 use the exact period. In all three modes x264 may insert earlier IDRs at cuts. Live and Recording also allow earlier IDRs for wmedia. Count from the last IDR. Keep closed GOPs and the existing scene-change policy.

All development clips share one list. Seven of them are [long windows](../../../../datasets/README.md#long-windows). At 60 fps a 120-frame clip contains only one scheduled IDR in all three modes. The 16-second windows cover eight streaming or four recording intervals without repeating input or resetting state. These are further windows from seven of the same works. Keep validation and final test media closed.

Changing the limit from 60 frames to a fixed time had [its own effect](../common/scene_changes.md#gop-length).

## Whole-machine comparison

For the Apple Silicon comparison use the [Homebrew](https://formulae.brew.sh/formula/x264) r3222 arm64 executable. Verify `command -v x264`, `file -L "$(command -v x264)"` and `x264 --version` in the same environment as the driver. Keep the runtime CPU capabilities line and check for `ARMv8 NEON DotProd` on this M1. If using a separate binary, prepend its directory to `PATH` for all three stages. A thread setting alone cannot identify the build.

The machine drivers check the first line of `x264 --version` before running x264. They print the resolved CLI path and executable SHA-256 to stderr. To run a separate sensitivity check with r3108, select it on `PATH` and supply `--x264-version "0.164.3108 31e19f9"` to every stage that invokes x264. The override pins the selected executable's reported version. It does not install or switch binaries. Candidate-only runs and ZeroLatency against OpenH264 have no x264 dependency.

Use all CPUs available to the process. The CLI drivers select `--execution machine` by default. Leave the x264 CLI's thread count unspecified. The default is automatic. For ZeroLatency verify slice threading with multiple threads, no B pictures, no MB-tree and zero rate-control lookahead in the x264 SEI. For Live and Recording keep the preset's frame threads, lookahead, MB-tree, B-picture policy and default tune. The candidate uses one Rayon worker per available CPU (up to 255) and one slice per worker (up to 16). On this eight-core M1 that gives eight workers and eight slices. The encoder library accepts an application-owned pool. Worker counts describe capacity. The operating system schedules the work. There is no affinity setting.

When `MERGE_SKIPPED_SLICES=1` is in the candidate preset, the configured slices are still independent parallel row bands. Packet assembly can encode consecutive all-skip P bands in one slice. The execution field records the configured band count. Report this option and count actual slice NAL units separately when comparing the overhead. Retain every input picture and count all transmitted bytes. The default and historical presets emit one slice per band.

Keep `--execution fixed4` for the four-thread, 60-frame archive. ZeroLatency archive references require `--openh264 PATH` because these rows carry no encoder tag. The current driver passes `--legacy-gop` to the Rust track command for this replay. Matched I/P and CQP diagnostics retain their original intervals. Use `--workers N` and `--slices N` independently or `--x264-threads auto|N` for a separate sensitivity run under `machine`. Keep the same settings for quality, confirmation and delay. A change of slices affects prediction and the coded stream. Regenerate the entire candidate quality ladder when changing slices. Re-measure the control quality ladder when changing x264 threads, even if the preset name stays the same.

To evaluate the [local CLI's configuration](../../../../../wmedia_cli/README.md) against the automatic controls, add `--workers 4 --slices 4` to `screen` or `accept`, or to each of `sweep`, `delay` and `confirm` in a separate directory. Leave the execution policy at `machine`. The `fixed4` policy also changes the control. Verify CLI parity by passing the same I420 file, `--raw WIDTHxHEIGHT@FPS`, mode and operating point to `wmedia` and comparing the SHA-256 of its raw `.264` output with the candidate quality row. Measure both configurations through the same benchmark executable to avoid charging just one of them for container I/O or format detection.

Machine rows carry an `execution` field before the stream SHA-256. For wmedia it records workers, slices and lookahead. On ZeroLatency the driver reads the SPS and appends the candidate profile, for example `wmedia/8/8/0/high/gop120` or `wmedia/8/8/0/baseline/gop120`. For OpenH264 it records the request, effective workers, slices and lookahead. For x264 it records the request, effective encoding threads (slice threads for ZeroLatency), lookahead threads, rate-control lookahead and the SHA-256 of the encoder's settings string in the SEI. Each field ends in `/gopN`, where N is the verified frame limit. Check the suffix against the manifest rate on join, confirmation, Live delay and scorecard export. Check each timed row against the corresponding quality row. A different control build or policy requires fresh measurements. Four-thread archive rows lack the execution field. Earlier automatic-thread rows lack the GOP suffix and cannot be reused with the new protocol. Keep build identities, load logs, detailed process records and unrounded results in the local experiment directory.

## Delay and acceptance

Measure delay in input frame intervals. For each emitted packet, subtract its zero-based presentation index from the index of the most recent complete input submitted, including the final drain. Take the maximum over the clip. This measures the input needed for a specific picture to reach the caller, including B-picture reordering. Also report peak outstanding inputs and p95/p99 time in milliseconds. A queue count includes the current input and does not capture all reordering.

* Both ZeroLatency profiles return each picture immediately, with no lookahead or reordering. Verify one packet per input and at most one outstanding input. Use the same reference for quality and throughput, OpenH264 2.7.0 for Baseline and `x264 veryfast --tune zerolatency` for High.
* Live must stay at or below x264 veryfast's maximum packet delay on the same input, point and machine. Match the ten future pictures in the rate-control analysis window. The control can buffer additional frames for threading and reordering. Measure the pinned CLI separately from throughput using raw input, verbose per-frame output and presentation order recovered by independent decoding. Keep the same thread policy and ABR/VBV ladder. A missing or incomplete delay measurement cannot certify Live.
* Recording matches the 40 future pictures of x264 medium. A longer window is a separate experiment. Recheck speed, quality, peak queue, memory, priming, backpressure, drain and reconstruction before changing the baseline.

The [Live probe](../../../../tools/video/enc/live_delay.py) feeds one incomplete raw picture into a pipe before reading x264's verbose frame events. It withholds the last byte until the observation boundary. FFprobe packet positions map decoded frames back to coded order. Check input and packet counts, presentation order, worker settings and the final drain. The result includes CLI input buffering and event granularity. It is an observation of this executable, with possible extra delay from prefetch. Keep it separate from the configured analysis depth and wall-clock latency. Use the same x264 binary in quality, delay and timing runs.

A pass covers every operating point of the clip, including extensions, and the [quality decision](#quality-decisions). Keep preset selection independent of clip identity. Report per-clip results, medians and worst cases. Keep [rusty_h264](single_slice.md#compare-all-three-tracks-to-rusty_h264) comparisons separate. Historical scores retain their published rules, including the earlier 95% and 60 fps thresholds. Label rescoring of the original measurements explicitly.

## Timing isolation

Finish builds, tests, corpus preparation and decode checks before timing. Run one comparison at a time. Avoid other CPU or I/O intensive tasks. Keep the entire AB, BA, AB sequence together. Repeat borderline points independently and disclose changes of outcome.

On Linux, macOS and Windows, `screen` and `accept` apply a load check to every timing group. For manual `sweep` speed runs or `compare`, use `--load-log PATH`. Supply a fresh path for each invocation. The [load check](../../../../tools/common/cpu_load.py) samples the busy time of the processor outside the timed process, per core on macOS and in total on Windows. Linux uses the allowed CPUs from the affinity mask and counts steal time as lost capacity. It subtracts driver and child CPU seconds from the busy CPU time and divides by elapsed seconds. The result estimates other work in logical cores. It cannot detect all sources of interference, including thermal throttling and I/O contention.

The driver waits for a one-second interval with at most 0.8 cores busy. It repeats the entire point if estimated background work exceeds 1.0 core over the group or 1.5 cores over any individual run. The log retains the preflight sample, number of checks, group mean, highest run mean and decision for each attempt. After 120 busy preflight checks or five rejected groups the command fails. Encoder and stream validation failures propagate immediately. The manual check requires complete timing groups and cannot be combined with `quality` or `--keep-going`.

Pass the same log to `bench.py video enc h264 summary` for external comparisons. The report requires exactly one accepted attempt per measured point and six consecutive rows in reference, wmedia, wmedia, reference, reference, wmedia order. Rejected attempts can remain in the log. The extra columns show the minimum and maximum paired throughput ratios, how many pairs met the relative speed requirement and whether to repeat the point. A split decision or a ratio of medians from 85% to 95% inclusive triggers a repeat recommendation. Keep the original measurements when repeating. Check previous changes of outcome separately. The speed flag still uses the two process medians.

For example, after preparing a matching Live `quality.csv`, rerun one point with `--point` and a fresh log. Use bitrate in bits per second or CRF for Recording. This option requires one input file and retains all three pairs.

```sh
python3 "$B/tools/bench.py" video enc h264 sweep live confirm "$D"/{game,camera,screen}{720,1080}.yuv --tools aq-tree-b-rdo-angles --load-log load.csv > timed.csv
python3 "$B/tools/bench.py" video enc h264 summary quality.csv timed.csv --load-log load.csv > summary.csv
python3 "$B/tools/bench.py" video enc h264 sweep live confirm "$D/camera720.yuv" --point 8000000 --tools aq-tree-b-rdo-angles --load-log repeat-load.csv > repeat.csv
python3 "$B/tools/bench.py" video enc h264 summary quality.csv repeat.csv --load-log repeat-load.csv > repeat-summary.csv
```

### Time left at each operating point

For each directory completed by [confirmation](../../../../tools/video/enc/confirm.py), save the full-precision curves alongside the quality, timing, repeat and load tables. Run [headroom.py](../../../../tools/video/enc/headroom.py) once per set or pass disjoint directories together.

```sh
target/release/examples/track_bd --full-precision "$RUN/quality.csv" > "$RUN/curves.csv"
python3 crates/wmedia_bench/tools/bench.py video enc h264 headroom "$RUN" > "$RUN/headroom.csv"
```

With the measured control throughput held fixed, the maximum time per frame is `1000 / (0.90 × reference_fps)` milliseconds. Divide that limit by the current time per frame and subtract one. A margin of +20% allows 20% more wall time. A margin of −5% requires cutting current wall time by 5%. Compute each comparison within its own timing group and keep the lower margin when the point was repeated. A median across points gives a sense of typical cost. The minimum determines how much slower the whole track could run without a miss.

## Complete a development comparison

Use a release build with the `rayon` feature and the `track_bd` example. Prepare the inputs separately. For example, from the workspace root run the following on a quiet machine.

```sh
B=crates/wmedia_bench
cargo build --release --locked -p wmedia_bench --features rayon --bin wmedia_bench --example track_bd
python3 "$B/tools/bench.py" video enc h264 screen --mode live --input camera720 --output target/live-screen
python3 "$B/tools/bench.py" video enc h264 accept --mode live --input camera720 --output target/live-confirm \
  --reference-run target/live-screen
python3 "$B/tools/bench.py" video enc h264 accept --mode recording --split regression --split dev \
  --output target/recording-development
```

Each run covers one mode and profile. Use `--mode zero` for High. Add `--profile baseline --openh264 PATH` for the WebRTC fallback. The default is `mac-dev4`. Use any repeated combination of development and regression groups or named inputs. Each name must be inside the chosen groups.

- `run.json` pins the selected inputs, build, environment, control and preset before measurement. For an interrupted run, repeat the command with `--resume`. Keep the complete directory, including `.runs`, for this purpose. A new configuration needs a fresh directory.
- `quality.csv`, `curves.csv` and `quality_status.csv` keep the verified points, full-precision integrals and decisions. With `--reference-run`, the nominal reference rows come from a completed run with compatible inputs, machine, protocol and control. All candidate points and paired extensions run again. The Live probe writes `delay.csv` outside timing.
- `screen.csv` and `screen-load.csv` cover a single timing point per clip. `summary.txt` contains the CSV summary of the first timing groups. Read `quality_status.csv` for the quality verdict even when `curve_ok` is zero.
- `accept` writes `timing.csv`, `repeat.csv`, both load logs and `scorecard.csv`. A nonzero exit with a completed `outcome.json` records an acceptance miss. A screen cannot certify a track. Without a completed outcome, investigate the failed stage before relying on any results.

### Run individual stages or review archives

The lower-level commands use the same measurement, planner, load guard and scoring functions. They also support historical tables and isolated diagnostics. Build the binaries as below. Set `R` to a fresh directory for one mode and one execution policy. For the locked regression and development sets, use the following sequence for Live. Quality and delay run outside timing. Generate paired extensions from each nominal table with the same binaries, preset, worker and slice settings. When no extra points are needed, the planner writes just the CSV header. Keep the two split tables separate. Stop on any failed command.

```sh
B=crates/wmedia_bench
for split in regression dev; do
  python3 "$B/tools/bench.py" video enc h264 sweep live quality --preset mac-dev4 --split "$split" \
    > "$R/live-$split.csv" 2> "$R/live-$split.log" || exit 1
  python3 "$B/tools/bench.py" video enc h264 sweep live quality --preset mac-dev4 --split "$split" \
    --extend-from "$R/live-$split.csv" > "$R/extension-$split.csv" 2> "$R/extension-$split.log" || exit 1
done
python3 "$B/tools/bench.py" video enc h264 join "$R" --mode live
python3 "$B/tools/bench.py" video enc h264 delay "$R" --preset mac-dev4 --split regression --split dev
python3 "$B/tools/bench.py" video enc h264 confirm "$R" --preset mac-dev4 --split regression --split dev
python3 "$B/tools/bench.py" video enc h264 score "$R" --mode live --split regression --split dev > "$R/scorecard.csv"
python3 "$B/tools/bench.py" video enc h264 headroom "$R" > "$R/headroom.csv"
```

To test only some clips, repeat `--input NAME` in the quality driver, the join and the scorecard. Drop the splits you do not use. Delay and confirmation follow the joined quality table. Use one directory per selection, mode and execution policy. With a custom cache, pass `--root "$CACHE"` to the quality driver, delay and confirmation.

For Recording and ZeroLatency omit the Live delay probe. For ZeroLatency High use `zero` in place of `live` in commands and filenames. Use `--preset mac-dev4` throughout for the frozen baseline. The two quality stages and confirmation default to the same x264 control. The planner is restricted to machine-mode regression and development inputs. A partial run cannot certify a whole split. The join also accepts the historical single `extension.csv`. Never supply the same extension twice.

Keep previously frozen points for like-for-like comparisons. Both Mini Metro Live baselines include 500 kbps. Only the continuous window needs that extension for overlap in the archived quality data. If the planner omits a frozen half-rate point, include it separately with `--input mini-metro --half-rate` in `extension.csv` before joining. The historical ZeroLatency runs against OpenH264 added 16 Mbps for Mini Metro and 32 Mbps for Probably Stolen. Plan any extensions afresh for x264.

The manual `sweep zero screen` command below takes three pairs at one point per clip. A guarded confirmation takes three pairs at each point. Repeat the weakest point per clip, all six regression ladders, previously sensitive points and all split or borderline decisions. Keep every original result.

## Reproduction on Apple Silicon

Set D to the input directory. Run from the repository root with the pinned x264 CLI on PATH. Keep stderr with the raw results.

```sh
B=crates/wmedia_bench
cargo build --release --locked -p wmedia_bench --features rayon --bins --example track_bd
python3 "$B/tools/bench.py" video enc h264 sweep zero screen --preset mac-dev4 "$D"/{game,camera,screen}{720,1080}.yuv > screen.csv
python3 "$B/tools/bench.py" video enc h264 sweep zero quality --preset mac-dev4 "$D"/{game,camera,screen}{720,1080}.yuv > quality.csv
target/release/examples/track_bd quality.csv
python3 "$B/tools/bench.py" video enc h264 summary quality.csv screen.csv > summary.csv
```

The report checks the execution tag at each point, including the x264 settings digest, and checks wmedia and OpenH264 packet-stream hashes against the independently decoded runs. It rejects duplicate or incomplete timing pairs. Threaded x264 rate control can vary between invocations. On the six regression inputs, three runs of x264 zerolatency moved BD-rates by up to two percentage points. Compare builds against the same x264 run when judging small gains. The report calls `track_bd --full-precision` and compares each BD-rate to +10% before rounding for display. Rebuild the helper before running the report. The point and curve flags are independent. A single timing point cannot certify the ladder.

Use `confirm` for the repeated speed ladder. Use `live` or `recording` in place of `zero` for the other tracks. Use `--side reference` or `--side candidate` to isolate an encoder. The POSIX driver measures individual process costs via wait4. x264 CLI does not provide per-frame latency. Quality runs include separate reconstruction output and are excluded from process comparisons.

The ZeroLatency example uses Constrained High with CABAC. The buffered candidates use High with AQ and 10 or 40 future frames. Use the named preset for the full comparison. Check peak outstanding inputs (1, 11, 41, capped by clip length). Buffered p95/p99 include queue residence in an unpaced run. The late count measures residence above one frame period, which is expected for buffered modes. Quality passes include reconstruction writes and do not establish latency. The buffered encode clock excludes priming calls that produced no packet. Use the process clock including priming and drain to compare throughput.

### OpenH264 comparison for ZeroLatency

Build the [Cisco v2.7.0 source archive](https://codeload.github.com/cisco/openh264/tar.gz/refs/tags/v2.7.0) separately. SHA-256 `5178775c8b440073e70920e97d195efff721c0e56d0a78cc82c919e95d54924d`. Set O to its absolute extracted path.

```sh
make -C "$O" -j4 OS=darwin ARCH=arm64 libopenh264.a
c++ -O3 -std=c++17 -I"$O/codec/api" "$B/tools/video/enc/openh264.cpp" "$O/libopenh264.a" -o "$D/ohbench"
```

Use a separate directory for each profile. Both use mode `zero` and filenames such as `zero-regression.csv`. Repeat the High commands with `--profile baseline --openh264 "$D/ohbench"` on both quality stages, speed screening and confirmation. The wrapper implies Baseline when the profile is omitted. The driver rejects an explicit High profile with OpenH264. The join, report and scorecard read the profile from the measurements. They reject mixed profiles or a mismatched reference. Archived ZeroLatency passes without an SPS-verified profile are marked `COMPARISON_ONLY` when rescored.

```sh
python3 "$B/tools/bench.py" video enc h264 sweep zero quality --split regression --preset mac-dev4 \
  --profile baseline --openh264 "$D/ohbench" > "$R/zero-regression.csv" 2> "$R/zero-regression.log"
```

For a candidate-only run use `--profile baseline --side candidate`. Keep the four original points and plan extensions with the corresponding reference. Never reuse a High extension for Baseline.

Use CAMERA_VIDEO_REAL_TIME, MEDIUM_COMPLEXITY, RC_BITRATE_MODE, Constrained Baseline, CAVLC, one short reference, one spatial and temporal layer, automatic workers with four fixed slices, no load balancing, no scene detection and no frame skips. OpenH264 reports AQ disabled on parameter readback even when requested in this configuration. Pin it off and check readback. OpenH264 also warns about rate control without skips. Keep skips disabled and measure deviations. The driver checks output timestamps, lengths and IDR cadence.

## Windows Live diagnostic

Use `--ffmpeg-x264` for a separate Windows comparison with FFmpeg's libx264 veryfast. The driver reads CPU time and peak working set from the child process on Windows. This front end and x264 version differ from the pinned CLI run. Keep these results separate. See the [live-balanced measurements and commands](../windows/live_and_zero_latency.md#live-balanced).

## B-picture diagnostic

For Live and Recording, repeat only the x264 quality runs with `--bframes 0`. This changes dependent decisions such as lookahead and rate allocation too. The driver labels these observations `x264-ip` and rejects this flag for speed measurements or the wmedia candidate. The curve tool accepts the diagnostic in its own comparison and rejects mixing the two candidates. Keep the formal defaults in every acceptance run.

```sh
B=crates/wmedia_bench
for mode in live recording; do
  python3 "$B/tools/bench.py" video enc h264 sweep "$mode" quality "$D"/{game,camera,screen}720.yuv --execution fixed4 --side reference --no-bframes > "ip-$mode.csv"
done
awk -F, 'NR==1 || ($1!="zero" && $2~/720$/ && $4=="reference")' quality.csv > defaults.csv
target/release/examples/track_bd defaults.csv ip-live.csv ip-recording.csv
```

## IDR and inter bytes

Use the verified quality table for one schedule and the same preset, manifest, inputs and worker settings. For the four-worker CLI configuration run

```sh
python3 "$B/tools/video/enc/picture_cost.py" "$R/quality.csv" --preset mac-dev4 --workers 4 --slices 4 \
  --split regression --split dev --details > "$R/costs.csv"
```

For the machine defaults omit both overrides. The tool re-encodes only the clips in the table. The driver re-encodes each wmedia point and verifies its execution settings and SHA-256 before summing packet lengths by IDR flag. Inter bytes include the B pictures. All Annex B overhead stays with its access unit. Reject incomplete runs and use the original full-stream rates for acceptance.

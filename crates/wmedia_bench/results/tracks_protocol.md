# P2.6 software encoder comparisons

Use the [six hashed inputs](mac_protocol.md) at 60 Hz for the Mac leg. Test [native captures](native_inputs.md) and Windows separately. Preserve P2.5 as historical regression data. One configuration per mode across the whole corpus. Four workers, progressive I420, GOP limit 60. Never permit drops. Reference engines run as external programs only.

| Mode | Fixed reference | Operating points |
|---|---|---|
| ZeroLatency | [Cisco OpenH264 v2.7.0](https://github.com/cisco/openh264/releases/tag/v2.7.0), CAMERA_VIDEO_REAL_TIME, MEDIUM_COMPLEXITY, RC_BITRATE_MODE, Constrained Baseline, CAVLC, one short reference and one spatial and temporal layer, four fixed slices, AQ off (effective setting with this RC mode), no load balancing, no scene detection, no frame skip | 1, 2, 4, 8 Mbps at 720p and twice those at 1080p. wmedia uses ABR with one second of buffer credit and no filler. Strict CBR with filler remains a separate control. Verify immediate output and IDR every 60 frames. |
| Live | x264 0.164.3108 31e19f9 veryfast, High, bitrate = VBV maxrate, one second VBV, default tune | Same ladder. Keep scene detection, B-frames, rate lookahead and frame threading. |
| Recording | Same x264 binary, medium, High, default tune | CRF 22, 27, 32, 37. No VBV. |

Screen at the third bitrate or CRF 27. Rank by worst throughput ratio then tail latency. Run exploratory curves even on a miss to diagnose quality. A confirmation requires AB, BA, AB pairs per point on an idle machine with matched input and output handling. Require median throughput ≥60 fps and ≥95% of reference at every point. Include startup and drain in process time. Report encode-only timing separately, CPU seconds per second of video, peak RSS, energy when available, p95/p99 latency, fraction above a frame period, maximum queue depth, forced IDR and rate-step response. Validate packet timing, random access, full drain and reconstruction against independent decoding outside speed trials.

Count every Annex B byte, including filler. Report target deviations separately. Use actual bitrate and [PCHIP integration](../README.md) over the common quality range with PSNR, SSIM in dB and VMAF. Each metric must be ≤+10% **for every input and resolution**. Retain all original points. Extend disjoint ranges by halving or doubling bitrate or moving CRF by five. Missing results, decode errors and non-monotone or disjoint curves cannot pass. No averaging across clips or modes.

## Reproduction on Apple Silicon

Build the [v2.7.0 source archive](https://codeload.github.com/cisco/openh264/tar.gz/refs/tags/v2.7.0) separately. SHA-256 `5178775c8b440073e70920e97d195efff721c0e56d0a78cc82c919e95d54924d`. Set O to its absolute extracted path, D to the input directory. Run from repository root. Keep stderr with the raw results.

```sh
make -C "$O" -j4 OS=darwin ARCH=arm64 libopenh264.a
B=crates/wmedia_bench
c++ -O3 -std=c++17 -I"$O/codec/api" "$B/tools/openh264.cpp" "$O/libopenh264.a" -o "$D/ohbench"
cargo build --release --locked -p wmedia_bench --features rayon --bins --example track_bd
python3 "$B/tools/tracks.py" zero screen --tools modes "$D"/{game,camera,screen}{720,1080}.yuv --openh264 "$D/ohbench" > screen.csv
python3 "$B/tools/tracks.py" zero quality --tools modes "$D"/{game,camera,screen}{720,1080}.yuv --openh264 "$D/ohbench" > quality.csv
target/release/examples/track_bd quality.csv
python3 "$B/tools/report.py" quality.csv screen.csv > summary.csv
```

The report checks wmedia and OpenH264 packet-stream hashes against the independently decoded runs. It rejects duplicate or incomplete timing pairs. Threaded x264 rate control can vary between invocations. The point and curve flags are independent. A single timing point cannot certify the ladder.

Use `confirm` for the repeated speed ladder. Compare bitstream hashes against verified encodes. Use `live` or `recording` in place of `zero`, with `--tools aq` and without `--openh264`. Use `--side reference` or `--side candidate` to isolate an encoder. The POSIX driver measures individual process costs via wait4. x264 CLI does not provide per-frame latency. Quality runs include separate reconstruction output and are excluded from process comparisons.

The ZeroLatency candidate uses the modes tool set (CAVLC, subpixel, mode decision, no AQ). The buffered candidates use High with AQ and 10 or 40 future frames. All use four independent slices and a persistent four-thread Rayon pool. Check peak outstanding inputs (1, 11, 41 respectively). Buffered p95/p99 include queue residence in an unpaced run. The late count measures residence above one frame period, which is expected for buffered modes. Quality passes include reconstruction writes and do not establish latency. The buffered encode clock excludes priming calls that produced no packet. Use the process clock including priming and drain to compare throughput.

OpenH264 reports AQ disabled on parameter readback even when requested in this configuration. Pin it off and check readback. OpenH264 also warns about rate control without skips. Keep skips disabled and measure deviations. The driver checks output timestamps, lengths and IDR cadence.

## Windows Live diagnostic

Use `--ffmpeg-x264` for a separate Windows comparison with FFmpeg's libx264 veryfast. The driver reads CPU time and peak working set from the child process on Windows. This front end and x264 version differ from the pinned CLI run. Keep these results separate. See the [live-balanced measurements and commands](live_balanced/README.md).

## B-picture diagnostic

For Live and Recording, repeat only the x264 quality runs with `--bframes 0`. This changes dependent decisions such as lookahead and rate allocation too. The driver labels these observations `x264-ip` and rejects this flag for speed measurements or the wmedia candidate. The curve tool accepts the diagnostic in its own comparison and rejects mixing the two candidates. Keep the formal defaults in every acceptance run.

```sh
B=crates/wmedia_bench
for mode in live recording; do
  python3 "$B/tools/tracks.py" "$mode" quality "$D"/{game,camera,screen}720.yuv --side reference --no-bframes > "ip-$mode.csv"
done
awk -F, 'NR==1 || ($1!="zero" && $2~/720$/ && $4=="reference")' "$B/results/tracks_quality.csv" > defaults.csv
target/release/examples/track_bd defaults.csv ip-live.csv ip-recording.csv
```

The [archived comparison](tracks_bframes.csv) includes the corresponding default x264 rows. Run `target/release/examples/track_bd crates/wmedia_bench/results/tracks_bframes.csv` directly on that file.

## IDR and inter bytes

Run `python3 crates/wmedia_bench/tools/picture_cost.py crates/wmedia_bench/results/tracks_quality.csv "$D" > costs.csv`. The driver re-encodes each wmedia point and verifies its SHA-256 before summing packet lengths by IDR flag. Reject incomplete runs. All Annex B overhead stays with its access unit. Compare with [the recorded split](tracks_cost.csv). Use the original full-stream rates for acceptance.

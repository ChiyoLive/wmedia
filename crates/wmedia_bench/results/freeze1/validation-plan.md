# D. Frozen validation comparison

Declared after the [mac-lean confirmation](lean/README.md) at `23642b0`, before accessing validation media for this study. Evaluate exactly the eight entries marked `validation` in the [input lock](../../datasets/wmedia-bench.lock.csv) at their original resolution, frame count and rational rate. The manifest and lock determine the denominator even if a stream fails. No Recording run. Keep all six final test inputs sealed until Recording iteration is complete.

## Exact shortlist

| Mode | Role | Preset | Overrides | Control |
|---|---|---|---:|---|
| ZeroLatency | Primary | [mac-v1](../../presets/mac-v1.json) | 12 | OpenH264 2.7.0 |
| Live | Primary | [mac-v1](../../presets/mac-v1.json) | 24 | x264 veryfast |
| Live | Simplification | [mac-lean](../../presets/mac-lean.json) | 21 | Same x264 quality rows |

Use the same four-thread arm64 release from `34657bf3ee6692b43618ff57524640093919a125`. No parameter changes, clip exceptions, replacement candidates or selection of the better result per clip. Report all three configurations separately. Validation is a single predeclared comparison. Results cannot be used for another search or described as an unseen final test. The original six fixed regressions remain a separate gate.

| Artifact | SHA-256 |
|---|---|
| mac-v1.json | `d4d0b92fe7e45bf68962c8b5ebb3fcfe8b0a47ef7c4523e5b254a3934813cd43` |
| mac-lean.json | `443e04050fc6a5640a2568ca190bb40da189c2b477830cbc8a5d85a24aeadc97` |
| wmedia_bench | `22a01c763f073cf01937b23933fb034497e427264657388c5539f5282a77ea60` |
| track_bd | `10c7bece5fcfc7f3471408eadc8d2381929e59a99e9fd21976d775f075c86ffc` |
| ohbench | `4219b2bc21b15e0ee05a834d588d35eb16a603890f2393674e504d6b7a608719` |
| x264 | `b34f4864b1f29f44a89317a88b44f0f62c094b217f1190194176149ce3539930` |
| ffmpeg | `7697b094387e2918821fe7480c73f5d44543817096e9d5b5fafe58ecd6912569` |
| wmedia-bench.lock.csv | `b071e460dd5acf551050c8694a0ac5079f1ea2fef82d9a0ce0e5c97ab7dc039b` |

## Protocol

1. Use the [original protocol](../tracks_protocol.md) and [mac-v1 procedure](README.md) on Apple M1. Run 1, 2, 4, 8 Mbps up to 720 lines and twice those rates above 720. Measure the 64 reference encodes once, plus 96 candidate encodes. Preserve all attempts and compare both Live versions to the exact same x264 rows. Require packet accounting, queue and drain checks, the one-second ABR credit limit and independent FFmpeg verification with byte-exact reconstruction for each candidate.
2. Use actual Annex B bytes and PCHIP integration. Each of PSNR, SSIM in dB and VMAF BD-rate must be ≤ +10% before rounding on every input. No dropping ladder points. For strict curves without overlap, halve the lowest nominal rate if the candidate's best quality does not exceed the lowest control quality. Double the highest rate if the control's best quality does not exceed the lowest candidate quality. Extend all sides of that comparison, including both Live candidates for a Live extension. Keep all extensions for timing. Missing points, failed encodes, plateaus and unusable curves cannot pass.
3. Complete quality work before any timing. Run fresh processes serially in AB, BA, AB order for all verified pairs, first mac-v1 then mac-lean. Match the candidate and deterministic OpenH264 stream hashes. Keep the same load thresholds and reject entire busy attempts. Retry only load rejections or preflight timeouts. A point must achieve median throughput ≥60 fps and ≥95% of the reference process median. Include startup and drain. Repeat every flagged point under [report.py](../../tools/report.py) and the lowest relative speed per clip per configuration. A miss on either sweep is final.
4. Count every clip independently with all its rates. Report speed and quality separately alongside joint passes. No means can compensate for a miss. Archive failed points and speed decisions that change on repeat. Do not tune on validation or run any operation against test media.

## Planned invocation

Use separate fresh folders V and L for mac-v1 and mac-lean. Execute this procedure once. Later audits use the archived CSVs and [scorecard.py](../../tools/scorecard.py) only.

```sh
T=crates/wmedia_bench/tools
V=$(mktemp -d)
L=$(mktemp -d)
for mode in zero live; do
  out="$V/$mode-validation"
  python3 "$T/tracks.py" "$mode" quality --split validation --preset mac-v1 --keep-going \
    --openh264 target/ohbench > "$out.csv" 2> "$out.log" || \
    grep -E '^[0-9]+ measurements failed$' "$out.log" || exit 1
done
out="$L/live-validation"
python3 "$T/tracks.py" live quality --split validation --preset mac-lean --side candidate \
  --keep-going > "$out.csv" 2> "$out.log" || grep -E '^[0-9]+ measurements failed$' "$out.log" || exit 1
python3 "$T/join_quality.py" "$V" --validation
python3 "$T/join_quality.py" "$L" --validation --mode live --controls "$V/quality.csv"
# If required, add extension.csv rows on both sides and rejoin before timing.
python3 "$T/confirm.py" "$V" --split validation --preset mac-v1 --openh264 target/ohbench --busy-retries 35
python3 "$T/confirm.py" "$L" --split validation --preset mac-lean --busy-retries 35
python3 "$T/scorecard.py" "$V" --split validation
python3 "$T/scorecard.py" "$L" --split validation --mode live
```

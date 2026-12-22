# Recording before the next search changes

All 124 mac-v1 candidate encodes completed and have verified reconstructions. Only Probably Stolen passed all three +10% BD-rate limits. Of 31 clips, 25 missed on PSNR, 30 on SSIM and 23 on VMAF. The [clip table](recording.csv) uses actual Annex B bitrates and four CRF points (22, 27, 32, 37) per side. Lower is better.

| Measure | PSNR | SSIM dB | VMAF |
|---|---:|---:|---:|
| Median BD-rate vs x264 medium | +21.42% | +47.56% | +25.85% |
| Dream 590 | +75.70% | +118.87% | +56.13% |
| Camera 1080 | +18.63% | +32.21% | +0.32% |
| Screen 1080 | +3.28% | +14.53% | +13.17% |
| Probably Stolen | −6.69% | +3.95% | −2.41% |

These are quality results on the 10 regression and 21 development inputs, including related sizes. No validation, sealed test or supplemental media were used. A shared CRF number can represent different quality levels. Compare curves on the overlapping metric interval. A candidate that lowers its rate by discarding detail can still lose on every metric.

## Controls and checks

The [mac-v1 preset](../../presets/mac-v1.json) ran on the release build from `114e56e`. The 22,560 candidate pictures include 24 streams with unchanged [R20 fixed hashes](../r20/recording.csv). All four targets on each of the 31 clips contributed to all three BD-rate calculations. Each stream has a byte comparison between the internal reconstruction and external FFmpeg decoding, reusing earlier verified results only when the input, mode, side, CRF and stream SHA-256 matched.

The reference uses the original 24 fixed and [84 development observations](../development/quality.csv), plus [16 new platform controls](recording-platform.csv). These last rows complete the reference without duplicating prior measurements. They also avoid changing the comparison if a fresh threaded x264 process emits different bytes.

To compare a new preset against the same controls, build the [release tools](../freeze1/README.md#reproduction) and run from the repository root. Use the standard corpus and a new output directory.

```sh
B=crates/wmedia_bench
D=$B/results
R=$(mktemp -d)
awk -F, 'NR==1 || ($1=="recording" && $4=="reference")' \
  "$D/r20/recording.csv" "$D/development/quality.csv" "$D/diagnostics/recording-platform.csv" \
  > "$R/controls.csv"
for split in regression dev; do
  python3 "$B/tools/tracks.py" recording quality --split "$split" --preset mac-v1 --side candidate \
    > "$R/recording-$split.csv" 2> "$R/recording-$split.log" || exit 1
done
python3 "$B/tools/join_quality.py" "$R" --mode recording --controls "$R/controls.csv"
```

Use the [separate timing procedure](protocol.md#recording-on-the-same-development-inputs) before drawing conclusions about speed.

# P-picture motion search on Apple M1

This follow-up to the [IDR/P baseline](tracks_review.md) and [adaptive B trials](b_review.md) uses the [P2.6 protocol](tracks_protocol.md). Live still compares with x264 veryfast VBV and Recording with x264 medium CRF. ZeroLatency uses the original OpenH264 comparison. The six 120-frame inputs match the [pinned I420 hashes](mac_protocol.md). These two-second sequences are resampled. Native 60 Hz captures and Windows performance remain unmeasured.

## Buffered IDR/P results

All 36 BD-rate comparisons improved relative to the previous IDR/P encoder. All three metrics must be at most +10% for every input. Only the two Live screen curves qualify. The [latest timing pairs](anchor_neon_screen.csv) and [summary](anchor_neon_summary.csv) use the NEON update. Speed requires median process throughput of at least 60 fps and 95% of the reference at every point. These are midpoint speeds. Negative BD-rate indicates a bitrate saving.

| Mode | Clip | fps | Ref fps | Ratio | Old SSIM | SSIM | PSNR | VMAF |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Live | camera1080 | 119.2 | 89.2 | 133.7% | +50.9% | +46.5% | +20.0% | +0.4% |
| Live | camera720 | 225.3 | 225.2 | 100.0% | +55.9% | +51.1% | +25.5% | +11.0% |
| Live | game1080 | 105.4 | 109.2 | 96.6% | +65.6% | +45.7% | +25.8% | +13.8% |
| Live | game720 | 242.5 | 253.1 | 95.8% | +47.1% | +35.5% | +25.0% | +20.5% |
| Live | screen1080 | 434.1 | 252.6 | 171.9% | -32.0% | -32.5% | -40.5% | -35.5% |
| Live | screen720 | 817.4 | 692.3 | 118.1% | -34.7% | -35.7% | -43.2% | -40.1% |
| Recording | camera1080 | 76.1 | 50.5 | 150.9% | +66.5% | +61.4% | +39.8% | +8.3% |
| Recording | camera720 | 144.1 | 117.5 | 122.6% | +68.8% | +63.9% | +47.0% | +20.9% |
| Recording | game1080 | 81.1 | 75.1 | 108.0% | +123.0% | +107.6% | +72.5% | +45.5% |
| Recording | game720 | 188.0 | 143.2 | 131.3% | +118.3% | +105.5% | +78.3% | +68.5% |
| Recording | screen1080 | 450.2 | 184.7 | 243.7% | +32.6% | +31.6% | +22.9% | +35.7% |
| Recording | screen720 | 897.3 | 418.1 | 214.6% | +33.4% | +29.9% | +17.4% | +32.8% |

All twelve speed midpoints passed. Game720 Live varied from 155.9 to 255.4 fps across its three runs. Its median reached 95.8% of the reference. The [full Live desktop ladder](anchor_neon_confirm.csv) reached a minimum of 109.9% at 1080p. At 720p the 8 Mbps point missed with 629.9 versus 680.8 fps (92.5%). Timing records include worker CPU time, process RSS and unpaced queue residence. Camera and game measurements did not proceed to full speed ladders because their curves failed. Energy was unavailable.

The [earlier timing pairs](anchor_screen.csv), [summary](anchor_summary.csv) and [desktop ladder](anchor_confirm.csv) at `80ad170` show how close these margins are. Live game720 missed at 94.5% while Live screen720 at 8 Mbps just passed at 95.3%. The latter candidate median was 629.7 fps, nearly the same as after the NEON change. The reference moved from 660.8 to 680.8 fps. Do not combine the best cells across builds.

## Changes

A spatial median can identify the stationary background when only one neighbour belongs to a moving object. At `2033e80` a High search with a poor initial match tests the left, top and top-right vectors and the right and lower neighbours from the previous reference before starting the diamond. The reference supplies the last two candidates because the current slice has yet to encode those positions. These are additional search starts. The syntax predictor stays the same.

At `f36c8a3` a costly block can reuse the left, top, co-located and strip vectors for 16×8, 8×16 and 8×8 partitions. An offset that loses on the whole block can win for one partition. The mode decision reuses the SATD values for each quadrant. The search still checks reference bounds, slice borders and fractional interpolation support. Regression tests cover a 29-pixel translation missed by the median and a 28-pixel pan confined to half a macroblock.

At `80ad170` the search skips previously scored centres in the local and whole-block searches. When the early candidate pass ran, it also skips the redundant late neighbour pass. Only strict cost reductions can replace the current choice.

## Optional B pictures

These are diagnostics on the motion inputs only. Previous B uses the [earlier direction-cost build](b_priced_summary.csv). IP uses the new default buffered path. All metrics are BD-rate percentages relative to the same fixed references.

| Mode | Input | Previous B SSIM | IP SSIM | B SSIM | B PSNR | B VMAF |
|---|---|---:|---:|---:|---:|---:|
| Live | camera1080 | +51.8% | +46.5% | +47.1% | +20.4% | +0.5% |
| Live | camera720 | +56.4% | +51.1% | +51.6% | +26.0% | +11.4% |
| Live | game1080 | +59.4% | +45.7% | +37.5% | +24.0% | +13.2% |
| Live | game720 | +40.0% | +35.5% | +27.4% | +21.5% | +19.4% |
| Recording | camera1080 | +66.9% | +61.4% | +61.8% | +40.2% | +8.6% |
| Recording | camera720 | +69.2% | +63.9% | +64.3% | +47.4% | +21.4% |
| Recording | game1080 | +103.7% | +107.6% | +87.6% | +66.5% | +49.3% |
| Recording | game720 | +98.1% | +105.5% | +83.1% | +67.5% | +63.3% |

The largest reduction from adding B pictures to the new IP path is on Recording game720. The SSIM gap drops by 22.4 percentage points. Recording game1080 VMAF worsens from +45.5% to +49.3%. Camera curves also slightly favour IP. Keep reordering opt-in. No B performance pass is claimed.

## Accounting and verification

The [default quality sweep](anchor_quality.csv) covers all six clips for each buffered mode. The [B-picture sweep](anchor_b_quality.csv) covers the four motion inputs per mode as a quality diagnostic. It uses the same motion search and the earlier +9 B offset. Both use the corresponding x264 quality points from [the original reference sweep](tracks_quality.csv). Every new quality run matched FFmpeg decoding in display order byte for byte, 9,600 frames across 80 streams. The final NEON build reproduced all 48 default buffered hashes, all 32 B-picture stream hashes with [packet counts](anchor_b_cost.csv) and all 24 original ZeroLatency hashes. Reconstruction output and verification were excluded from timing.

The [packet split](anchor_cost.csv) isolates savings at CRF 27 on Recording game1080. Both versions used 349,264 bytes for IDRs. Inter bytes fell from 2,992,777 to 2,792,272 (6.7%) while PSNR rose from 42.96 to 43.03 dB. At the Live 8 Mbps point, the measured rate changed from 8.02 to 7.98 Mbps and PSNR rose from 40.07 to 40.76 dB. The [baseline](tracks_review.md) contains the original ratios and timing data. Compare whole-process throughput only within the same paired run.

## Alternatives

[Spatial and temporal seeds alone](anchor_seeds_quality.csv) and [the same seeds with an experimental 8×8 discard rule](anchor_residual_quality.csv) use the same reference quality points. The discard trial adds the existing 4×4 approximation to inter 8×8 transforms. It compares squared error reduction against squared lambda times four base units plus two units per nonzero level and two per additional magnitude bit. This reduced some SSIM gaps but increased VMAF BD-rate on all four inputs below. It was dropped.

| Mode | Clip | SSIM seeds | SSIM discard | VMAF seeds | VMAF discard |
|---|---|---:|---:|---:|---:|
| Live | game720 | +36.8% | +36.0% | +20.8% | +29.7% |
| Live | camera720 | +51.4% | +48.1% | +10.9% | +13.7% |
| Recording | game720 | +109.8% | +106.2% | +70.5% | +72.7% |
| Recording | camera720 | +64.6% | +58.7% | +21.2% | +26.5% |

An eight-pair speed probe compared exact row equality with the usual squared-error skip check when the error limit was zero. At the highest Live point, median screen720 throughput moved from 588.4 to 600.7 fps and screen1080 from 325.3 to 316.5 fps. We discarded the special case.

Additional short reconstruction probes tried diagonal subpixel candidates, a larger partition candidate set, lower partition thresholds, different vector prices, a wider 8×8 dead zone and fixed sparse coefficient cutoffs. None provided a consistent quality and speed benefit. Those probes do not count toward acceptance.

## Integer search kernel

At `5a0bcef`, 16-wide AArch64 integer SAD validates both footprints before loading rows. It accumulates two independent pairs at a time, retains the four-row early exit and processes the remaining rows individually. The full 16×16 case went from 22.03 ns to 13.99 ns. The early rejection case went from 8.49 ns to 6.79 ns. A version that unrolled the loop while retaining per-load slice checks took 21.84 ns and 9.91 ns respectively. These are Criterion point estimates on this machine. They do not establish end-to-end throughput. Reproduce with `cargo bench --locked -p wmedia_dsp --bench h264 -- 'motion/detected/integer' --sample-size 30 --warm-up-time 1 --measurement-time 2`.

## Reproduction

Build with the [P2.6 commands](tracks_protocol.md#reproduction-on-apple-silicon). Set D to the input directory. From the repository root, run the following without overlapping the speed trials with any quality analysis. The reference curves are reused to isolate candidate changes. The timed pairs launch both programs. Threaded x264 ABR bytes can vary between launches.

```sh
B=crates/wmedia_bench
for mode in live recording; do
  python3 "$B/tools/tracks.py" "$mode" quality "$D"/{game,camera,screen}{720,1080}.yuv --tools aq --side candidate > "$mode-quality.csv"
  python3 "$B/tools/tracks.py" "$mode" quality "$D"/{game,camera}{720,1080}.yuv --tools aq-b --side candidate > "$mode-b.csv"
  python3 "$B/tools/tracks.py" "$mode" screen "$D"/{game,camera,screen}{720,1080}.yuv --tools aq > "$mode-speed.csv"
done
awk -F, 'NR==1 || ($1!="zero" && $4=="reference")' "$B/results/tracks_quality.csv" > quality.csv
awk 'FNR>1' live-quality.csv recording-quality.csv >> quality.csv
awk -F, 'NR==1 || ($4=="reference" && $2!~/screen/)' quality.csv > b.csv
awk 'FNR>1' live-b.csv recording-b.csv >> b.csv
target/release/examples/track_bd b.csv
awk 'NR==1 || FNR>1' live-speed.csv recording-speed.csv > speed.csv
python3 "$B/tools/tracks.py" live confirm "$D"/screen{720,1080}.yuv --tools aq > confirm.csv
python3 "$B/tools/report.py" quality.csv speed.csv
python3 "$B/tools/report.py" quality.csv confirm.csv
python3 "$B/tools/picture_cost.py" quality.csv "$D" > costs.csv
python3 "$B/tools/picture_cost.py" b.csv "$D" --b-frames > b-costs.csv
```

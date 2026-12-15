# H.264 partitions, reference B pictures and concurrency on Apple M1

The [protocol](tracks_protocol.md) and [six hashed inputs](mac_protocol.md) are unchanged. Each input contains 120 resampled frames replayed at 60 Hz. Four workers, GOP limit 60, x264 veryfast with VBV for Live and medium CRF for Recording. The [prior quality sweep](dual_quality.csv) supplies the pinned controls. We count all bytes. Each BD-rate must be at most +10% on each input. Each paired speed point must reach both 60 fps and 95% of reference. ZeroLatency has no B groups and retains its OpenH264 target.

## Screening result

The same candidate ran across all inputs with temporal AQ, up to one B, RDO, directional intra, eight estimated bits per extra B partition and parallel lookahead. [Quality](partition_quality.csv) includes four points per curve. The [speed screen](partition_screen.csv) uses AB, BA, AB process timings at 4 or 8 Mbps and CRF 27. The [summary](partition_summary.csv) checks hashes. Throughput includes startup and drain.

| Mode | Clip | PSNR % | SSIM % | VMAF % | fps | x264 fps | Ratio % |
|---|---|---:|---:|---:|---:|---:|---:|
| live | camera1080 | +10.78 | +34.38 | -4.45 | 85.1 | 87.3 | 97.5 |
| live | camera720 | +15.39 | +36.76 | +4.68 | 162.1 | 217.8 | 74.4 |
| live | game1080 | +12.45 | +16.51 | +5.81 | 101.6 | 108.5 | 93.6 |
| live | game720 | +7.37 | +5.55 | +8.94 | 217.6 | 261.0 | 83.3 |
| live | screen1080 | -48.70 | -40.26 | -45.07 | 367.7 | 284.4 | 129.3 |
| live | screen720 | -48.89 | -41.52 | -44.94 | 715.0 | 664.6 | 107.6 |
| recording | camera1080 | +27.50 | +41.43 | +3.60 | 69.8 | 46.6 | 149.8 |
| recording | camera720 | +29.28 | +35.48 | +13.20 | 138.4 | 109.6 | 126.3 |
| recording | game1080 | +38.08 | +48.13 | +30.46 | 94.1 | 71.9 | 130.9 |
| recording | game720 | +40.46 | +46.42 | +45.53 | 187.4 | 165.6 | 113.2 |
| recording | screen1080 | +3.85 | +15.13 | +12.96 | 224.5 | 158.6 | 141.6 |
| recording | screen720 | +7.29 | +17.67 | +22.13 | 475.4 | 352.9 | 134.7 |

Only Live screen720 and screen1080 clear both screens. Live game720 clears quality. Recording clears all six speed screens but misses every quality curve. No confirmation or new ZeroLatency speed run was warranted. All new controls remain opt-in.

## Partitions

The [trials](partition_trials.csv) and [points](partition_points.csv) use the same reference curves. At `64e205a`, `split8` used only the motion estimate to choose a B partition. Live game720 SSIM rose from +5.64% to +6.11%. With reconstruction and CABAC pricing at `95afb9d` it fell to +5.55%. Each partition selects the past reference, future reference or their average from two whole-block motion winners. Independent searches per B partition remain open.

The [packet breakdown](partition_cost.csv) explains the small effect on Live camera. It uses zero or one B per 120 frames across both resolutions. Live game uses 57 at both screening rates. Recording camera uses 58. The cost tool counts a reference B midpoint even when its PTS equals its decode index.

Adding P partitions below 8×8 at a price of three bits (`aacaa50`) reduced Live game720 SSIM to +4.89% and Recording game720 to +45.57%. Recording game1080 rose from +48.13% to +49.43%. Both Live camera curves also regressed. See [quality](partition_sub_quality.csv), [timings](partition_sub_screen.csv) and [summary](partition_sub_summary.csv). The B-only [serial timings](partition_serial_screen.csv) and [summary](partition_serial_summary.csv) use the same four slice workers without parallel lookahead. Separate runs cannot isolate small timing differences.

## Reference groups

The Recording trials deliberately favor long groups with `-b3` and anchor costs `10,11,12,12`. The planner can shorten them. All use B partition price eight.

- `flat3` uses disposable pictures. `pyr3` enables a reference midpoint at +3 QP. `graph3` adds scheduled dependency strength 16. Propagation helps camera720 SSIM slightly and hurts game720. It follows the current group through the midpoint to the future P. The past reference is committed and more distant groups still use display adjacency.
- `pyr6` uses +6 with no additional propagation. `leaves` adds both concurrency options at `80bf838`. All eight hashes match.
- `phase6` at `1c09d53` keeps alternating P offsets independent of the reference midpoint. Relative to flat3, game720 SSIM falls from +49.71% to +46.65%, camera720 from +55.59% to +55.40%. Both trail the one-B configuration. See [packet counts](partition_pyramid_cost.csv). Earlier pyramid rows predate this parity correction.

## Concurrency

[Lookahead pairs](partition_overlap.csv) at `a296282` alternate off/on, on/off, off/on inside the same build. Median throughput rose on all twelve screens, including Live game1080 from 100.6 to 103.6 fps. [Sibling pairs](partition_siblings.csv) use phase6 with lookahead overlap disabled. In Recording, parallel B siblings moved game720 from 184.1 to 183.6 fps and camera720 from 144.7 to 141.3 fps. The extra working storage did not pay off with four slice workers. Neither comparison changes output hashes. Overlap across unfinished reference rows is still untested.

The default replay at `80bf838` matched 48 reordered streams, 48 temporal AQ IDR/P streams and 24 ZeroLatency streams in hashes and packet accounting. Quality trials checked internal reconstruction against strict independent FFmpeg decoding in display order. The final parallel lookahead build reproduced all 48 verified B partition hashes and byte totals.

## Reproduction

Set D to the protocol input directory and start with no benchmark overrides. For the serial run omit WMEDIA_BENCH_OVERLAP. For the P subdivision run also set WMEDIA_BENCH_P_SUB=3. Use the [driver controls](../README.md) to reproduce the group trials at their respective revisions.

```sh
B=crates/wmedia_bench
cargo build --release --locked -p wmedia_bench --features rayon --bins --example track_bd
(
  export WMEDIA_BENCH_B_PARTITION=8 WMEDIA_BENCH_OVERLAP=1
  for mode in live recording; do
    for run in quality screen; do
      python3 "$B/tools/tracks.py" "$mode" "$run" "$D"/{game,camera,screen}{720,1080}.yuv --tools aq-tree-b-rdo-angles > "$mode-$run.csv"
    done
  done
  python3 "$B/tools/picture_cost.py" "$B/results/partition_quality.csv" "$D" --mb-tree --b-frames --rdo --angles
)
python3 "$B/tools/report.py" "$B/results/partition_quality.csv" "$B/results/partition_screen.csv"
```
